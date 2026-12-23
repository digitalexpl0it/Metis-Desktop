//! Login screen: wallpaper, clock, login card, power buttons.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::rc::Rc;
use std::sync::mpsc;

use gtk::gdk::Key;
use gtk::glib::Propagation;
use gtk::prelude::*;
use metis_i18n::tr;
use zeroize::Zeroizing;

use crate::Options;
use crate::auth::{self, UiCommand, UiEvent, WorkerConfig};
use crate::config::GreeterConfig;
use crate::users::{self, LocalUser};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Busy,
    AwaitAnswer { secret: bool },
}

struct Greeter {
    user_dropdown: gtk::DropDown,
    other_entry: gtk::Entry,
    prompt_label: gtk::Label,
    password: gtk::PasswordEntry,
    visible_answer: gtk::Entry,
    message: gtk::Label,
    sign_in: gtk::Button,
    sign_in_label: gtk::Label,
    spinner: gtk::Spinner,
    users: Vec<LocalUser>,
    phase: Cell<Phase>,
    /// Typed password, answered automatically at the first secret prompt.
    pending_password: RefCell<Option<Zeroizing<String>>>,
    commands: mpsc::Sender<UiCommand>,
    main_loop: glib::MainLoop,
    demo: bool,
}

pub fn run(
    options: &Options,
    config: &GreeterConfig,
    main_loop: glib::MainLoop,
) -> Result<(), String> {
    let (commands, events) = auth::spawn(WorkerConfig {
        demo: options.demo,
        session_cmd: options.session_cmd.clone(),
        session_env: vec![
            "XDG_SESSION_TYPE=wayland".into(),
            "XDG_SESSION_DESKTOP=metis".into(),
        ],
    })
    .map_err(|e| format!("cannot start auth worker: {e}"))?;

    let users = users::load_local_users();
    let window = gtk::Window::builder()
        .title("Metis")
        .decorated(false)
        .build();
    window.add_css_class("metis-greeter");

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&wallpaper(config)));
    overlay.add_overlay(&clock());

    let greeter = Rc::new(build_card(users, commands, main_loop.clone(), options.demo));
    let card = card_box(&greeter, config);
    overlay.add_overlay(&card);
    overlay.add_overlay(&power_row(&greeter));
    window.set_child(Some(&overlay));

    wire_input(&greeter, &window);
    listen(&greeter, events);

    {
        let main_loop = main_loop.clone();
        window.connect_close_request(move |_| {
            main_loop.quit();
            Propagation::Proceed
        });
    }
    window.fullscreen();
    window.present();
    let focus = greeter.clone();
    glib::idle_add_local_once(move || focus.focus_input());
    Ok(())
}

fn wallpaper(config: &GreeterConfig) -> gtk::Picture {
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Cover);
    picture.set_can_shrink(true);
    let path = config
        .wallpaper
        .clone()
        .filter(|p| p.is_file())
        .or_else(metis_config::default_wallpaper_path);
    match path {
        Some(path) => picture.set_filename(Some(&path)),
        None => tracing::warn!("no wallpaper found; using background colour"),
    }
    picture
}

fn clock() -> gtk::Box {
    let time = gtk::Label::new(None);
    time.add_css_class("metis-greeter-time");
    let date = gtk::Label::new(None);
    date.add_css_class("metis-greeter-date");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    column.add_css_class("metis-greeter-clock");
    column.set_halign(gtk::Align::Center);
    column.set_valign(gtk::Align::Start);
    column.set_margin_top(72);
    column.set_can_target(false);
    column.append(&time);
    column.append(&date);

    let update = move || {
        if let Ok(now) = glib::DateTime::now_local() {
            if let Ok(t) = now.format("%H:%M") {
                time.set_text(&t);
            }
            if let Ok(d) = now.format("%A, %e %B") {
                date.set_text(d.trim());
            }
        }
    };
    update();
    glib::timeout_add_seconds_local(1, move || {
        update();
        glib::ControlFlow::Continue
    });
    column
}

