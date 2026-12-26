//! "Metis login screen" card: what is installed, **Install…** (greetd and
//! cage from the distro), **Set up…** (greetd's config), **Preview** (the
//! greeter's demo mode) and the switch that makes greetd the boot display
//! manager or goes back to the previous one. Privileged steps run
//! `pkexec metis-authctl login-screen …`; nothing changes the running
//! session, so switching offers **Restart now**.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use metis_authctl::client::{self, ErrorBody};
use metis_authctl::login_screen::{GREETD_UNIT, LoginScreen, display_manager_label};
use metis_i18n::tr;

use crate::{bg, dialog, ui};

struct CheckRow {
    icon: gtk::Image,
    detail: gtk::Label,
}

impl CheckRow {
    fn new(parent: &gtk::Box, title: &str) -> Self {
        let icon = gtk::Image::from_icon_name("emblem-ok-symbolic");
        icon.set_pixel_size(16);
        let name = gtk::Label::new(Some(title));
        name.set_xalign(0.0);
        name.set_width_chars(14);
        name.add_css_class("metis-settings-signin-check-name");
        let detail = gtk::Label::new(None);
        detail.set_xalign(0.0);
        detail.set_hexpand(true);
        detail.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        detail.add_css_class("metis-settings-hint");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("metis-settings-signin-check");
        row.append(&icon);
        row.append(&name);
        row.append(&detail);
        parent.append(&row);
        Self { icon, detail }
    }

    fn set(&self, ok: bool, detail: &str) {
        self.icon.set_icon_name(Some(if ok {
            "emblem-ok-symbolic"
        } else {
            "dialog-warning-symbolic"
        }));
        for (class, on) in [
            ("metis-settings-signin-ok-icon", ok),
            ("metis-settings-signin-warn-icon", !ok),
        ] {
            if on {
                self.icon.add_css_class(class);
            } else {
                self.icon.remove_css_class(class);
            }
        }
        self.detail.set_text(detail);
        self.detail.set_tooltip_text(Some(detail));
    }
}

pub struct LoginCard {
    root: gtk::Box,
    subtitle: gtk::Label,
    switch: gtk::Switch,
    checklist: gtk::Box,
    greetd_row: CheckRow,
    cage_row: CheckRow,
    greeter_row: CheckRow,
    config_row: CheckRow,
    preview: gtk::Button,
    install: gtk::Button,
    setup: gtk::Button,
    restart_row: gtk::Box,
    restart_text: gtk::Label,
    restart: gtk::Button,
    spinner: gtk::Spinner,
    message: gtk::Label,
    state: RefCell<Option<LoginScreen>>,
    busy: Cell<bool>,
    /// Programmatic switch updates must not start a switch.
    syncing: Cell<bool>,
    on_changed: RefCell<Option<Rc<dyn Fn()>>>,
}

fn path_or(path: Option<&PathBuf>, missing: String) -> String {
    path.map_or(missing, |p| p.display().to_string())
}

fn dm_name(unit: Option<&str>) -> Option<String> {
    unit.map(display_manager_label)
}

impl LoginCard {
    pub fn new() -> Rc<Self> {
        let icon = gtk::Image::from_icon_name("system-lock-screen-symbolic");
        icon.set_pixel_size(22);
        icon.set_valign(gtk::Align::Center);
        icon.add_css_class("metis-settings-signin-login-icon");
        let title = gtk::Label::new(Some(&tr("Metis login screen")));
        title.set_xalign(0.0);
        title.add_css_class("metis-settings-signin-login-title");
        let subtitle = ui::hint("");
        subtitle.add_css_class("metis-settings-signin-login-subtitle");
        subtitle.set_xalign(0.0);
        subtitle.set_wrap(true);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&title);
        text.append(&subtitle);
        let switch = gtk::Switch::new();
        switch.set_valign(gtk::Align::Center);
        switch.update_property(&[gtk::accessible::Property::Label(&tr(
            "Use the Metis login screen",
        ))]);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        head.add_css_class("metis-settings-signin-login-head");
        head.append(&icon);
        head.append(&text);
        head.append(&switch);

        let checklist = gtk::Box::new(gtk::Orientation::Vertical, 6);
        checklist.add_css_class("metis-settings-signin-checklist");
        let greetd_row = CheckRow::new(&checklist, "greetd");
        let cage_row = CheckRow::new(&checklist, "cage");
        let greeter_row = CheckRow::new(&checklist, "metis-greeter");
        let config_row = CheckRow::new(&checklist, &tr("Configuration"));

