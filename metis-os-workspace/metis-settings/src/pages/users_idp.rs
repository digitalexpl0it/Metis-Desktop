//! Settings → Users: link the signed-in account to a work or school identity.
//!
//! The device flow runs as the user. After Okta (or another IdP) approves,
//! `pkexec metis-authctl link-self` re-verifies the ID token and binds only
//! the caller's own account. That asks for the user's password, not an
//! administrator password.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use metis_authctl::client;
use metis_authctl::probe::{self, DeviceCode, ProbeEnv, TestError};
use metis_authctl::self_link::SelfLinkStatus;
use metis_authctl::status::Status;
use metis_config::auth::AuthMode;
use metis_i18n::tr;
use zeroize::Zeroizing;

use crate::{bg, dialog, ui};

/// QR modules: width and row-major dark flags.
type QrModules = Rc<RefCell<Option<(usize, Vec<bool>)>>>;

pub fn section() -> gtk::Box {
    let (card, body) =
        ui::section_with_icon(&tr("Work or school account"), "network-server-symbolic");

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    row.add_css_class("metis-settings-idp-row");
    row.set_hexpand(true);

    let icon_frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    icon_frame.add_css_class("metis-settings-idp-icon");
    icon_frame.set_size_request(44, 44);
    icon_frame.set_hexpand(false);
    icon_frame.set_vexpand(false);
    icon_frame.set_halign(gtk::Align::Center);
    icon_frame.set_valign(gtk::Align::Center);
    icon_frame.set_overflow(gtk::Overflow::Hidden);
    let icon = gtk::Image::from_icon_name("avatar-default-symbolic");
    icon.set_pixel_size(22);
    icon.set_hexpand(false);
    icon.set_vexpand(false);
    icon.set_halign(gtk::Align::Center);
    icon.set_valign(gtk::Align::Center);
    icon_frame.append(&icon);
    row.append(&icon_frame);

    let text = gtk::Box::new(gtk::Orientation::Vertical, 3);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some(&tr("Checking…")));
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.add_css_class("metis-settings-row-title");
    title_row.append(&title);
    let badge = gtk::Label::new(Some(&tr("Linked")));
    badge.add_css_class("metis-settings-badge");
    badge.add_css_class("success");
    badge.set_valign(gtk::Align::Center);
    badge.set_visible(false);
    title_row.append(&badge);
    text.append(&title_row);
    let detail = gtk::Label::new(None);
    detail.set_xalign(0.0);
    detail.set_wrap(true);
    detail.add_css_class("metis-settings-idp-meta");
    text.append(&detail);
    let meta = gtk::Label::new(None);
    meta.set_xalign(0.0);
    meta.set_wrap(true);
    meta.set_selectable(true);
    meta.add_css_class("metis-settings-idp-meta");
    text.append(&meta);
    row.append(&text);

    let unlink = gtk::Button::with_label(&tr("Unlink"));
    unlink.add_css_class("flat");
    unlink.add_css_class("destructive-action");
    unlink.set_valign(gtk::Align::Center);
    unlink.set_visible(false);
    let link = gtk::Button::with_label(&tr("Link…"));
    link.add_css_class("suggested-action");
    link.set_valign(gtk::Align::Center);
    link.set_visible(false);
    row.append(&unlink);
    row.append(&link);
    body.append(&row);

    let hint = ui::hint("");
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.set_visible(false);
    body.append(&hint);

    let state = Rc::new(Card {
        icon,
        title,
        badge,
        detail,
        meta,
        hint,
        link: link.clone(),
        unlink: unlink.clone(),
        snapshot: RefCell::new(None),
    });
    {
        let state = state.clone();
        link.connect_clicked(move |_| {
            if let Some(snapshot) = state.snapshot.borrow().clone() {
                open_link_sheet(state.clone(), snapshot);
            }
        });
    }
    {
        let state = state.clone();
        unlink.connect_clicked(move |_| confirm_unlink(state.clone()));
    }
    refresh(state);
    card
}