fn build_card(
    users: Vec<LocalUser>,
    commands: mpsc::Sender<UiCommand>,
    main_loop: glib::MainLoop,
    demo: bool,
) -> Greeter {
    let mut labels: Vec<String> = users.iter().map(|u| u.display_name.clone()).collect();
    labels.push(tr("Other user…"));
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let user_dropdown = gtk::DropDown::from_strings(&label_refs);

    let other_entry = gtk::Entry::builder()
        .placeholder_text(tr("Username"))
        .input_purpose(gtk::InputPurpose::FreeForm)
        .build();

    let prompt_label = gtk::Label::new(None);
    prompt_label.add_css_class("metis-greeter-prompt");
    prompt_label.set_xalign(0.0);
    prompt_label.set_visible(false);

    let password = gtk::PasswordEntry::builder()
        .show_peek_icon(true)
        .placeholder_text(tr("Password"))
        .build();
    let visible_answer = gtk::Entry::new();
    visible_answer.set_visible(false);

    let message = gtk::Label::new(None);
    message.set_wrap(true);
    message.set_max_width_chars(42);
    message.set_xalign(0.0);
    message.set_visible(false);

    let spinner = gtk::Spinner::new();
    spinner.set_visible(false);
    let sign_in_label = gtk::Label::new(Some(&tr("Sign in")));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.set_halign(gtk::Align::Center);
    content.append(&spinner);
    content.append(&sign_in_label);
    let sign_in = gtk::Button::builder().child(&content).build();
    sign_in.add_css_class("suggested-action");

    Greeter {
        user_dropdown,
        other_entry,
        prompt_label,
        password,
        visible_answer,
        message,
        sign_in,
        sign_in_label,
        spinner,
        users,
        phase: Cell::new(Phase::Idle),
        pending_password: RefCell::new(None),
        commands,
        main_loop,
        demo,
    }
}

fn card_box(g: &Rc<Greeter>, config: &GreeterConfig) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
    card.add_css_class("metis-greeter-card");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    card.set_size_request(400, -1);

    let avatar = gtk::Image::from_icon_name("avatar-default-symbolic");
    avatar.set_pixel_size(72);
    avatar.add_css_class("metis-greeter-avatar");
    card.append(&avatar);

    let host = gtk::Label::new(Some(&glib::host_name()));
    host.add_css_class("metis-greeter-muted");
    card.append(&host);

    let other_index = g.users.len() as u32;
    if g.users.is_empty() {
        g.user_dropdown.set_visible(false);
        g.other_entry.set_visible(true);
    } else {
        let selected = config
            .last_user
            .as_deref()
            .and_then(|name| g.users.iter().position(|u| u.name == name))
            .unwrap_or(0);
        g.user_dropdown.set_selected(selected as u32);
        g.other_entry.set_visible(false);
    }
    {
        let g = g.clone();
        g.user_dropdown.clone().connect_selected_notify(move |dd| {
            let other = dd.selected() == other_index;
            g.other_entry.set_visible(other);
            g.clear_message();
            if other {
                g.other_entry.grab_focus();
            } else {
                g.password.grab_focus();
            }
        });
    }

    card.append(&g.user_dropdown);
    card.append(&g.other_entry);
    card.append(&g.prompt_label);
    card.append(&g.password);
    card.append(&g.visible_answer);
    card.append(&g.message);
    card.append(&g.sign_in);

    if g.demo {
        let hint = gtk::Label::new(Some(&tr("Demo mode — password: demo")));
        hint.add_css_class("metis-greeter-muted");
        card.append(&hint);
    }
    card
}

/// First icon the current theme provides (minimal icon themes lack some
/// symbolic names); falls back to the first candidate.
fn first_available_icon<'a>(candidates: &[&'a str]) -> &'a str {
    let fallback = candidates.first().copied().unwrap_or("image-missing");
    let Some(display) = gtk::gdk::Display::default() else {
        return fallback;
    };
    let theme = gtk::IconTheme::for_display(&display);
    candidates
        .iter()
        .copied()
        .find(|name| theme.has_icon(name))
        .unwrap_or(fallback)
}

fn power_row(g: &Rc<Greeter>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.set_halign(gtk::Align::End);
    row.set_valign(gtk::Align::End);
    row.set_margin_end(28);
    row.set_margin_bottom(28);
    let actions = [
        (
            &[
                "system-suspend-symbolic",
                "weather-clear-night-symbolic",
                "media-playback-pause-symbolic",
            ][..],
            tr("Suspend"),
            "suspend",
        ),
        (
            &[
                "view-refresh-symbolic",
                "object-rotate-right-symbolic",
                "system-reboot-symbolic",
            ][..],
            tr("Restart"),
            "reboot",
        ),
        (
            &["system-shutdown-symbolic", "application-exit-symbolic"][..],
            tr("Power off"),
            "poweroff",
        ),
    ];
    for (candidates, tooltip, verb) in actions {
        let button = gtk::Button::from_icon_name(first_available_icon(candidates));
        button.add_css_class("metis-greeter-power");
        button.set_tooltip_text(Some(&tooltip));
        button.update_property(&[gtk::accessible::Property::Label(&tooltip)]);
        let g = g.clone();
        button.connect_clicked(move |b| run_power(verb, b, &g));
        row.append(&button);
    }
    row
}

