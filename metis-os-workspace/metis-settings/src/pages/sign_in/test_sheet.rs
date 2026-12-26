//! "Test sign-in": runs the device flow with the details being edited (on a
//! worker thread, as the current user), shows URL / code / QR with a
//! countdown, then who signed in and which local account they would get.
//! Nothing is written.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use metis_authctl::probe::{self, DeviceCode, ProbeEnv, TestError, TestReport};
use metis_i18n::tr;
use metis_oidc::config::IdpConfig;
use metis_oidc::mapping::{LinkTable, MappedVia};

use crate::{dialog, ui};

/// Offer to link (`user`, `idp`, `sub`).
pub type OnLink = Rc<dyn Fn(String, String, String)>;

/// QR modules: width and row-major dark flags.
type QrModules = Rc<RefCell<Option<(usize, Vec<bool>)>>>;

enum Msg {
    Code(DeviceCode),
    Done(Result<TestReport, (bool, String)>),
}

struct Sheet {
    stack: gtk::Stack,
    connecting: gtk::Label,
    title: gtk::Label,
    qr: gtk::DrawingArea,
    modules: QrModules,
    url: gtk::Label,
    open: gtk::Button,
    open_url: RefCell<String>,
    open_connected: Cell<bool>,
    code: gtk::Label,
    progress: gtk::ProgressBar,
    expires: gtk::Label,
    deadline: Cell<Option<Instant>>,
    lifetime: Cell<u64>,
    result: gtk::Box,
    cancel: Arc<AtomicBool>,
    finished: Cell<bool>,
}

pub fn open(
    name: String,
    idp: IdpConfig,
    require_mfa: bool,
    links: Option<LinkTable>,
    on_link: OnLink,
) {
    let sheet = Rc::new(build());
    let label = idp
        .label
        .clone()
        .unwrap_or_else(|| tr("your identity provider"));
    sheet
        .connecting
        .set_text(&tr("Contacting %1…").replace("%1", &label));

    let cancel = sheet.cancel.clone();
    let on_cancel: Rc<dyn Fn()> = Rc::new(move || cancel.store(true, Ordering::SeqCst));
    if dialog::is_open() {
        return;
    }
    if !dialog::present(&tr("Test sign-in"), &sheet.stack, on_cancel) {
        return;
    }

    let (tx, rx) = mpsc::channel::<Msg>();
    let cancel = sheet.cancel.clone();
    let probe_name = name.clone();
    let spawned = std::thread::Builder::new()
        .name("metis-signin-test".into())
        .spawn(move || {
            let http = metis_oidc::http::UreqClient::new(metis_oidc::http::DEFAULT_TIMEOUT);
            let code_tx = tx.clone();
            let mut on_code = |code: &DeviceCode| {
                let _ = code_tx.send(Msg::Code(code.clone()));
            };
            let cancelled = || cancel.load(Ordering::SeqCst);
            let sleep = |d: Duration| std::thread::sleep(d);
            let account_uid = |user: &str| metis_authctl::accounts::account_uid(user);
            let now = metis_oidc::now_unix;
            let mut env = ProbeEnv {
                http: &http,
                on_code: &mut on_code,
                cancelled: &cancelled,
                sleep: &sleep,
                account_uid: &account_uid,
                now: &now,
            };
            let result = probe::run(&mut env, &probe_name, &idp, require_mfa, links.as_ref())
                .map_err(|e| (matches!(e, TestError::Cancelled), e.to_string()));
            let _ = tx.send(Msg::Done(result));
        });
    if let Err(err) = spawned {
        sheet.show_failure(&tr("Could not start the test: %1").replace("%1", &err.to_string()));
        return;
    }

    let sheet_poll = sheet.clone();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        loop {
            match rx.try_recv() {
                Ok(Msg::Code(code)) => sheet_poll.show_code(&code),
                Ok(Msg::Done(result)) => {
                    sheet_poll.finished.set(true);
                    match result {
                        Ok(report) => sheet_poll.show_report(&report, &name, on_link.clone()),
                        Err((true, _)) => {}
                        Err((false, message)) => sheet_poll.show_failure(&message),
                    }
                    return glib::ControlFlow::Break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return glib::ControlFlow::Break,
            }
        }
        sheet_poll.tick();
        glib::ControlFlow::Continue
    });
}