struct Card {
    icon: gtk::Image,
    title: gtk::Label,
    badge: gtk::Label,
    detail: gtk::Label,
    meta: gtk::Label,
    hint: gtk::Label,
    link: gtk::Button,
    unlink: gtk::Button,
    snapshot: RefCell<Option<SelfLinkStatus>>,
}

fn refresh(card: Rc<Card>) {
    bg::run_bg(
        || {
            metis_remote::ensure_polkit_agent();
            let snapshot = client::my_link()?;
            let status = metis_authctl::status::collect(&metis_authctl::Paths::system());
            Ok((snapshot, status))
        },
        move |result: Result<(SelfLinkStatus, Status), client::ErrorBody>| match result {
            Ok((snapshot, status)) => show(&card, snapshot, &status),
            Err(err) if err.is_cancelled() => {
                show_message(
                    &card,
                    "dialog-warning-symbolic",
                    &tr("Could not read your linked account"),
                    &tr("Try again in a moment."),
                    "",
                    "",
                    false,
                );
                card.link.set_visible(false);
                card.unlink.set_visible(false);
            }
            Err(err) if err.code == client::HELPER_MISSING => {
                show_message(
                    &card,
                    "dialog-warning-symbolic",
                    &tr("Sign-in helper missing"),
                    &tr("Accounts cannot be linked until metis-authctl is installed."),
                    "",
                    "",
                    false,
                );
                card.link.set_visible(false);
                card.unlink.set_visible(false);
            }
            Err(_) => {
                let status = metis_authctl::status::collect(&metis_authctl::Paths::system());
                if status.idp_name.is_none() {
                    show_message(
                        &card,
                        "network-server-symbolic",
                        &tr("No identity provider"),
                        &tr("An administrator can add one in Sign-in & Identity."),
                        "",
                        "",
                        false,
                    );
                    card.link.set_visible(false);
                    card.unlink.set_visible(false);
                    return;
                }
                show_message(
                    &card,
                    "avatar-default-symbolic",
                    &tr("Not linked"),
                    &tr("Link your work or school account to use it on the login screen."),
                    "",
                    "",
                    false,
                );
                card.link.set_visible(status.allow_self_link);
                card.unlink.set_visible(false);
            }
        },
    );
}

fn show_message(
    card: &Card,
    icon: &str,
    title: &str,
    detail: &str,
    meta: &str,
    hint: &str,
    linked: bool,
) {
    card.icon.set_icon_name(Some(icon));
    card.title.set_text(title);
    card.badge.set_visible(linked);
    card.detail.set_text(detail);
    card.detail.set_visible(!detail.is_empty());
    card.meta.set_text(meta);
    card.meta.set_visible(!meta.is_empty());
    card.hint.set_text(hint);
    card.hint.set_visible(!hint.is_empty());
}

fn login_hint(status: &Status, idp_label: &str) -> String {
    match &status.mode {
        AuthMode::Local => tr(
            "The login screen still uses local passwords only. An administrator can turn on organisation sign-in in Sign-in & Identity.",
        ),
        AuthMode::LocalIdp(_) | AuthMode::Idp(_) if status.login_screen_follows() => {
            tr("You can use this %1 account on the login screen.").replace("%1", idp_label)
        }
        AuthMode::LocalIdp(_) | AuthMode::Idp(_) => {
            tr("Organisation sign-in is configured, but the login screen is not using it yet.")
        }
    }
}