fn run_power(verb: &'static str, button: &gtk::Button, g: &Rc<Greeter>) {
    if g.demo {
        g.show_message(&tr("Demo mode: power actions are disabled."), false);
        return;
    }
    let Some(systemctl) = metis_config::find_system_binary("systemctl") else {
        button.set_visible(false);
        g.show_message(&tr("Power actions are not available."), true);
        return;
    };
    let argv = [systemctl.as_os_str(), OsStr::new(verb)];
    match gtk::gio::Subprocess::newv(&argv, gtk::gio::SubprocessFlags::NONE) {
        Ok(process) => {
            let button = button.clone();
            let g = g.clone();
            glib::spawn_future_local(async move {
                if let Err(err) = process.wait_check_future().await {
                    tracing::warn!(verb, %err, "power action failed");
                    button.set_visible(false);
                    g.show_message(&tr("This power action is not allowed here."), true);
                }
            });
        }
        Err(err) => {
            tracing::warn!(verb, %err, "cannot run systemctl");
            button.set_visible(false);
            g.show_message(&tr("Power actions are not available."), true);
        }
    }
}

fn wire_input(g: &Rc<Greeter>, window: &gtk::Window) {
    {
        let g = g.clone();
        g.sign_in.clone().connect_clicked(move |_| g.submit());
    }
    {
        let g = g.clone();
        g.password.clone().connect_activate(move |_| g.submit());
    }
    {
        let g = g.clone();
        g.visible_answer
            .clone()
            .connect_activate(move |_| g.submit());
    }
    {
        let g = g.clone();
        g.other_entry.clone().connect_activate(move |_| {
            g.password.grab_focus();
        });
    }
    let keys = gtk::EventControllerKey::new();
    {
        let g = g.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == Key::Escape {
                g.escape();
                Propagation::Stop
            } else {
                Propagation::Proceed
            }
        });
    }
    window.add_controller(keys);
}

fn listen(g: &Rc<Greeter>, events: async_channel::Receiver<UiEvent>) {
    let g = g.clone();
    glib::spawn_future_local(async move {
        while let Ok(event) = events.recv().await {
            g.on_event(event);
        }
    });
}

/// Strip PAM's trailing colon from prompts like "Password: ".
fn prompt_text(raw: &str) -> String {
    raw.trim().trim_end_matches(':').trim().to_string()
}

impl Greeter {
    fn selected_username(&self) -> String {
        let idx = self.user_dropdown.selected() as usize;
        match self.users.get(idx) {
            Some(user) if self.user_dropdown.is_visible() => user.name.clone(),
            _ => self.other_entry.text().trim().to_string(),
        }
    }

    fn focus_input(&self) {
        match self.phase.get() {
            Phase::AwaitAnswer { secret: false } => {
                self.visible_answer.grab_focus();
            }
            _ if WidgetExt::is_visible(&self.other_entry) && self.other_entry.text().is_empty() => {
                self.other_entry.grab_focus();
            }
            _ => {
                self.password.grab_focus();
            }
        }
    }

    fn send(&self, cmd: UiCommand) {
        if self.commands.send(cmd).is_err() {
            tracing::error!("auth worker stopped");
            self.reset_to_idle();
            self.show_message(&tr("The login service stopped. Restart the greeter."), true);
        }
    }

    fn submit(&self) {
        match self.phase.get() {
            Phase::Busy => {}
            Phase::Idle => {
                let username = self.selected_username();
                if username.is_empty() {
                    self.show_message(&tr("Enter a username."), true);
                    self.other_entry.grab_focus();
                    return;
                }
                let password = Zeroizing::new(self.password.text().to_string());
                self.password.set_text("");
                *self.pending_password.borrow_mut() = Some(password);
                self.clear_message();
                self.set_busy();
                self.send(UiCommand::Login { username });
            }
            Phase::AwaitAnswer { secret } => {
                let answer = if secret {
                    let text = Zeroizing::new(self.password.text().to_string());
                    self.password.set_text("");
                    text
                } else {
                    let text = Zeroizing::new(self.visible_answer.text().to_string());
                    self.visible_answer.set_text("");
                    text
                };
                self.clear_message();
                self.set_busy();
                self.send(UiCommand::Answer(Some(answer)));
            }
        }
    }

