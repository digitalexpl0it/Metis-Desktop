//! Login screen: wallpaper, clock, login card, session picker, device-code
//! panel, power buttons.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::gdk::Key;
use gtk::glib::Propagation;
use gtk::prelude::*;
use metis_config::auth::{AuthMode, LOCAL_METHOD};
use metis_i18n::tr;
use zeroize::Zeroizing;

use crate::Options;
use crate::auth::{
    self, BrowserSignIn, DeviceCode, UiCommand, UiEvent, WorkerConfig, WorkerHandle,
};
use crate::backend::DEMO_IDP;
use crate::config::GreeterConfig;
use crate::sessions::{self, SessionMenu};
use crate::users::{self, LocalUser};
use crate::webview::{ApprovalView, NavigationPolicy, WebEvent};
use metis_protocol::auth_prompt::AuthAnswer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Busy,
    AwaitAnswer {
        secret: bool,
    },
    /// A legal banner is shown; Continue acknowledges it.
    AwaitAck,
}

/// Login-card photo. The source file is often hundreds of pixels; the card
/// only needs a small circle above the hostname.
const AVATAR_SIZE: i32 = 64;
/// Decode at 2× so the circle stays sharp on a HiDPI login screen.
const AVATAR_DECODE: i32 = AVATAR_SIZE * 2;

/// How this machine signs people in, as the login card presents it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SignIn {
    mode: AuthMode,
    /// Button text for the IdP ("Okta").
    idp_label: String,
    /// Icon for the IdP button (`auth.json` `icon`; `None` = generic).
    idp_icon: Option<String>,
    /// Extra hosts the embedded sign-in page may visit (issuer host,
    /// `web_allowed_hosts`).
    web_hosts: Vec<String>,
    /// Embed the IdP's page in the code panel (`greeter.json`, build feature).
    web_view: bool,
    /// Method selected when the greeter starts.
    default_method: String,
}

impl SignIn {
    fn load(demo: bool) -> Self {
        let (mut mode, file) = metis_config::auth::load_mode(&metis_config::auth::system_path());
        if demo && mode == AuthMode::Local {
            mode = AuthMode::LocalIdp(DEMO_IDP.into());
        }
        let idp_label = match (mode.idp(), &file) {
            (Some(name), Some(file)) => file.idp_label(name),
            (Some(name), None) if name == DEMO_IDP => "Okta".into(),
            (Some(name), None) => name.to_string(),
            (None, _) => String::new(),
        };
        let (idp_icon, web_hosts) = match (mode.idp(), &file) {
            (Some(name), Some(file)) => (file.idp_icon(name), file.idp_web_hosts(name)),
            _ => (None, Vec::new()),
        };
        let methods = mode.methods();
        let default_method = file
            .as_ref()
            .and_then(|f| f.default_method.clone())
            .filter(|m| methods.contains(m))
            .or_else(|| methods.first().cloned())
            .unwrap_or_else(|| LOCAL_METHOD.into());
        Self {
            mode,
            idp_label,
            idp_icon,
            web_hosts,
            web_view: false,
            default_method,
        }
    }

    /// Method answer for `select_method` (`None` = no `pam_metis` picker).
    fn method_answer(&self, selected: &str) -> Option<String> {
        match &self.mode {
            AuthMode::Local => None,
            AuthMode::LocalIdp(_) => Some(selected.to_string()),
            AuthMode::Idp(name) => Some(name.clone()),
        }
    }
}

/// Key icon of the password method (Adwaita and most other themes).
const ICON_PASSWORD: &str = "dialog-password-symbolic";
/// Generic "organisation account" icon when an IdP has no `icon`.
const ICON_ORGANISATION: &str = "network-workgroup-symbolic";
/// Pixel size of the glyph inside a method button.
const METHOD_ICON_PX: i32 = 24;
/// Same slot for every glyph so a logo badge cannot make one button taller.
const METHOD_ICON_SLOT_PX: i32 = 28;
/// Largest logo file the greeter will load.
const MAX_LOGO_BYTES: u64 = 512 * 1024;

/// What a method button shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MethodIcon {
    /// Freedesktop icon name.
    Named(String),
    /// Absolute path of an admin-supplied `.svg` / `.png` logo.
    File(std::path::PathBuf),
}

impl MethodIcon {
    /// From `auth.json` `icon` (already validated by `metis_config`).
    fn parse(icon: Option<&str>) -> Self {
        match icon {
            Some(path) if path.starts_with('/') => Self::File(path.into()),
            Some(name) => Self::Named(name.into()),
            None => Self::Named(ICON_ORGANISATION.into()),
        }
    }

    /// The glyph, falling back to the generic icon when a logo file is
    /// missing, oversized, unreadable or not an image.
    fn widget(&self) -> gtk::Widget {
        let generic = || {
            let image = gtk::Image::from_icon_name(ICON_ORGANISATION);
            image.set_pixel_size(METHOD_ICON_PX);
            image.upcast::<gtk::Widget>()
        };
        match self {
            Self::Named(name) => {
                let image = gtk::Image::from_icon_name(name);
                image.set_pixel_size(METHOD_ICON_PX);
                image.upcast()
            }
            Self::File(path) => {
                let small =
                    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_LOGO_BYTES);
                if !small {
                    tracing::warn!(path = %path.display(), "login icon missing or too large");
                    return generic();
                }
                // `Picture` would keep the file's intrinsic size; `Image`
                // honours `pixel-size`.
                let Some(paintable) = gtk::Picture::for_filename(path).paintable() else {
                    tracing::warn!(path = %path.display(), "login icon could not be loaded");
                    return generic();
                };
                let image = gtk::Image::from_paintable(Some(&paintable));
                image.set_pixel_size(METHOD_ICON_PX);
                image.add_css_class("metis-greeter-method-logo");
                image.upcast()
            }
        }
    }
}

/// One button of the sign-in method switch: a glyph over a short caption.
/// The tooltip and accessible label spell out the action for everyone who
/// cannot see the glyph.
fn method_button(icon: &MethodIcon, caption: &str, description: &str) -> gtk::ToggleButton {
    let glyph = icon.widget();
    glyph.add_css_class("metis-greeter-method-icon");
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    let slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
    slot.set_size_request(METHOD_ICON_SLOT_PX, METHOD_ICON_SLOT_PX);
    slot.set_halign(gtk::Align::Center);
    slot.append(&glyph);
    let label = gtk::Label::new(Some(caption));
    label.add_css_class("metis-greeter-method-caption");
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_max_width_chars(14);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);
    content.append(&slot);
    content.append(&label);
    let button = gtk::ToggleButton::builder().child(&content).build();
    button.add_css_class("metis-greeter-method");
    button.set_size_request(92, 76);
    button.set_tooltip_text(Some(description));
    button.update_property(&[gtk::accessible::Property::Label(description)]);
    button
}

/// QR modules (row-major, `true` = dark) for the device-code panel.
struct QrModules {
    width: usize,
    dark: Vec<bool>,
}

impl QrModules {
    fn encode(text: &str) -> Option<Self> {
        let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
        Some(Self {
            width: code.width(),
            dark: code
                .to_colors()
                .into_iter()
                .map(|c| c == qrcode::Color::Dark)
                .collect(),
        })
    }
}