fn show(card: &Card, snapshot: SelfLinkStatus, status: &Status) {
    let idp_label = snapshot
        .idp_label
        .clone()
        .or_else(|| snapshot.idp_name.clone())
        .unwrap_or_else(|| tr("work or school"));
    match (&snapshot.link, snapshot.idp_name.as_deref()) {
        (Some(link), _) => {
            show_message(
                card,
                "avatar-default-symbolic",
                &idp_label,
                &tr("Linked to local account %1").replace("%1", &snapshot.user),
                &tr("Identity %1").replace("%1", &link.sub),
                &login_hint(status, &idp_label),
                true,
            );
            card.link.set_visible(false);
            card.unlink.set_visible(snapshot.allow_self_link);
        }
        (None, Some(_)) if snapshot.allow_self_link => {
            show_message(
                card,
                "avatar-default-symbolic",
                &tr("Not linked"),
                &tr("Sign in with %1 to use that account on this computer.")
                    .replace("%1", &idp_label),
                &tr("Local account %1").replace("%1", &snapshot.user),
                &tr("Linking asks for your password, not an administrator password."),
                false,
            );
            card.link.set_visible(true);
            card.unlink.set_visible(false);
        }
        (None, Some(_)) => {
            show_message(
                card,
                "changes-prevent-symbolic",
                &tr("Linking is turned off"),
                &tr("Your organisation does not allow users to link their own accounts."),
                "",
                &tr("Ask an administrator to link this account."),
                false,
            );
            card.link.set_visible(false);
            card.unlink.set_visible(false);
        }
        (None, None) => {
            show_message(
                card,
                "network-server-symbolic",
                &tr("No identity provider"),
                &tr("An administrator can add one in Sign-in & Identity."),
                "",
                "",
                false,
            );
            card.link.set_visible(false);
            card.unlink.set_visible(false);
        }
    }
    *card.snapshot.borrow_mut() = Some(snapshot);
}

fn confirm_unlink(card: Rc<Card>) {
    dialog::confirm(
        &tr("Unlink work or school account?"),
        &tr(
            "You will no longer be able to sign in with that account unless a username pattern maps you.",
        ),
        dialog::ConfirmButtons {
            cancel: tr("Cancel"),
            accept: tr("Unlink"),
            accept_destructive: true,
        },
        Rc::new(move || {
            let card = card.clone();
            bg::run_bg(
                || {
                    metis_remote::ensure_polkit_agent();
                    client::unlink_self()
                },
                move |result| match result {
                    Ok(_) => refresh(card),
                    Err(err) if err.is_cancelled() => {}
                    Err(err) => show_message(
                        &card,
                        "dialog-warning-symbolic",
                        &tr("Could not unlink"),
                        &err.message,
                        "",
                        "",
                        false,
                    ),
                },
            );
        }),
        Rc::new(|| {}),
    );
}

enum Msg {
    Code(DeviceCode),
    Done(Result<Zeroizing<String>, String>),
}