fn build() -> Sheet {
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(crate::motion::ms(150));
    stack.set_vhomogeneous(false);
    stack.add_css_class("metis-settings-signin-test");

    let spinner = gtk::Spinner::new();
    spinner.start();
    spinner.set_size_request(32, 32);
    let connecting = gtk::Label::new(None);
    connecting.add_css_class("metis-settings-hint");
    let busy = gtk::Box::new(gtk::Orientation::Vertical, 12);
    busy.set_margin_top(24);
    busy.set_margin_bottom(24);
    busy.append(&spinner);
    busy.append(&connecting);
    stack.add_named(&busy, Some("connecting"));

    let title = gtk::Label::new(None);
    title.add_css_class("metis-settings-row-title");
    title.set_xalign(0.0);
    title.set_wrap(true);
    let modules: QrModules = Rc::new(RefCell::new(None));
    let qr = gtk::DrawingArea::new();
    qr.set_content_width(180);
    qr.set_content_height(180);
    qr.set_halign(gtk::Align::Center);
    qr.add_css_class("metis-settings-signin-qr");
    {
        let modules = modules.clone();
        qr.set_draw_func(move |_, cr, w, h| {
            if let Some((width, dark)) = modules.borrow().as_ref() {
                draw_qr(cr, w, h, *width, dark);
            }
        });
    }
    let url = gtk::Label::new(None);
    url.set_selectable(true);
    url.set_wrap(true);
    url.set_wrap_mode(gtk::pango::WrapMode::Char);
    url.add_css_class("metis-settings-signin-url");
    let open = gtk::Button::with_label(&tr("Open in browser"));
    open.add_css_class("suggested-action");
    let code = gtk::Label::new(None);
    code.set_selectable(true);
    code.add_css_class("metis-settings-signin-device-code");
    let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
    copy.add_css_class("flat");
    copy.set_tooltip_text(Some(&tr("Copy code")));
    {
        let code = code.clone();
        copy.connect_clicked(move |b| b.clipboard().set_text(&code.text()));
    }
    let code_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    code_row.set_halign(gtk::Align::Center);
    code_row.append(&code);
    code_row.append(&copy);
    let progress = gtk::ProgressBar::new();
    progress.add_css_class("metis-settings-signin-progress");
    let expires = gtk::Label::new(None);
    expires.add_css_class("metis-settings-hint");
    let cancel_button = gtk::Button::with_label(&tr("Cancel"));
    cancel_button.add_css_class("metis-settings-secondary");
    cancel_button.connect_clicked(|_| dialog::dismiss(true));
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.append(&cancel_button);
    actions.append(&open);
    let waiting = gtk::Box::new(gtk::Orientation::Vertical, 10);
    waiting.append(&title);
    waiting.append(&ui::hint(&tr(
        "Scan the code with your phone, or open the address and enter the code. \
         Use the account you want to test.",
    )));
    waiting.append(&qr);
    waiting.append(&url);
    waiting.append(&code_row);
    waiting.append(&progress);
    waiting.append(&expires);
    waiting.append(&actions);
    stack.add_named(&waiting, Some("code"));

    let result = gtk::Box::new(gtk::Orientation::Vertical, 10);
    stack.add_named(&result, Some("result"));
    stack.set_visible_child_name("connecting");

    Sheet {
        stack,
        connecting,
        title,
        qr,
        modules,
        url,
        open,
        open_url: RefCell::new(String::new()),
        open_connected: Cell::new(false),
        code,
        progress,
        expires,
        deadline: Cell::new(None),
        lifetime: Cell::new(1),
        result,
        cancel: Arc::new(AtomicBool::new(false)),
        finished: Cell::new(false),
    }
}