/// Side panel shown while `pam_metis` polls the IdP.
struct DevicePanel {
    revealer: gtk::Revealer,
    panel: gtk::Box,
    title: gtk::Label,
    /// `web` (IdP page) or `code` (QR + code).
    stack: gtk::Stack,
    web_slot: gtk::Box,
    web_loading: gtk::Spinner,
    web: Rc<RefCell<Option<ApprovalView>>>,
    /// Flips between the page and the QR code; hidden without a page.
    switch_page: gtk::Button,
    /// Why the page is not shown (blocked host, offline, …) on the code page.
    note: gtk::Label,
    qr: gtk::DrawingArea,
    modules: Rc<RefCell<Option<QrModules>>>,
    url: gtk::Label,
    code: gtk::Label,
    copy: gtk::Button,
    use_password: gtk::Button,
    cancel: gtk::Button,
    countdown: Rc<Countdown>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl DevicePanel {
    fn countdown(&self) -> Rc<Countdown> {
        self.countdown.clone()
    }

    fn show_page(&self, page: &str) {
        self.stack.set_visible_child_name(page);
        let web = page == PAGE_WEB;
        self.switch_page.set_label(&if web {
            tr("Use another device")
        } else {
            tr("Back to sign-in page")
        });
        self.panel.set_size_request(
            if web {
                WEB_PANEL_WIDTH
            } else {
                CODE_PANEL_WIDTH
            },
            -1,
        );
    }

    fn close_web(&self) {
        if let Some(view) = self.web.borrow_mut().take() {
            view.close();
        }
        self.web_loading.stop();
        self.web_loading.set_visible(false);
    }

    fn tick(&self) {
        self.countdown.tick();
    }
}

/// Code-expiry bar; shared with the 1 s timer and resynced from `waiting`.
struct Countdown {
    progress: gtk::ProgressBar,
    expires: gtk::Label,
    deadline: Cell<Option<Instant>>,
    lifetime: Cell<u64>,
}

impl Countdown {
    fn tick(&self) {
        let Some(deadline) = self.deadline.get() else {
            return;
        };
        let left = deadline.saturating_duration_since(Instant::now()).as_secs();
        let lifetime = self.lifetime.get().max(1);
        self.progress
            .set_fraction((left as f64 / lifetime as f64).clamp(0.0, 1.0));
        self.expires.set_text(&if left == 0 {
            tr("The code has expired.")
        } else {
            tr("Waiting for approval · code expires in %1").replace("%1", &countdown(left))
        });
    }
}

struct Greeter {
    avatar: gtk::Picture,
    user_dropdown: gtk::DropDown,
    session_row: gtk::Box,
    session_dropdown: gtk::DropDown,
    sessions: RefCell<SessionMenu>,
    /// Last organisation-account choice, restored when Metis is selected again.
    idp_preferred: Cell<bool>,
    /// Ignore method-toggle handlers while the session picker rewrites them.
    updating_methods: Cell<bool>,
    other_entry: gtk::Entry,
    method_row: gtk::Box,
    local_toggle: gtk::ToggleButton,
    idp_toggle: gtk::ToggleButton,
    prompt_label: gtk::Label,
    password: gtk::PasswordEntry,
    visible_answer: gtk::Entry,
    message: gtk::Label,
    sign_in: gtk::Button,
    sign_in_label: gtk::Label,
    spinner: gtk::Spinner,
    device: DevicePanel,
    users: Vec<LocalUser>,
    sign_in_mode: SignIn,
    phase: Cell<Phase>,
    /// Typed password, answered automatically at the first secret prompt.
    pending_password: RefCell<Option<Zeroizing<String>>>,
    /// Last PAM error text of the current attempt (shown on failure).
    last_error: RefCell<Option<String>>,
    /// Cancels sent whose `Cancelled` has not arrived; events until then
    /// belong to the abandoned attempt.
    pending_cancels: Cell<u32>,
    /// True while PAM is waiting for the authorize redirect.
    browser_signin: Cell<bool>,
    /// Expected greeter callback while a browser sign-in is in flight.
    browser_redirect: RefCell<String>,
    /// Set after `Rc::new` so the web-view callback can finish the redirect.
    this: RefCell<std::rc::Weak<Greeter>>,
    commands: WorkerHandle,
    main_loop: glib::MainLoop,
    demo: bool,
    /// Black veil faded in over the login screen after a successful sign-in.
    fade_veil: gtk::Box,
}

pub fn run(
    options: &Options,
    config: &GreeterConfig,
    main_loop: glib::MainLoop,
) -> Result<(), String> {
    let menu = sessions::load_menu(
        &options.session_cmd,
        config.default_session.as_deref(),
        options.session_locked,
    );
    let (session_cmd, session_env) = menu
        .selected_session()
        .map(|session| (session.cmd.clone(), session.env()))
        .unwrap_or_else(|| {
            (
                options.session_cmd.clone(),
                vec![
                    "XDG_SESSION_TYPE=wayland".into(),
                    "XDG_SESSION_DESKTOP=metis".into(),
                ],
            )
        });
    tracing::info!(
        sessions = menu.sessions.len(),
        selected = menu.selected_session().map(|session| session.key()),
        picker = menu.show_picker(),
        "login sessions"
    );
    let (commands, events) = auth::spawn(WorkerConfig {
        demo: options.demo,
        session_cmd,
        session_env,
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
    // Clock and login card share one column so a short preview window cannot
    // centre the card over the time and date.
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.set_hexpand(true);
    column.set_vexpand(true);
    column.append(&clock());

    let mut sign_in = SignIn::load(options.demo);
    sign_in.web_view = crate::config::web_view_enabled(config);
    tracing::info!(
        mode = sign_in.mode.kind(),
        web_view = sign_in.web_view,
        "sign-in mode"
    );
    let greeter = Rc::new(build_card(
        users,
        sign_in,
        commands,
        main_loop.clone(),
        options.demo,
        menu,
    ));
    *greeter.this.borrow_mut() = Rc::downgrade(&greeter);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.set_halign(gtk::Align::Center);
    row.set_valign(gtk::Align::Center);
    row.set_hexpand(true);
    row.set_vexpand(true);
    row.append(&card_box(&greeter, config));
    row.append(&greeter.device.revealer);
    column.append(&row);
    overlay.add_overlay(&column);
    overlay.add_overlay(&crate::status::status_row());
    overlay.add_overlay(&power_row(&greeter));
    overlay.add_overlay(&greeter.fade_veil);
    window.set_child(Some(&overlay));

    wire_input(&greeter, &window);
    wire_device_panel(&greeter);
    listen(&greeter, events);

    {
        let main_loop = main_loop.clone();
        window.connect_close_request(move |_| {
            main_loop.quit();
            Propagation::Proceed
        });
    }
    // cage 0.2.1 (Ubuntu 26.04) aborts if a client asks for fullscreen before
    // the xdg surface is mapped (`surface->initialized`). Request it on map
    // instead: cage then keeps running, and a newer cage still goes fullscreen.
    window.connect_map(|window| window.fullscreen());
    crate::theme::install_login_cursors(&window);
    window.present();
    let focus = greeter.clone();
    glib::idle_add_local_once(move || focus.focus_input());
    Ok(())
}

fn fade_veil() -> gtk::Box {
    let veil = gtk::Box::new(gtk::Orientation::Vertical, 0);
    veil.add_css_class("metis-greeter-veil");
    veil.set_hexpand(true);
    veil.set_vexpand(true);
    veil.set_opacity(0.0);
    veil.set_can_target(false);
    veil
}

fn wallpaper(config: &GreeterConfig) -> gtk::Widget {
    match config.paint() {
        metis_config::GreeterPaint::Solid => solid_background(config.solid_color()),
        metis_config::GreeterPaint::Gradient => gradient_background(
            config.gradient_start_color(),
            config.gradient_end_color(),
            config.gradient_direction(),
        ),
        metis_config::GreeterPaint::Picture => picture_background(config),
    }
}

fn picture_background(config: &GreeterConfig) -> gtk::Widget {
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Cover);
    picture.set_can_shrink(true);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    if let Some(configured) = config.wallpaper.as_ref()
        && !configured.is_file()
    {
        tracing::warn!(
            path = %configured.display(),
            "login wallpaper is not readable; falling back to the bundled picture"
        );
    }
    let path = config
        .wallpaper
        .clone()
        .filter(|p| p.is_file())
        .or_else(metis_config::default_wallpaper_path);
    match path {
        Some(path) => picture.set_filename(Some(&path)),
        None => tracing::warn!("no wallpaper found; using background colour"),
    }
    picture.upcast()
}

fn solid_background(color: &str) -> gtk::Widget {
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    let [r, g, b] = metis_config::parse_hex_rgb(color);
    area.set_draw_func(move |_, cr, _w, _h| {
        cr.set_source_rgb(
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
        );
        let _ = cr.paint();
    });
    area.upcast()
}

fn gradient_background(
    start: &str,
    end: &str,
    direction: metis_config::GradientDirection,
) -> gtk::Widget {
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    let start = metis_config::parse_hex_rgb(start);
    let end = metis_config::parse_hex_rgb(end);
    area.set_draw_func(move |_, cr, w, h| {
        let (x0, y0, x1, y1) = gradient_line(direction, f64::from(w), f64::from(h));
        let gradient = gtk::cairo::LinearGradient::new(x0, y0, x1, y1);
        gradient.add_color_stop_rgb(
            0.0,
            f64::from(start[0]) / 255.0,
            f64::from(start[1]) / 255.0,
            f64::from(start[2]) / 255.0,
        );
        gradient.add_color_stop_rgb(
            1.0,
            f64::from(end[0]) / 255.0,
            f64::from(end[1]) / 255.0,
            f64::from(end[2]) / 255.0,
        );
        let _ = cr.set_source(&gradient);
        let _ = cr.paint();
    });
    area.upcast()
}

fn gradient_line(
    direction: metis_config::GradientDirection,
    w: f64,
    h: f64,
) -> (f64, f64, f64, f64) {
    use metis_config::GradientDirection as D;
    match direction {
        D::Vertical => (0.0, 0.0, 0.0, h),
        D::VerticalReverse => (0.0, h, 0.0, 0.0),
        D::Horizontal => (0.0, 0.0, w, 0.0),
        D::HorizontalReverse => (w, 0.0, 0.0, 0.0),
        D::Diagonal => (0.0, 0.0, w, h),
        D::DiagonalReverse => (w, 0.0, 0.0, h),
    }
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
    column.set_margin_top(36);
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

fn animations_enabled() -> bool {
    gtk::Settings::default().is_none_or(|s| s.is_gtk_enable_animations())
}

const PAGE_WEB: &str = "web";
const PAGE_CODE: &str = "code";
const CODE_PANEL_WIDTH: i32 = 340;
const WEB_PANEL_WIDTH: i32 = 440;
/// Sign-in page height bounds; the rest of the panel plus a clear band for
/// the power buttons need about 320 px.
const WEB_PAGE_MIN_HEIGHT: i32 = 340;
const WEB_PAGE_MAX_HEIGHT: i32 = 560;
const WEB_PANEL_CHROME: i32 = 320;

/// Tallest sign-in page that fits on `screen_height` with the panel around it.
fn web_page_height(screen_height: i32) -> i32 {
    (screen_height - WEB_PANEL_CHROME).clamp(WEB_PAGE_MIN_HEIGHT, WEB_PAGE_MAX_HEIGHT)
}

fn screen_height(widget: &impl IsA<gtk::Widget>) -> Option<i32> {
    let surface = widget.as_ref().native()?.surface()?;
    let monitor = widget.as_ref().display().monitor_at_surface(&surface)?;
    Some(monitor.geometry().height())
}

fn build_device_panel() -> DevicePanel {
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
    panel.add_css_class("metis-greeter-card");
    panel.add_css_class("metis-greeter-device");
    panel.set_size_request(CODE_PANEL_WIDTH, -1);
    panel.set_margin_start(20);
    panel.set_valign(gtk::Align::Center);

    let title = gtk::Label::new(None);
    title.add_css_class("metis-greeter-device-title");
    title.set_wrap(true);
    title.set_xalign(0.0);
    let hint = gtk::Label::new(Some(&tr(
        "Scan the code with your phone, or open the address below and enter the code.",
    )));
    hint.add_css_class("metis-greeter-muted");
    hint.set_wrap(true);
    hint.set_max_width_chars(36);
    hint.set_xalign(0.0);

    let modules: Rc<RefCell<Option<QrModules>>> = Rc::new(RefCell::new(None));
    let qr = gtk::DrawingArea::new();
    qr.set_content_width(196);
    qr.set_content_height(196);
    qr.set_halign(gtk::Align::Center);
    qr.add_css_class("metis-greeter-qr");
    {
        let modules = modules.clone();
        qr.set_draw_func(move |_, cr, w, h| draw_qr(cr, w, h, modules.borrow().as_ref()));
    }

    let url = gtk::Label::new(None);
    url.add_css_class("metis-greeter-device-url");
    url.set_selectable(true);
    url.set_wrap(true);
    url.set_wrap_mode(gtk::pango::WrapMode::Char);
    url.set_max_width_chars(36);

    let code = gtk::Label::new(None);
    code.add_css_class("metis-greeter-device-code");
    code.set_selectable(true);
    let copy = gtk::Button::from_icon_name("edit-copy-symbolic");
    copy.add_css_class("flat");
    copy.set_tooltip_text(Some(&tr("Copy code")));
    copy.update_property(&[gtk::accessible::Property::Label(&tr("Copy code"))]);
    let code_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    code_row.set_halign(gtk::Align::Center);
    code_row.append(&code);
    code_row.append(&copy);

    let progress = gtk::ProgressBar::new();
    progress.add_css_class("metis-greeter-device-progress");
    let waiting = gtk::Spinner::new();
    waiting.start();
    let expires = gtk::Label::new(None);
    expires.add_css_class("metis-greeter-muted");
    expires.set_xalign(0.0);
    expires.set_hexpand(true);
    let status_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    status_row.append(&waiting);
    status_row.append(&expires);

    let use_password = gtk::Button::with_label(&tr("Use password instead"));
    use_password.add_css_class("flat");
    let cancel = gtk::Button::with_label(&tr("Cancel"));
    cancel.add_css_class("metis-greeter-secondary");
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.append(&use_password);
    actions.append(&cancel);

    let note = gtk::Label::new(None);
    note.add_css_class("metis-greeter-device-note");
    note.set_wrap(true);
    note.set_max_width_chars(36);
    note.set_xalign(0.0);
    note.set_visible(false);

    let code_page = gtk::Box::new(gtk::Orientation::Vertical, 12);
    code_page.append(&note);
    code_page.append(&hint);
    code_page.append(&qr);
    code_page.append(&url);
    code_page.append(&code_row);

    let web_slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
    web_slot.add_css_class("metis-greeter-web");
    web_slot.set_overflow(gtk::Overflow::Hidden);
    web_slot.set_size_request(-1, WEB_PAGE_MAX_HEIGHT);
    let web_loading = gtk::Spinner::new();
    web_loading.set_size_request(32, 32);
    web_loading.set_halign(gtk::Align::Center);
    web_loading.set_valign(gtk::Align::Center);
    web_loading.set_visible(false);
    // The spinner sits in the middle of the Okta page, where Sign in lives.
    // Keep it from eating pointer clicks; Enter still submits the form.
    web_loading.set_can_target(false);
    let web_page = gtk::Overlay::new();
    web_page.set_child(Some(&web_slot));
    web_page.add_overlay(&web_loading);

    let stack = gtk::Stack::new();
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.set_interpolate_size(true);
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.set_transition_duration(if animations_enabled() { 180 } else { 0 });
    stack.add_named(&web_page, Some(PAGE_WEB));
    stack.add_named(&code_page, Some(PAGE_CODE));
    stack.set_visible_child_name(PAGE_CODE);

    let switch_page = gtk::Button::with_label(&tr("Use another device"));
    switch_page.add_css_class("flat");
    switch_page.set_visible(false);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    actions.set_halign(gtk::Align::Fill);
    actions.prepend(&spacer);
    actions.prepend(&switch_page);

    panel.append(&title);
    panel.append(&stack);
    panel.append(&progress);
    panel.append(&status_row);
    panel.append(&actions);

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideRight)
        .transition_duration(if animations_enabled() { 250 } else { 0 })
        .reveal_child(false)
        .child(&panel)
        .build();

    DevicePanel {
        revealer,
        panel,
        title,
        stack,
        web_slot,
        web_loading,
        web: Rc::new(RefCell::new(None)),
        switch_page,
        note,
        qr,
        modules,
        url,
        code,
        copy,
        use_password,
        cancel,
        countdown: Rc::new(Countdown {
            progress,
            expires,
            deadline: Cell::new(None),
            lifetime: Cell::new(0),
        }),
        timer: RefCell::new(None),
    }
}

/// Dark modules on white with a four-module quiet zone, whatever the theme:
/// phone scanners need the contrast.
fn draw_qr(cr: &gtk::cairo::Context, w: i32, h: i32, modules: Option<&QrModules>) {
    let Some(modules) = modules.filter(|m| m.width > 0) else {
        return;
    };
    let side = f64::from(w.min(h));
    let cells = modules.width + 8;
    let cell = (side / cells as f64).floor().max(1.0);
    let drawn = cell * cells as f64;
    let x0 = ((f64::from(w) - drawn) / 2.0).floor();
    let y0 = ((f64::from(h) - drawn) / 2.0).floor();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.rectangle(x0, y0, drawn, drawn);
    let _ = cr.fill();
    cr.set_source_rgb(0.0, 0.0, 0.0);
    for (i, dark) in modules.dark.iter().enumerate() {
        if *dark {
            let (row, col) = (i / modules.width, i % modules.width);
            cr.rectangle(
                x0 + (col + 4) as f64 * cell,
                y0 + (row + 4) as f64 * cell,
                cell,
                cell,
            );
        }
    }
    let _ = cr.fill();
}

fn build_card(
    users: Vec<LocalUser>,
    sign_in_mode: SignIn,
    commands: WorkerHandle,
    main_loop: glib::MainLoop,
    demo: bool,
    sessions: SessionMenu,
) -> Greeter {
    let mut labels: Vec<String> = users.iter().map(|u| u.display_name.clone()).collect();
    labels.push(tr("Other user…"));
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let user_dropdown = gtk::DropDown::from_strings(&label_refs);
    let session_labels: Vec<String> = sessions
        .sessions
        .iter()
        .map(crate::sessions::Session::label)
        .collect();
    let session_refs: Vec<&str> = session_labels.iter().map(String::as_str).collect();
    let session_dropdown = gtk::DropDown::from_strings(&session_refs);
    session_dropdown.set_selected(sessions.selected as u32);
    session_dropdown.update_property(&[gtk::accessible::Property::Label(&tr("Session"))]);
    let session_caption = gtk::Label::new(Some(&tr("Session")));
    session_caption.add_css_class("metis-greeter-muted");
    session_caption.set_xalign(0.0);
    let session_row = gtk::Box::new(gtk::Orientation::Vertical, 6);
    session_row.append(&session_caption);
    session_row.append(&session_dropdown);
    session_row.set_visible(sessions.show_picker());

    let avatar = gtk::Picture::new();
    avatar.set_content_fit(gtk::ContentFit::Cover);
    avatar.set_can_shrink(true);
    avatar.set_size_request(AVATAR_SIZE, AVATAR_SIZE);
    avatar.set_hexpand(true);
    avatar.set_vexpand(true);

    let other_entry = gtk::Entry::builder()
        .placeholder_text(tr("Username"))
        .input_purpose(gtk::InputPurpose::FreeForm)
        .build();

    let local_toggle = method_button(
        &MethodIcon::Named(ICON_PASSWORD.into()),
        &tr("Password"),
        &tr("Sign in with your password"),
    );
    let idp_toggle = method_button(
        &MethodIcon::parse(sign_in_mode.idp_icon.as_deref()),
        &sign_in_mode.idp_label,
        &tr("Sign in with %1").replace("%1", &sign_in_mode.idp_label),
    );
    idp_toggle.set_group(Some(&local_toggle));
    if sign_in_mode.default_method == LOCAL_METHOD {
        local_toggle.set_active(true);
    } else {
        idp_toggle.set_active(true);
    }
    let method_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    method_row.set_halign(gtk::Align::Center);
    method_row.set_homogeneous(true);
    method_row.add_css_class("metis-greeter-methods");
    method_row.append(&local_toggle);
    method_row.append(&idp_toggle);
    method_row.set_visible(matches!(sign_in_mode.mode, AuthMode::LocalIdp(_)));
    method_row.update_property(&[gtk::accessible::Property::Label(&tr("Sign-in method"))]);
    let idp_preferred = Cell::new(sign_in_mode.default_method != LOCAL_METHOD);
    let updating_methods = Cell::new(false);

    let prompt_label = gtk::Label::new(None);
    prompt_label.add_css_class("metis-greeter-prompt");
    prompt_label.set_xalign(0.0);
    prompt_label.set_wrap(true);
    prompt_label.set_max_width_chars(42);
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
    spinner.set_can_target(false);
    let sign_in_label = gtk::Label::new(None);
    sign_in_label.set_can_target(false);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.set_halign(gtk::Align::Center);
    content.set_can_target(false);
    content.append(&spinner);
    content.append(&sign_in_label);
    let sign_in = gtk::Button::builder().child(&content).build();
    sign_in.add_css_class("suggested-action");
    sign_in.set_can_target(true);
    sign_in.set_focus_on_click(true);

    let greeter = Greeter {
        avatar,
        user_dropdown,
        session_row,
        session_dropdown,
        sessions: RefCell::new(sessions),
        idp_preferred,
        updating_methods,
        other_entry,
        method_row,
        local_toggle,
        idp_toggle,
        prompt_label,
        password,
        visible_answer,
        message,
        sign_in,
        sign_in_label,
        spinner,
        device: build_device_panel(),
        users,
        sign_in_mode,
        phase: Cell::new(Phase::Idle),
        pending_password: RefCell::new(None),
        last_error: RefCell::new(None),
        pending_cancels: Cell::new(0),
        browser_signin: Cell::new(false),
        browser_redirect: RefCell::new(String::new()),
        this: RefCell::new(std::rc::Weak::new()),
        commands,
        main_loop,
        demo,
        fade_veil: fade_veil(),
    };
    greeter.reset_to_idle();
    greeter
}

fn card_box(g: &Rc<Greeter>, config: &GreeterConfig) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
    card.add_css_class("metis-greeter-card");
    card.set_valign(gtk::Align::Center);
    card.set_size_request(400, -1);

    card.append(&avatar_frame(&g.avatar));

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
    g.refresh_avatar();
    {
        let g = g.clone();
        g.user_dropdown.clone().connect_selected_notify(move |dd| {
            let other = dd.selected() == other_index;
            g.other_entry.set_visible(other);
            g.refresh_avatar();
            g.clear_message();
            if other {
                g.other_entry.grab_focus();
            } else {
                g.focus_input();
            }
        });
    }
    {
        let g = g.clone();
        g.other_entry.clone().connect_changed(move |_| {
            if gtk::prelude::WidgetExt::is_visible(&g.other_entry) {
                g.refresh_avatar();
            }
        });
    }

    card.append(&g.user_dropdown);
    card.append(&g.other_entry);
    card.append(&g.session_row);
    {
        let g = g.clone();
        g.session_dropdown
            .clone()
            .connect_selected_notify(move |dropdown| {
                let index = dropdown.selected() as usize;
                let mut menu = g.sessions.borrow_mut();
                if index < menu.sessions.len() {
                    menu.selected = index;
                    if let Some(session) = menu.sessions.get(index) {
                        sessions::remember(session);
                    }
                }
                drop(menu);
                if g.phase.get() == Phase::Idle {
                    g.clear_message();
                    g.reset_to_idle();
                    g.focus_input();
                }
            });
    }
    card.append(&g.method_row);
    card.append(&g.prompt_label);
    card.append(&g.password);
    card.append(&g.visible_answer);
    card.append(&g.message);
    card.append(&g.sign_in);

    if g.demo {
        let hint = gtk::Label::new(Some(&tr(
            "Demo mode — password: demo, or try Okta (approves itself)",
        )));
        hint.add_css_class("metis-greeter-muted");
        hint.set_wrap(true);
        card.append(&hint);
    }
    card
}

fn avatar_frame(pic: &gtk::Picture) -> gtk::Overlay {
    // Overlay size comes from the spacer. A plain Box would grow to the
    // photo's intrinsic size (often 460 px) and push the hostname off the card.
    let frame = gtk::Overlay::new();
    frame.add_css_class("metis-greeter-avatar");
    frame.set_size_request(AVATAR_SIZE, AVATAR_SIZE);
    frame.set_halign(gtk::Align::Center);
    frame.set_overflow(gtk::Overflow::Hidden);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_size_request(AVATAR_SIZE, AVATAR_SIZE);
    frame.set_child(Some(&spacer));
    frame.add_overlay(pic);
    frame
}

fn set_greeter_avatar(pic: &gtk::Picture, path: Option<&Path>) {
    if let Some(path) = path
        && let Some(texture) = scaled_avatar(path)
    {
        pic.set_paintable(Some(&texture));
        return;
    }
    pic.set_paintable(None::<&gtk::gdk::Paintable>);
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let theme = gtk::IconTheme::for_display(&display);
    let icon = theme.lookup_icon(
        "avatar-default-symbolic",
        &[],
        AVATAR_SIZE,
        1,
        gtk::TextDirection::None,
        gtk::IconLookupFlags::FORCE_SYMBOLIC,
    );
    pic.set_paintable(Some(&icon));
}

fn scaled_avatar(path: &Path) -> Option<gtk::gdk::MemoryTexture> {
    let pixbuf = gtk::gdk_pixbuf::Pixbuf::from_file(path).ok()?;
    let width = pixbuf.width();
    let height = pixbuf.height();
    if width <= 0 || height <= 0 {
        return None;
    }
    let scale = (f64::from(AVATAR_DECODE) / f64::from(width))
        .max(f64::from(AVATAR_DECODE) / f64::from(height));
    let scaled_w = ((f64::from(width) * scale).round() as i32).max(1);
    let scaled_h = ((f64::from(height) * scale).round() as i32).max(1);
    let scaled = pixbuf.scale_simple(scaled_w, scaled_h, gtk::gdk_pixbuf::InterpType::Bilinear)?;
    let format = if scaled.has_alpha() {
        gtk::gdk::MemoryFormat::R8g8b8a8
    } else {
        gtk::gdk::MemoryFormat::R8g8b8
    };
    let stride = usize::try_from(scaled.rowstride()).ok()?;
    Some(gtk::gdk::MemoryTexture::new(
        scaled.width(),
        scaled.height(),
        format,
        &scaled.read_pixel_bytes(),
        stride,
    ))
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
            if g.uses_password() {
                g.password.grab_focus();
            } else {
                g.submit();
            }
        });
    }
    {
        let g = g.clone();
        g.local_toggle.clone().connect_toggled(move |_| {
            if g.updating_methods.get() {
                return;
            }
            if g.phase.get() == Phase::Idle {
                if g.enterprise_allowed() {
                    g.idp_preferred.set(g.idp_toggle.is_active());
                }
                g.clear_message();
                g.reset_to_idle();
                g.focus_input();
            }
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

fn wire_device_panel(g: &Rc<Greeter>) {
    {
        let g = g.clone();
        g.device.cancel.clone().connect_clicked(move |_| {
            g.cancel_attempt();
            g.show_message(&tr("Sign-in cancelled."), false);
            g.focus_input();
        });
    }
    {
        let g = g.clone();
        g.device.use_password.clone().connect_clicked(move |_| {
            g.cancel_attempt();
            g.local_toggle.set_active(true);
            g.reset_to_idle();
            g.focus_input();
        });
    }
    {
        let g = g.clone();
        g.device.switch_page.clone().connect_clicked(move |_| {
            if g.browser_signin.get() {
                g.browser_signin.set(false);
                g.phase.set(Phase::Busy);
                g.spinner.set_visible(true);
                g.spinner.start();
                g.hide_device_panel();
                g.show_message(&tr("Use another device…"), false);
                g.send(UiCommand::Answer(Some(Zeroizing::new(
                    AuthAnswer::UseDevice.encode(),
                ))));
                return;
            }
            let d = &g.device;
            if d.stack.visible_child_name().as_deref() == Some(PAGE_WEB) {
                d.show_page(PAGE_CODE);
                d.copy.grab_focus();
            } else {
                d.show_page(PAGE_WEB);
                if let Some(view) = d.web.borrow().as_ref() {
                    view.focus();
                }
            }
        });
    }
    {
        let code = g.device.code.clone();
        let g = g.clone();
        g.device.copy.clone().connect_clicked(move |button| {
            button.clipboard().set_text(&code.text());
            g.device.countdown.expires.set_text(&tr("Code copied."));
        });
    }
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

/// `m:ss` for the device-code countdown.
fn countdown(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn parse_browser_redirect(uri: &str, redirect_uri: &str) -> Option<AuthAnswer> {
    let query = uri
        .strip_prefix(redirect_uri)
        .and_then(|rest| rest.strip_prefix('?').or_else(|| rest.strip_prefix("/?")))?;
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(value);
        match key {
            "code" => code = Some(value),
            "state" => state = Some(value),
            "error" => error = Some(value),
            _ => {}
        }
    }
    if error.is_some() {
        return None;
    }
    match (code, state) {
        (Some(code), Some(state)) if !code.is_empty() && !state.is_empty() => {
            Some(AuthAnswer::Authorization { code, state })
        }
        _ => None,
    }
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (from_hex(bytes[i + 1]), from_hex(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

impl Greeter {
    fn selected_username(&self) -> String {
        let idx = self.user_dropdown.selected() as usize;
        match self.users.get(idx) {
            Some(user) if self.user_dropdown.is_visible() => user.name.clone(),
            _ => self.other_entry.text().trim().to_string(),
        }
    }

    fn refresh_avatar(&self) {
        let username = self.selected_username();
        let home = self
            .users
            .iter()
            .find(|user| user.name == username)
            .map(|user| user.home.as_str());
        let path = users::avatar_path_for(&username, home);
        set_greeter_avatar(&self.avatar, path.as_deref());
    }

    fn selected_is_metis(&self) -> bool {
        self.sessions
            .borrow()
            .selected_session()
            .is_none_or(crate::sessions::Session::is_metis)
    }

    /// Organisation sign-in is a Metis session feature.
    fn enterprise_allowed(&self) -> bool {
        self.selected_is_metis()
    }

    /// IdP-only machines cannot start another desktop from this login screen.
    fn enterprise_blocked(&self) -> bool {
        matches!(self.sign_in_mode.mode, AuthMode::Idp(_)) && !self.enterprise_allowed()
    }

    fn selected_method(&self) -> String {
        if !self.enterprise_allowed() {
            return LOCAL_METHOD.into();
        }
        match &self.sign_in_mode.mode {
            AuthMode::Local => LOCAL_METHOD.into(),
            AuthMode::Idp(name) => name.clone(),
            AuthMode::LocalIdp(name) => {
                if self.local_toggle.is_active() {
                    LOCAL_METHOD.into()
                } else {
                    name.clone()
                }
            }
        }
    }

    fn uses_password(&self) -> bool {
        !self.enterprise_blocked() && self.selected_method() == LOCAL_METHOD
    }

    fn focus_input(&self) {
        match self.phase.get() {
            Phase::AwaitAnswer { secret: false } => {
                self.visible_answer.grab_focus();
            }
            Phase::AwaitAck => {
                self.sign_in.grab_focus();
            }
            _ if WidgetExt::is_visible(&self.other_entry) && self.other_entry.text().is_empty() => {
                self.other_entry.grab_focus();
            }
            _ if self.uses_password() => {
                self.password.grab_focus();
            }
            _ => {
                self.sign_in.grab_focus();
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
                if self.enterprise_blocked() {
                    self.show_message(
                        &tr("Organisation sign-in is available when Metis is selected."),
                        true,
                    );
                    return;
                }
                let method = self.selected_method();
                if method == LOCAL_METHOD {
                    let password = Zeroizing::new(self.password.text().to_string());
                    *self.pending_password.borrow_mut() = Some(password);
                }
                self.password.set_text("");
                self.last_error.borrow_mut().take();
                self.clear_message();
                self.set_busy();
                let (session_cmd, session_env) = self.selected_session();
                self.send(UiCommand::Login {
                    username,
                    method: self.sign_in_mode.method_answer(&method),
                    session_cmd,
                    session_env,
                });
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
            Phase::AwaitAck => {
                self.clear_message();
                self.set_busy();
                self.send(UiCommand::Answer(Some(Zeroizing::new("ok".into()))));
            }
        }
    }

    /// Abandon the attempt in flight; its late events are dropped.
    fn cancel_attempt(&self) {
        self.pending_password.borrow_mut().take();
        self.pending_cancels.set(self.pending_cancels.get() + 1);
        self.send(UiCommand::Cancel);
        self.hide_device_panel();
        self.reset_to_idle();
        self.clear_message();
    }

    fn escape(&self) {
        match self.phase.get() {
            Phase::Idle => {
                self.password.set_text("");
                self.clear_message();
            }
            Phase::Busy | Phase::AwaitAnswer { .. } | Phase::AwaitAck => {
                self.cancel_attempt();
                self.focus_input();
            }
        }
    }

    fn on_event(&self, event: UiEvent) {
        if self.pending_cancels.get() > 0 {
            if event == UiEvent::Cancelled {
                self.pending_cancels.set(self.pending_cancels.get() - 1);
            }
            return;
        }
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
                self.hide_device_panel();
                self.ask(secret, &prompt_text(&text));
            }
            UiEvent::Message { error, text } => {
                let text = text.trim().to_string();
                if error {
                    *self.last_error.borrow_mut() = Some(text.clone());
                }
                self.show_message(&text, error);
            }
            UiEvent::SelectMethod { methods, default } => {
                let selected = self.selected_method();
                let choice = [Some(selected), default]
                    .into_iter()
                    .flatten()
                    .find(|m| methods.contains(m))
                    .or_else(|| methods.first().cloned());
                match choice {
                    Some(choice) => {
                        self.send(UiCommand::Answer(Some(Zeroizing::new(choice))));
                    }
                    None => self.send(UiCommand::Answer(None)),
                }
            }
            UiEvent::BrowserSignIn(req) => self.show_browser_panel(&req),
            UiEvent::DeviceFlow(code) => {
                self.browser_signin.set(false);
                self.show_device_panel(&code);
            }
            UiEvent::Waiting { seconds_left } => {
                if let Some(left) = seconds_left {
                    self.device
                        .countdown
                        .deadline
                        .set(Some(Instant::now() + Duration::from_secs(left)));
                    self.device.tick();
                }
            }
            UiEvent::Banner { title, body } => {
                self.phase.set(Phase::AwaitAck);
                self.set_inputs_sensitive(true);
                self.spinner.stop();
                self.spinner.set_visible(false);
                self.sign_in_label.set_text(&tr("Continue"));
                self.user_dropdown.set_sensitive(false);
                self.other_entry.set_sensitive(false);
                self.session_dropdown.set_sensitive(false);
                self.method_row.set_sensitive(false);
                self.password.set_visible(false);
                self.prompt_label.set_text(&title);
                self.prompt_label.set_visible(!title.is_empty());
                self.show_message(&body, false);
                self.focus_input();
            }
            UiEvent::Cancelled => {}
            UiEvent::Failed { auth, text } => {
                self.pending_password.borrow_mut().take();
                let idp = !self.uses_password();
                self.hide_device_panel();
                self.reset_to_idle();
                let last = self.last_error.borrow_mut().take();
                let message = match (auth, last) {
                    (true, Some(last)) if idp => last,
                    (true, _) if idp => tr("Sign-in with %1 did not complete. Please try again.")
                        .replace("%1", &self.sign_in_mode.idp_label),
                    (true, _) => tr("Incorrect password. Please try again."),
                    (false, _) => tr("Sign-in failed: %1").replace("%1", &text),
                };
                self.show_message(&message, true);
                self.focus_input();
            }
            UiEvent::Starting => {
                self.hide_device_panel();
                self.show_message(&tr("Starting your session…"), false);
            }
            UiEvent::Started => {
                tracing::info!("session accepted by greetd; exiting greeter");
                self.fade_out_and_quit();
            }
            UiEvent::Unavailable(detail) => {
                tracing::error!(%detail, "greetd unavailable");
                self.pending_password.borrow_mut().take();
                self.hide_device_panel();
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

    /// Dissolve the login screen to black before greetd starts the session.
    /// Window opacity is unreliable on cage, so a black veil covers the UI.
    fn fade_out_and_quit(&self) {
        self.fade_veil.set_can_target(true);
        if let Some(window) = self
            .sign_in
            .root()
            .and_then(|root| root.downcast::<gtk::Window>().ok())
        {
            window.set_sensitive(false);
        }
        let start = Instant::now();
        let main_loop = self.main_loop.clone();
        let veil = self.fade_veil.clone();
        const FADE: Duration = Duration::from_millis(360);
        glib::timeout_add_local(Duration::from_millis(16), move || {
            let t = (start.elapsed().as_secs_f64() / FADE.as_secs_f64()).min(1.0);
            // Ease-in so the first frames stay readable, then settle on black.
            let eased = t * t;
            veil.set_opacity(eased);
            if t >= 1.0 {
                main_loop.quit();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn show_device_panel(&self, code: &DeviceCode) {
        let d = &self.device;
        let label = code
            .idp_label
            .clone()
            .unwrap_or_else(|| self.sign_in_mode.idp_label.clone());
        d.title
            .set_text(&tr("Sign in with %1").replace("%1", &label));
        *d.modules.borrow_mut() = QrModules::encode(code.open_url());
        d.qr.set_visible(d.modules.borrow().is_some());
        d.qr.queue_draw();
        d.url.set_text(&code.url);
        d.code.set_text(&code.code);
        d.use_password
            .set_visible(self.sign_in_mode.mode.allows_local());
        d.countdown.lifetime.set(code.expires_in.max(1));
        d.countdown
            .deadline
            .set(Some(Instant::now() + Duration::from_secs(code.expires_in)));
        d.tick();
        if d.timer.borrow().is_none() {
            let countdown = d.countdown();
            let source = glib::timeout_add_seconds_local(1, move || {
                countdown.tick();
                glib::ControlFlow::Continue
            });
            *d.timer.borrow_mut() = Some(source);
        }
        d.note.set_visible(false);
        let embedded = self.open_web_page(code, &label);
        d.revealer.set_reveal_child(true);
        if embedded {
            self.show_message(
                &tr("Sign in with %1 in the panel on the right.").replace("%1", &label),
                false,
            );
        } else {
            self.show_message(
                &tr("Approve the sign-in on your phone or another device."),
                false,
            );
            d.cancel.grab_focus();
        }
    }

    fn show_browser_panel(&self, req: &BrowserSignIn) {
        self.browser_signin.set(true);
        *self.browser_redirect.borrow_mut() = req.redirect_uri.clone();
        self.phase.set(Phase::Busy);
        self.set_inputs_sensitive(false);
        let d = &self.device;
        let label = req
            .idp_label
            .clone()
            .unwrap_or_else(|| self.sign_in_mode.idp_label.clone());
        d.title
            .set_text(&tr("Sign in with %1").replace("%1", &label));
        d.url.set_text(&req.url);
        d.code.set_text("");
        d.qr.set_visible(false);
        d.use_password
            .set_visible(self.sign_in_mode.mode.allows_local());
        d.countdown.lifetime.set(req.expires_in.max(1));
        d.countdown.deadline.set(Some(
            Instant::now() + Duration::from_secs(req.expires_in.max(1)),
        ));
        d.tick();
        d.note.set_visible(false);
        d.switch_page.set_label(&tr("Use another device"));
        let embedded = self.open_browser_page(req, &label);
        d.revealer.set_reveal_child(true);
        if embedded {
            self.show_message(
                &tr("Sign in with %1. Confirm MFA if asked.").replace("%1", &label),
                false,
            );
        } else {
            self.browser_signin.set(false);
            self.phase.set(Phase::Busy);
            self.show_message(
                &tr("This login screen cannot open the %1 page. Use another device.")
                    .replace("%1", &label),
                true,
            );
            self.send(UiCommand::Answer(Some(Zeroizing::new(
                AuthAnswer::UseDevice.encode(),
            ))));
        }
    }

    fn finish_browser_redirect(&self, uri: &str, redirect_uri: &str) {
        if !self.browser_signin.get() {
            return;
        }
        let Some(answer) = parse_browser_redirect(uri, redirect_uri) else {
            self.browser_signin.set(false);
            self.phase.set(Phase::Busy);
            self.hide_device_panel();
            self.cancel_attempt();
            self.show_message(&tr("Sign-in was not completed. Try again."), true);
            return;
        };
        self.browser_signin.set(false);
        self.phase.set(Phase::Busy);
        self.hide_device_panel();
        self.show_message(&tr("Signing in…"), false);
        self.send(UiCommand::Answer(Some(Zeroizing::new(answer.encode()))));
    }

    /// Embed the IdP's approval page; `false` leaves the QR code showing.
    fn open_web_page(&self, code: &DeviceCode, label: &str) -> bool {
        let d = &self.device;
        d.close_web();
        if !self.sign_in_mode.web_view {
            d.switch_page.set_visible(false);
            d.show_page(PAGE_CODE);
            return false;
        }
        let policy = NavigationPolicy::new(
            [code.url.as_str(), code.open_url()],
            &self.sign_in_mode.web_hosts,
        );
        if !self.demo && !policy.allows(code.open_url()) {
            tracing::warn!("approval URL is not https; showing the QR code only");
            d.switch_page.set_visible(false);
            d.show_page(PAGE_CODE);
            return false;
        }
        let web = d.web.clone();
        let on_event: Rc<dyn Fn(WebEvent)> = {
            let stack = d.stack.clone();
            let spinner = d.web_loading.clone();
            let note = d.note.clone();
            let switch_page = d.switch_page.clone();
            let label = label.to_string();
            let web = web.clone();
            Rc::new(move |event| match event {
                WebEvent::Ready => {
                    spinner.stop();
                    spinner.set_visible(false);
                    spinner.set_can_target(false);
                    if let Some(view) = web.borrow().as_ref() {
                        view.focus();
                    }
                }
                WebEvent::Blocked(host) => {
                    note.set_text(
                        &tr("The sign-in page tried to open %1, which is not part of %2's sign-in. Use another device, or ask your administrator to allow it.")
                            .replace("%1", &host)
                            .replace("%2", &label),
                    );
                    note.set_visible(true);
                }
                WebEvent::Failed(why) => {
                    spinner.stop();
                    spinner.set_visible(false);
                    note.set_text(
                        &tr("The %1 page could not be shown (%2). Scan the code with your phone instead.")
                            .replace("%1", &label)
                            .replace("%2", &why),
                    );
                    note.set_visible(true);
                    switch_page.set_visible(false);
                    stack.set_visible_child_name(PAGE_CODE);
                }
                WebEvent::Redirected(_) => {}
            })
        };
        let view = ApprovalView::new(policy, on_event, None);
        let height = screen_height(&d.panel).map_or(WEB_PAGE_MAX_HEIGHT, web_page_height);
        d.web_slot.set_size_request(-1, height);
        d.web_slot.append(&view.widget());
        *d.web.borrow_mut() = Some(view);
        if let Some(view) = d.web.borrow().as_ref() {
            if self.demo {
                view.load_demo();
            } else {
                view.load(code.open_url());
            }
            view.focus();
        }
        d.web_loading.set_visible(true);
        d.web_loading.start();
        d.switch_page.set_visible(true);
        d.show_page(PAGE_WEB);
        d.web_loading.set_can_target(false);
        true
    }

    fn open_browser_page(&self, req: &BrowserSignIn, label: &str) -> bool {
        let d = &self.device;
        d.close_web();
        if !self.sign_in_mode.web_view {
            d.switch_page.set_visible(false);
            return false;
        }
        let policy = NavigationPolicy::new([req.url.as_str()], &self.sign_in_mode.web_hosts)
            .with_redirect(&req.redirect_uri);
        if !policy.allows(&req.url) {
            tracing::warn!("authorize URL is not https; falling back to another device");
            d.switch_page.set_visible(false);
            return false;
        }
        let web = d.web.clone();
        let on_event: Rc<dyn Fn(WebEvent)> = {
            let spinner = d.web_loading.clone();
            let note = d.note.clone();
            let label = label.to_string();
            let weak = self.this.borrow().clone();
            let redirect_uri = req.redirect_uri.clone();
            let web = web.clone();
            Rc::new(move |event| match event {
                WebEvent::Ready => {
                    spinner.stop();
                    spinner.set_visible(false);
                    spinner.set_can_target(false);
                    if let Some(view) = web.borrow().as_ref() {
                        view.focus();
                    }
                }
                WebEvent::Blocked(host) => {
                    note.set_text(
                        &tr("The sign-in page tried to open %1, which is not part of %2's sign-in. Use another device, or ask your administrator to allow it.")
                            .replace("%1", &host)
                            .replace("%2", &label),
                    );
                    note.set_visible(true);
                }
                WebEvent::Failed(why) => {
                    spinner.stop();
                    spinner.set_visible(false);
                    note.set_text(
                        &tr("The %1 page could not be shown (%2). Use another device.")
                            .replace("%1", &label)
                            .replace("%2", &why),
                    );
                    note.set_visible(true);
                    if let Some(g) = weak.upgrade()
                        && g.browser_signin.get()
                    {
                        g.browser_signin.set(false);
                        g.phase.set(Phase::Busy);
                        g.hide_device_panel();
                        g.send(UiCommand::Answer(Some(Zeroizing::new(
                            AuthAnswer::UseDevice.encode(),
                        ))));
                    }
                }
                WebEvent::Redirected(uri) => {
                    if let Some(g) = weak.upgrade() {
                        g.finish_browser_redirect(&uri, &redirect_uri);
                    }
                }
            })
        };
        let hint = req
            .login_hint
            .clone()
            .or_else(|| crate::webview::login_hint_from_url(&req.url));
        let view = ApprovalView::new(policy, on_event, hint.as_deref());
        let height = screen_height(&d.panel).map_or(WEB_PAGE_MAX_HEIGHT, web_page_height);
        d.web_slot.set_size_request(-1, height);
        d.web_slot.append(&view.widget());
        *d.web.borrow_mut() = Some(view);
        if let Some(view) = d.web.borrow().as_ref() {
            view.load(&req.url);
            view.focus();
        }
        d.web_loading.set_visible(true);
        d.web_loading.start();
        d.switch_page.set_visible(true);
        d.show_page(PAGE_WEB);
        d.web_loading.set_can_target(false);
        true
    }

    fn hide_device_panel(&self) {
        self.browser_signin.set(false);
        self.browser_redirect.borrow_mut().clear();
        let d = &self.device;
        d.close_web();
        d.note.set_visible(false);
        d.revealer.set_reveal_child(false);
        d.countdown.deadline.set(None);
        if let Some(timer) = d.timer.borrow_mut().take() {
            timer.remove();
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
        self.session_dropdown.set_sensitive(false);
        self.method_row.set_sensitive(false);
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
        self.session_dropdown.set_sensitive(sensitive);
        self.method_row.set_sensitive(sensitive);
        if sensitive && self.enterprise_blocked() {
            self.sign_in.set_sensitive(false);
        }
    }

    fn selected_session(&self) -> (Vec<String>, Vec<String>) {
        let menu = self.sessions.borrow();
        if let Some(session) = menu.selected_session() {
            sessions::remember(session);
            (session.cmd.clone(), session.env())
        } else {
            (
                vec!["metis-session".into()],
                vec![
                    "XDG_SESSION_TYPE=wayland".into(),
                    "XDG_SESSION_DESKTOP=metis".into(),
                ],
            )
        }
    }

    fn reset_to_idle(&self) {
        self.phase.set(Phase::Idle);
        self.sync_enterprise_for_session();
        self.set_inputs_sensitive(true);
        self.spinner.stop();
        self.spinner.set_visible(false);
        let password = self.uses_password();
        self.sign_in_label
            .set_text(&if self.enterprise_blocked() || password {
                tr("Sign in")
            } else {
                tr("Sign in with %1").replace("%1", &self.sign_in_mode.idp_label)
            });
        self.prompt_label.set_visible(false);
        self.password.set_visible(password);
        self.password.set_text("");
        self.visible_answer.set_visible(false);
        self.visible_answer.set_text("");
        if self.enterprise_blocked() {
            self.show_message(
                &tr("Organisation sign-in is available when Metis is selected."),
                false,
            );
        }
    }

    fn sync_enterprise_for_session(&self) {
        self.updating_methods.set(true);
        let metis = self.enterprise_allowed();
        match &self.sign_in_mode.mode {
            AuthMode::Local => self.method_row.set_visible(false),
            AuthMode::LocalIdp(_) => {
                if metis {
                    self.method_row.set_visible(true);
                    if self.idp_preferred.get() {
                        self.idp_toggle.set_active(true);
                    } else {
                        self.local_toggle.set_active(true);
                    }
                } else {
                    if self.method_row.is_visible() {
                        self.idp_preferred.set(self.idp_toggle.is_active());
                    }
                    self.local_toggle.set_active(true);
                    self.method_row.set_visible(false);
                }
            }
            AuthMode::Idp(_) => self.method_row.set_visible(false),
        }
        self.updating_methods.set(false);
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
    fn web_page_fits_the_screen() {
        assert_eq!(web_page_height(1080), WEB_PAGE_MAX_HEIGHT);
        assert_eq!(web_page_height(768), 768 - WEB_PANEL_CHROME);
        assert_eq!(web_page_height(480), WEB_PAGE_MIN_HEIGHT);
    }

    #[test]
    fn authorize_redirect_yields_code_and_state() {
        let answer = parse_browser_redirect(
            "com.metis.greeter:/callback?code=ab%2Fcd&state=xyz",
            "com.metis.greeter:/callback",
        )
        .expect("code");
        assert_eq!(
            answer,
            AuthAnswer::Authorization {
                code: "ab/cd".into(),
                state: "xyz".into(),
            }
        );
        assert!(
            parse_browser_redirect(
                "com.metis.greeter:/callback?error=access_denied&state=xyz",
                "com.metis.greeter:/callback",
            )
            .is_none()
        );
    }

    #[test]
    fn method_icons_come_from_config() {
        assert_eq!(
            MethodIcon::parse(None),
            MethodIcon::Named(ICON_ORGANISATION.into())
        );
        assert_eq!(
            MethodIcon::parse(Some("security-high-symbolic")),
            MethodIcon::Named("security-high-symbolic".into())
        );
        assert_eq!(
            MethodIcon::parse(Some("/opt/acme/okta.svg")),
            MethodIcon::File("/opt/acme/okta.svg".into())
        );
    }

    #[test]
    fn prompt_text_strips_pam_colon() {
        assert_eq!(prompt_text("Password: "), "Password");
        assert_eq!(prompt_text("  Verification code:"), "Verification code");
        assert_eq!(prompt_text("Touch your key"), "Touch your key");
    }

    #[test]
    fn countdown_formats_minutes() {
        assert_eq!(countdown(0), "0:00");
        assert_eq!(countdown(65), "1:05");
        assert_eq!(countdown(600), "10:00");
    }

    #[test]
    fn method_answer_per_mode() {
        let sign_in = |mode| SignIn {
            mode,
            idp_label: "Okta".into(),
            idp_icon: None,
            web_hosts: Vec::new(),
            web_view: false,
            default_method: LOCAL_METHOD.into(),
        };
        assert_eq!(sign_in(AuthMode::Local).method_answer("local"), None);
        assert_eq!(
            sign_in(AuthMode::LocalIdp("okta".into())).method_answer("local"),
            Some("local".into())
        );
        assert_eq!(
            sign_in(AuthMode::Idp("okta".into())).method_answer("local"),
            Some("okta".into())
        );
    }

    #[test]
    fn qr_modules_cover_the_url() {
        let qr = QrModules::encode("https://example.okta.com/activate?user_code=WDJBMJHT")
            .expect("encodes");
        assert_eq!(qr.dark.len(), qr.width * qr.width);
        assert!(qr.dark.iter().any(|d| *d));
    }
}