        let preview = gtk::Button::with_label(&tr("Preview"));
        preview.add_css_class("flat");
        preview.set_tooltip_text(Some(&tr(
            "Opens the login screen in demo mode. Sign in with the password “demo” to close it.",
        )));
        let install = gtk::Button::with_label(&tr("Install…"));
        let setup = gtk::Button::with_label(&tr("Set up…"));
        setup.add_css_class("suggested-action");
        setup.set_tooltip_text(Some(&tr(
            "Points greetd at the Metis login screen. The current file is backed up.",
        )));
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.add_css_class("metis-settings-actions");
        actions.set_halign(gtk::Align::End);
        actions.append(&spinner);
        actions.append(&preview);
        actions.append(&install);
        actions.append(&setup);

        let message = gtk::Label::new(None);
        message.set_wrap(true);
        message.set_xalign(0.0);
        message.set_selectable(true);
        message.add_css_class("metis-settings-signin-login-message");
        message.set_visible(false);

        let restart_icon = gtk::Image::from_icon_name("system-reboot-symbolic");
        restart_icon.add_css_class("metis-settings-signin-restart-icon");
        let restart_text = gtk::Label::new(None);
        restart_text.set_wrap(true);
        restart_text.set_xalign(0.0);
        restart_text.set_hexpand(true);
        let restart = gtk::Button::with_label(&tr("Restart now"));
        restart.set_valign(gtk::Align::Center);
        let restart_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        restart_row.add_css_class("metis-settings-signin-restart");
        restart_row.append(&restart_icon);
        restart_row.append(&restart_text);
        restart_row.append(&restart);
        restart_row.set_visible(false);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 10);
        root.add_css_class("metis-settings-signin-login");
        root.append(&head);
        root.append(&checklist);
        root.append(&actions);
        root.append(&message);
        root.append(&restart_row);

        let card = Rc::new(Self {
            root,
            subtitle,
            switch,
            checklist,
            greetd_row,
            cage_row,
            greeter_row,
            config_row,
            preview,
            install,
            setup,
            restart_row,
            restart_text,
            restart,
            spinner,
            message,
            state: RefCell::new(None),
            busy: Cell::new(false),
            syncing: Cell::new(false),
            on_changed: RefCell::new(None),
        });
        card.wire();
        card.update();
        card
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    /// Called after every privileged step so the page re-reads the state.
    pub fn set_on_changed(&self, f: Rc<dyn Fn()>) {
        *self.on_changed.borrow_mut() = Some(f);
    }

    pub fn show(&self, ls: &LoginScreen) {
        *self.state.borrow_mut() = Some(ls.clone());
        self.update();
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.switch.connect_state_set(move |_, on| {
            let Some(card) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if card.syncing.get() {
                return glib::Propagation::Proceed;
            }
            card.confirm_switch(on);
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        self.install.connect_clicked(move |_| {
            if let Some(card) = weak.upgrade() {
                card.install();
            }
        });
        let weak = Rc::downgrade(self);
        self.setup.connect_clicked(move |_| {
            if let Some(card) = weak.upgrade() {
                card.setup();
            }
        });
        let weak = Rc::downgrade(self);
        self.preview.connect_clicked(move |_| {
            if let Some(card) = weak.upgrade() {
                card.preview();
            }
        });
        let weak = Rc::downgrade(self);
        self.restart.connect_clicked(move |_| {
            if let Some(card) = weak.upgrade() {
                card.confirm_restart();
            }
        });
    }

    fn update(&self) {
        let busy = self.busy.get();
        let Some(ls) = self.state.borrow().clone() else {
            self.subtitle.set_text(&tr("Checking…"));
            self.switch.set_sensitive(false);
            self.checklist.set_visible(false);
            for button in [&self.preview, &self.install, &self.setup] {
                button.set_visible(false);
            }
            return;
        };
        let enabled = ls.enabled();
        let ready = ls.ready();
        let previous = dm_name(ls.previous_dm.as_deref());
        let boots_greetd = ls.boot_dm.as_deref() == Some(GREETD_UNIT);

        self.greetd_row.set(
            ls.greetd.is_some(),
            &path_or(ls.greetd.as_ref(), tr("Not installed")),
        );
        self.cage_row.set(
            ls.cage.is_some(),
            &path_or(ls.cage.as_ref(), tr("Not installed")),
        );
        self.greeter_row.set(
            ls.greeter.is_some(),
            &path_or(
                ls.greeter.as_ref(),
                tr("Not installed — it comes with the Metis package"),
            ),
        );
        self.config_row.set(
            ls.configured && ls.command_current,
            &if !ls.configured {
                tr("greetd does not start the Metis login screen yet")
            } else if !ls.command_current {
                tr("greetd starts the Metis login screen; set up again to refresh the command")
            } else {
                tr("greetd starts the Metis login screen")
            },
        );
        self.checklist.set_visible(!ready && !ls.nixos);

        let can_install = ls.can_install && !ls.missing_packages.is_empty();
        self.install.set_visible(can_install);
        self.install.set_label(
            &tr("Install %1…").replace("%1", &ls.missing_packages.join(tr(" and ").as_str())),
        );
        self.install.set_sensitive(!busy);
        self.setup.set_visible(
            !ls.nixos
                && ls.greetd.is_some()
                && ls.cage.is_some()
                && ls.greeter.is_some()
                && (!ls.configured || !ls.command_current),
        );
        self.setup.set_sensitive(!busy);
        self.preview.set_visible(ls.greeter.is_some());
        self.preview.set_sensitive(!busy);

        self.syncing.set(true);
        self.switch.set_active(enabled);
        self.switch.set_state(enabled);
        self.syncing.set(false);
        self.switch
            .set_sensitive(!busy && !ls.nixos && (enabled || (ready && previous.is_some())));

        let subtitle = if ls.nixos {
            tr("On NixOS the login screen comes from configuration.nix (services.greetd).")
        } else if enabled {
            match &previous {
                Some(dm) => tr("On. Turning it off goes back to %1.").replace("%1", dm),
                None => tr("On."),
            }
        } else if !ready {
            tr("Off. Install and set up the parts below to use it.")
        } else {
            match dm_name(ls.boot_dm.as_deref()).or(previous.clone()) {
                Some(dm) => tr("Off. This computer uses %1.").replace("%1", &dm),
                None => tr("Off."),
            }
        };
        self.subtitle.set_text(&subtitle);

        self.restart_row.set_visible(ls.restart_pending());
        self.restart_text.set_text(&if boots_greetd {
            tr("Restart to switch to the Metis login screen.")
        } else {
            tr("Restart to go back to %1.").replace(
                "%1",
                &dm_name(ls.boot_dm.as_deref()).unwrap_or_else(|| tr("the previous login screen")),
            )
        });
        self.restart.set_sensitive(!busy);
    }

    fn notify_changed(&self) {
        let callback = self.on_changed.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    fn set_message(&self, text: &str, error: bool) {
        self.message.set_text(text);
        self.message.set_visible(!text.is_empty());
        if error {
            self.message.add_css_class("metis-settings-error");
        } else {
            self.message.remove_css_class("metis-settings-error");
        }
    }

    fn set_busy(&self, busy: bool, text: &str) {
        self.busy.set(busy);
        self.spinner.set_visible(busy);
        if busy {
            self.spinner.start();
            self.set_message(text, false);
        } else {
            self.spinner.stop();
        }
        self.update();
    }

    /// Run a privileged step off the UI thread, then refresh the page.
    fn run<T: Send + 'static>(
        self: &Rc<Self>,
        progress: String,
        work: impl FnOnce() -> Result<T, ErrorBody> + Send + 'static,
        done: impl FnOnce(&Self, T) + 'static,
    ) {
        if self.busy.get() {
            return;
        }
        self.set_busy(true, &progress);
        let weak = Rc::downgrade(self);
        bg::run_bg(
            move || {
                metis_remote::ensure_polkit_agent();
                work()
            },
            move |result| {
                let Some(card) = weak.upgrade() else { return };
                card.set_busy(false, "");
                match result {
                    Ok(value) => done(&card, value),
                    Err(err) => {
                        tracing::warn!(code = %err.code, %err.message, "login screen step failed");
                        card.set_message(&error_text(&err), true);
                    }
                }
                card.notify_changed();
            },
        );
    }

    fn install(self: &Rc<Self>) {
        let packages = self
            .state
            .borrow()
            .as_ref()
            .map(|ls| ls.missing_packages.join(", "))
            .unwrap_or_default();
        self.run(
            tr("Installing %1… this can take a few minutes.").replace("%1", &packages),
            client::login_screen_install,
            |card, installed| {
                card.set_message(
                    &if installed.packages.is_empty() {
                        tr("Everything was already installed.")
                    } else {
                        tr("Installed %1.").replace("%1", &installed.packages.join(", "))
                    },
                    false,
                );
            },
        );
    }

    fn setup(self: &Rc<Self>) {
        self.run(
            tr("Waiting for administrator approval…"),
            client::login_screen_setup,
            |card, applied| {
                card.set_message(
                    &if applied.changed.is_empty() {
                        tr("greetd already starts the Metis login screen.")
                    } else {
                        tr("greetd now starts the Metis login screen. Turn it on below to use it.")
                    },
                    false,
                );
            },
        );
    }

    fn confirm_switch(self: &Rc<Self>, on: bool) {
        let previous = self
            .state
            .borrow()
            .as_ref()
            .and_then(|ls| dm_name(ls.previous_dm.as_deref()))
            .unwrap_or_else(|| tr("the previous login screen"));
        let (title, body, accept) = if on {
            (
                tr("Use the Metis login screen?"),
                tr(
                    "From the next restart this computer starts with the Metis login screen \
                    instead of %1. Your current session is not affected.\n\n\
                    If the login screen does not appear, press Ctrl+Alt+F3, sign in on the text \
                    console and run:\nsudo metis-authctl login-screen off",
                )
                .replace("%1", &previous),
                tr("Turn on"),
            )
        } else {
            (
                tr("Go back to %1?").replace("%1", &previous),
                tr(
                    "From the next restart this computer starts with %1 again. Your sign-in \
                    settings are kept, so you can turn the Metis login screen back on at any time.",
                )
                .replace("%1", &previous),
                tr("Turn off"),
            )
        };
        let accept_card = Rc::downgrade(self);
        let cancel_card = Rc::downgrade(self);
        let shown = dialog::confirm(
            &title,
            &body,
            dialog::ConfirmButtons {
                cancel: tr("Cancel"),
                accept,
                accept_destructive: false,
            },
            Rc::new(move || {
                if let Some(card) = accept_card.upgrade() {
                    card.switch_to(on);
                }
            }),
            Rc::new(move || {
                if let Some(card) = cancel_card.upgrade() {
                    card.update();
                }
            }),
        );
        if !shown {
            self.switch_to(on);
        }
    }

    fn switch_to(self: &Rc<Self>, on: bool) {
        self.run(
            tr("Waiting for administrator approval…"),
            move || client::login_screen_switch(on),
            |card, switched| {
                let dm = dm_name(switched.boot_dm.as_deref())
                    .unwrap_or_else(|| tr("the previous login screen"));
                let text = match (switched.changed, switched.enabled) {
                    (true, true) => tr("The Metis login screen starts at the next restart."),
                    (true, false) => tr("%1 starts at the next restart.").replace("%1", &dm),
                    (false, true) => tr("The Metis login screen is already on."),
                    (false, false) => tr("The Metis login screen is already off."),
                };
                card.set_message(&text, false);
            },
        );
    }

    fn preview(&self) {
        let Some(path) = self
            .state
            .borrow()
            .as_ref()
            .and_then(|ls| ls.greeter.clone())
        else {
            return;
        };
        match std::process::Command::new(&path)
            .arg("--demo")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                // Reap it so it doesn't linger as a zombie.
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                self.set_message(
                    &tr("Preview opened. Sign in with the password “demo” to close it."),
                    false,
                );
            }
            Err(err) => self.set_message(
                &tr("Could not open the preview: %1").replace("%1", &err.to_string()),
                true,
            ),
        }
    }

    fn confirm_restart(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let shown = dialog::confirm(
            &tr("Restart now?"),
            &tr("Open apps will close. Save your work first."),
            dialog::ConfirmButtons {
                cancel: tr("Cancel"),
                accept: tr("Restart"),
                accept_destructive: true,
            },
            Rc::new(move || {
                if let Some(card) = weak.upgrade() {
                    card.reboot();
                }
            }),
            Rc::new(|| {}),
        );
        if !shown {
            self.reboot();
        }
    }

    fn reboot(&self) {
        let result = metis_config::system_bin::find_system_binary("systemctl")
            .ok_or_else(|| std::io::Error::other("systemctl not found"))
            .and_then(|systemctl| {
                std::process::Command::new(systemctl)
                    .arg("reboot")
                    .stdin(Stdio::null())
                    .spawn()
            });
        match result {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(err) => self.set_message(
                &tr("Could not restart: %1").replace("%1", &err.to_string()),
                true,
            ),
        }
    }
}

fn error_text(err: &ErrorBody) -> String {
    if err.is_cancelled() {
        tr("Authorisation was cancelled; nothing changed.")
    } else if err.code == client::HELPER_MISSING {
        super::error_text(err)
    } else {
        err.message.clone()
    }
}