/// Black on white with a four-module quiet zone regardless of theme, so
/// phone cameras can read it.
fn draw_qr(cr: &gtk::cairo::Context, w: i32, h: i32, width: usize, dark: &[bool]) {
    if width == 0 {
        return;
    }
    let cells = width + 8;
    let cell = (f64::from(w.min(h)) / cells as f64).floor().max(1.0);
    let side = cell * cells as f64;
    let x0 = ((f64::from(w) - side) / 2.0).floor();
    let y0 = ((f64::from(h) - side) / 2.0).floor();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.rectangle(x0, y0, side, side);
    let _ = cr.fill();
    cr.set_source_rgb(0.0, 0.0, 0.0);
    for (i, is_dark) in dark.iter().enumerate() {
        if *is_dark {
            cr.rectangle(
                x0 + (i % width + 4) as f64 * cell,
                y0 + (i / width + 4) as f64 * cell,
                cell,
                cell,
            );
        }
    }
    let _ = cr.fill();
}

fn countdown(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl Sheet {
    fn show_code(self: &Rc<Self>, code: &DeviceCode) {
        self.title
            .set_text(&tr("Sign in with %1").replace("%1", &code.idp_label));
        *self.modules.borrow_mut() = metis_oidc::qr::modules(code.open_url()).ok();
        self.qr.set_visible(self.modules.borrow().is_some());
        self.qr.queue_draw();
        self.url.set_text(&code.url);
        self.code.set_text(&code.code);
        *self.open_url.borrow_mut() = code.open_url().to_string();
        self.lifetime.set(code.expires_in.max(1));
        self.deadline
            .set(Some(Instant::now() + Duration::from_secs(code.expires_in)));
        self.open.set_sensitive(true);
        if !self.open_connected.replace(true) {
            let weak = Rc::downgrade(self);
            self.open.connect_clicked(move |button| {
                let Some(sheet) = weak.upgrade() else { return };
                if !button.is_sensitive() {
                    return;
                }
                button.set_sensitive(false);
                let url = sheet.open_url.borrow().clone();
                let window = button.root().and_downcast::<gtk::Window>();
                gtk::UriLauncher::new(&url).launch(
                    window.as_ref(),
                    gtk::gio::Cancellable::NONE,
                    |result| {
                        if let Err(err) = result {
                            tracing::warn!(%err, "could not open the sign-in page");
                        }
                    },
                );
            });
        }
        self.tick();
        self.stack.set_visible_child_name("code");
    }

    fn tick(&self) {
        let Some(deadline) = self.deadline.get() else {
            return;
        };
        if self.finished.get() {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now()).as_secs();
        self.progress
            .set_fraction((left as f64 / self.lifetime.get() as f64).clamp(0.0, 1.0));
        self.expires.set_text(
            &tr("Waiting for approval · code expires in %1").replace("%1", &countdown(left)),
        );
    }

    fn clear_result(&self) {
        while let Some(child) = self.result.first_child() {
            self.result.remove(&child);
        }
    }

    fn heading(&self, ok: bool, text: &str) {
        let icon = gtk::Image::from_icon_name(if ok {
            "emblem-ok-symbolic"
        } else {
            "dialog-warning-symbolic"
        });
        icon.set_pixel_size(28);
        icon.add_css_class(if ok {
            "metis-settings-signin-ok-icon"
        } else {
            "metis-settings-signin-warn-icon"
        });
        let label = gtk::Label::new(Some(text));
        label.add_css_class("metis-settings-row-title");
        label.set_wrap(true);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&icon);
        row.append(&label);
        self.result.append(&row);
    }

    fn done_button(&self, extra: Option<gtk::Button>) {
        let done = gtk::Button::with_label(&tr("Done"));
        done.add_css_class("suggested-action");
        done.connect_clicked(|_| dialog::dismiss(false));
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_halign(gtk::Align::End);
        if let Some(extra) = extra {
            actions.append(&extra);
        }
        actions.append(&done);
        self.result.append(&actions);
    }

    fn show_failure(&self, message: &str) {
        self.clear_result();
        self.heading(false, &tr("The test sign-in did not complete"));
        self.result.append(&ui::hint(message));
        self.done_button(None);
        self.stack.set_visible_child_name("result");
    }

    fn show_report(&self, report: &TestReport, idp_name: &str, on_link: OnLink) {
        self.clear_result();
        let ok = report.would_sign_in();
        self.heading(
            ok,
            &if ok {
                tr("%1 can sign in on the login screen").replace("%1", &report.display_name)
            } else {
                tr("%1 could not sign in on the login screen").replace("%1", &report.display_name)
            },
        );
        let grid = gtk::Grid::new();
        grid.set_row_spacing(6);
        grid.set_column_spacing(16);
        grid.add_css_class("metis-settings-signin-report");
        let account = match (&report.mapped_user, &report.mapping_error) {
            (Some(user), _) => {
                let via = match report.mapped_via {
                    Some(MappedVia::Link) => tr("linked account"),
                    Some(MappedVia::ClaimRule) => tr("username pattern"),
                    None => String::new(),
                };
                let mut text = format!("{user} ({via})");
                if !report.account_exists {
                    text.push_str(" — ");
                    text.push_str(&tr("no such local account"));
                }
                if report.protected_account {
                    text.push_str(" — ");
                    text.push_str(&tr("system accounts cannot sign in this way"));
                }
                text
            }
            (None, Some(err)) => tr("not mapped: %1").replace("%1", err),
            (None, None) => tr("not mapped"),
        };
        let rows = [
            (tr("Subject"), report.sub.clone()),
            (
                tr("Email"),
                report.email.clone().unwrap_or_else(|| "—".into()),
            ),
            (
                tr("Groups"),
                if report.groups.is_empty() {
                    "—".into()
                } else {
                    report.groups.join(", ")
                },
            ),
            (
                tr("Multi-factor"),
                if report.mfa { tr("yes") } else { tr("no") },
            ),
            (tr("Local account"), account),
        ];
        for (i, (key, value)) in rows.iter().enumerate() {
            let k = gtk::Label::new(Some(key));
            k.set_xalign(0.0);
            k.set_valign(gtk::Align::Start);
            k.add_css_class("metis-settings-hint");
            let v = gtk::Label::new(Some(value));
            v.set_xalign(0.0);
            v.set_wrap(true);
            v.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            v.set_selectable(true);
            v.set_hexpand(true);
            grid.attach(&k, 0, i as i32, 1, 1);
            grid.attach(&v, 1, i as i32, 1, 1);
        }
        self.result.append(&grid);
        if let Some(reason) = &report.not_authorized {
            let label = gtk::Label::new(Some(&tr("Not allowed: %1").replace("%1", reason)));
            label.add_css_class("metis-settings-error");
            label.set_wrap(true);
            label.set_xalign(0.0);
            self.result.append(&label);
        }
        if !report.links_checked && report.mapped_via != Some(MappedVia::Link) {
            self.result.append(&ui::hint(&tr(
                "Linked accounts were not checked (they need administrator access). \
                 Someone linked below can still sign in.",
            )));
        }
        let link = (report.mapped_user.is_none() || !report.account_exists).then(|| {
            let button = gtk::Button::with_label(&tr("Link to a local account…"));
            let sub = report.sub.clone();
            let idp = idp_name.to_string();
            let suggestion = report
                .email
                .as_deref()
                .and_then(|e| e.split('@').next())
                .unwrap_or_default()
                .to_string();
            button.connect_clicked(move |_| {
                // Replace this result sheet in place. Dismissing first would
                // schedule a hide that closes the Link account sheet.
                on_link(suggestion.clone(), idp.clone(), sub.clone());
            });
            button
        });
        self.done_button(link);
        self.stack.set_visible_child_name("result");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_is_minutes_and_seconds() {
        assert_eq!(countdown(0), "0:00");
        assert_eq!(countdown(299), "4:59");
    }
}