    fn escape(&self) {
        match self.phase.get() {
            Phase::Idle => {
                self.password.set_text("");
                self.clear_message();
            }
            Phase::Busy | Phase::AwaitAnswer { .. } => {
                self.pending_password.borrow_mut().take();
                self.send(UiCommand::Cancel);
                self.reset_to_idle();
                self.clear_message();
            }
        }
    }

    fn on_event(&self, event: UiEvent) {
        match event {
            UiEvent::Prompt { secret, text } => {
                let pending = if secret {
                    self.pending_password.borrow_mut().take()
                } else {
                    None
                };
                if let Some(password) = pending {
                    self.send(UiCommand::Answer(Some(password)));
                    return;
                }
                self.ask(secret, &prompt_text(&text));
            }
            UiEvent::Message { error, text } => self.show_message(text.trim(), error),
            UiEvent::Failed { auth, text } => {
                self.pending_password.borrow_mut().take();
                self.reset_to_idle();
                let message = if auth {
                    tr("Incorrect password. Please try again.")
                } else {
                    tr("Sign-in failed: %1").replace("%1", &text)
                };
                self.show_message(&message, true);
                self.focus_input();
            }
            UiEvent::Starting => self.show_message(&tr("Starting your session…"), false),
            UiEvent::Started => {
                tracing::info!("session accepted by greetd; exiting greeter");
                self.main_loop.quit();
            }
            UiEvent::Unavailable(detail) => {
                tracing::error!(%detail, "greetd unavailable");
                self.pending_password.borrow_mut().take();
                self.reset_to_idle();
                let mut message =
                    tr("Cannot reach the login service (greetd): %1").replace("%1", &detail);
                if !self.demo {
                    message.push('\n');
                    message.push_str(&tr("To preview the greeter, run: metis-greeter --demo"));
                }
                self.show_message(&message, true);
            }
        }
    }

    fn ask(&self, secret: bool, text: &str) {
        self.phase.set(Phase::AwaitAnswer { secret });
        self.set_inputs_sensitive(true);
        self.spinner.stop();
        self.spinner.set_visible(false);
        self.sign_in_label.set_text(&tr("Continue"));
        self.user_dropdown.set_sensitive(false);
        self.other_entry.set_sensitive(false);
        self.prompt_label.set_text(text);
        self.prompt_label.set_visible(!text.is_empty());
        self.password.set_visible(secret);
        self.visible_answer.set_visible(!secret);
        self.focus_input();
    }

    fn set_busy(&self) {
        self.phase.set(Phase::Busy);
        self.set_inputs_sensitive(false);
        self.spinner.set_visible(true);
        self.spinner.start();
    }

    fn set_inputs_sensitive(&self, sensitive: bool) {
        self.sign_in.set_sensitive(sensitive);
        self.password.set_sensitive(sensitive);
        self.visible_answer.set_sensitive(sensitive);
        self.user_dropdown.set_sensitive(sensitive);
        self.other_entry.set_sensitive(sensitive);
    }

    fn reset_to_idle(&self) {
        self.phase.set(Phase::Idle);
        self.set_inputs_sensitive(true);
        self.spinner.stop();
        self.spinner.set_visible(false);
        self.sign_in_label.set_text(&tr("Sign in"));
        self.prompt_label.set_visible(false);
        self.password.set_visible(true);
        self.password.set_text("");
        self.visible_answer.set_visible(false);
        self.visible_answer.set_text("");
    }

    fn show_message(&self, text: &str, error: bool) {
        self.message.set_text(text);
        if error {
            self.message.remove_css_class("metis-greeter-info");
            self.message.add_css_class("metis-greeter-error");
        } else {
            self.message.remove_css_class("metis-greeter-error");
            self.message.add_css_class("metis-greeter-info");
        }
        self.message.set_visible(!text.is_empty());
    }

    fn clear_message(&self) {
        self.message.set_text("");
        self.message.set_visible(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_text_strips_pam_colon() {
        assert_eq!(prompt_text("Password: "), "Password");
        assert_eq!(prompt_text("  Verification code:"), "Verification code");
        assert_eq!(prompt_text("Touch your key"), "Touch your key");
    }
}