fn open_link_sheet(card: Rc<Card>, _snapshot: SelfLinkStatus) {
    if dialog::is_open() {
        return;
    }
    let status = metis_authctl::status::collect(&metis_authctl::Paths::system());
    let Some(idp) = status.idp.clone() else {
        show_message(
            &card,
            "network-server-symbolic",
            &tr("No identity provider"),
            &tr("An administrator can add one in Sign-in & Identity."),
            "",
            "",
            false,
        );
        return;
    };
    let require_mfa = status.require_mfa || idp.require_mfa;

    let sheet = Rc::new(LinkSheet::build());
    let cancel = sheet.cancel.clone();
    if !dialog::present(
        &tr("Link work or school account"),
        &sheet.stack,
        Rc::new(move || cancel.store(true, Ordering::SeqCst)),
    ) {
        return;
    }

    let (tx, rx) = mpsc::channel::<Msg>();
    let cancel_flag = sheet.cancel.clone();
    let idp_thread = idp.clone();
    let spawned = std::thread::Builder::new()
        .name("metis-self-link".into())
        .spawn(move || {
            let http = metis_oidc::http::UreqClient::new(metis_oidc::http::DEFAULT_TIMEOUT);
            let code_tx = tx.clone();
            let mut on_code = |code: &DeviceCode| {
                let _ = code_tx.send(Msg::Code(code.clone()));
            };
            let cancelled = || cancel_flag.load(Ordering::SeqCst);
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
            let result = probe::approve(&mut env, &idp_thread, require_mfa)
                .map(|approved| approved.id_token)
                .map_err(|e| match e {
                    TestError::Cancelled => String::new(),
                    other => other.to_string(),
                });
            let _ = tx.send(Msg::Done(result));
        });
    if let Err(err) = spawned {
        sheet.show_failure(&tr("Could not start linking: %1").replace("%1", &err.to_string()));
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
                        Ok(token) => finish_link(card.clone(), sheet_poll.clone(), token),
                        Err(message) if message.is_empty() => {}
                        Err(message) => sheet_poll.show_failure(&message),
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

fn finish_link(card: Rc<Card>, sheet: Rc<LinkSheet>, token: Zeroizing<String>) {
    sheet.connecting.set_text(&tr("Waiting for your password…"));
    sheet.stack.set_visible_child_name("connecting");
    bg::run_bg(
        move || {
            metis_remote::ensure_polkit_agent();
            client::link_self(&token)
        },
        move |result| match result {
            Ok(linked) => {
                dialog::dismiss(false);
                refresh(card);
                let _ = linked;
            }
            Err(err) if err.is_cancelled() => {
                sheet.show_failure(&tr("Linking was cancelled."));
            }
            Err(err) => sheet.show_failure(&err.message),
        },
    );
}

struct LinkSheet {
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

impl LinkSheet {
    fn build() -> Self {
        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_vhomogeneous(false);

        let spinner = gtk::Spinner::new();
        spinner.start();
        spinner.set_size_request(32, 32);
        let connecting = gtk::Label::new(Some(&tr("Contacting the identity provider…")));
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
        let open = gtk::Button::with_label(&tr("Open in browser"));
        open.add_css_class("suggested-action");
        let code = gtk::Label::new(None);
        code.set_selectable(true);
        code.add_css_class("metis-settings-signin-device-code");
        let progress = gtk::ProgressBar::new();
        let expires = gtk::Label::new(None);
        expires.add_css_class("metis-settings-hint");
        let cancel_button = gtk::Button::with_label(&tr("Cancel"));
        cancel_button.connect_clicked(|_| dialog::dismiss(true));
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_halign(gtk::Align::End);
        actions.append(&cancel_button);
        actions.append(&open);
        let waiting = gtk::Box::new(gtk::Orientation::Vertical, 10);
        waiting.append(&title);
        waiting.append(&ui::hint(&tr(
            "Sign in with the work or school account you want to use on this computer.",
        )));
        waiting.append(&qr);
        waiting.append(&url);
        waiting.append(&code);
        waiting.append(&progress);
        waiting.append(&expires);
        waiting.append(&actions);
        stack.add_named(&waiting, Some("code"));

        let result = gtk::Box::new(gtk::Orientation::Vertical, 10);
        stack.add_named(&result, Some("result"));
        stack.set_visible_child_name("connecting");

        Self {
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
        let lifetime = self.lifetime.get().max(1);
        self.progress
            .set_fraction((left as f64 / lifetime as f64).clamp(0.0, 1.0));
        self.expires.set_text(
            &tr("The code expires in %1").replace("%1", &format!("{}:{:02}", left / 60, left % 60)),
        );
    }

    fn show_failure(&self, message: &str) {
        while let Some(child) = self.result.first_child() {
            self.result.remove(&child);
        }
        let label = gtk::Label::new(Some(message));
        label.set_wrap(true);
        label.set_xalign(0.0);
        label.add_css_class("metis-settings-error");
        self.result.append(&label);
        let done = gtk::Button::with_label(&tr("Done"));
        done.set_halign(gtk::Align::End);
        done.connect_clicked(|_| dialog::dismiss(false));
        self.result.append(&done);
        self.stack.set_visible_child_name("result");
    }
}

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
