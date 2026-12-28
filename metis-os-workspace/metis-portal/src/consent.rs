//! Interactive capture consent for xdg Screenshot / ScreenCast.
//!
//! Sandboxed clients expect a user prompt before the portal returns a PipeWire
//! node or `file://` screenshot. CI / automation can set
//! `METIS_PORTAL_AUTO_APPROVE=1` to skip the dialog.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

/// Kind of portal capture being requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureKind {
    Screenshot,
    Screencast,
}

fn session_allowlist() -> &'static Mutex<HashSet<String>> {
    static LIST: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LIST.get_or_init(|| Mutex::new(HashSet::new()))
}

fn allowlist_key(kind: CaptureKind, app_label: &str) -> String {
    format!("{kind:?}:{app_label}")
}

pub(crate) fn auto_approve_env() -> bool {
    matches!(
        std::env::var("METIS_PORTAL_AUTO_APPROVE").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("YES")
    )
}

/// Human-readable app label for the consent dialog.
pub fn display_app_label(app_id: Option<&ashpd::MaybeAppID>) -> String {
    match app_id {
        Some(id) => {
            let s = id.to_string();
            if s.is_empty() {
                "An application".into()
            } else {
                s
            }
        }
        None => "An application".into(),
    }
}

/// Raw app id as reported by xdg-desktop-portal (empty for unsandboxed callers).
fn raw_app_id(app_id: Option<&ashpd::MaybeAppID>) -> String {
    app_id.map(ToString::to_string).unwrap_or_default()
}

/// App ids a sandbox cannot claim: xdg-desktop-portal reports an empty id for
/// unsandboxed host processes, and Flatpak / Snap ids always contain a `.`.
/// Matching is exact — a substring test lets `com.evil.metis-rdp-host` through.
fn is_unsandboxed_rdp_caller(raw_app_id: &str) -> bool {
    raw_app_id.is_empty() || raw_app_id == "metis-rdp-host"
}

/// `true` when `exe` (a `/proc/<pid>/exe` target) is the Metis RDP host binary.
/// Tolerates the ` (deleted)` suffix the kernel adds after a package upgrade.
fn is_rdp_host_exe(exe: &std::path::Path) -> bool {
    exe.file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.trim_end_matches(" (deleted)"))
        == Some("metis-rdp-host")
}

/// A live `metis-rdp-host` recorded by `metis-remote` in the private runtime dir.
/// `/proc/<pid>/exe` is only readable for our own uid, so this also pins ownership.
fn native_rdp_host_running() -> bool {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return false;
    };
    let pid_file = std::path::Path::new(&runtime)
        .join("metis")
        .join("native-rdp.pid");
    let Some(pid) = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return false;
    };
    std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| is_rdp_host_exe(&exe))
}

/// Silent approval for the Metis native RDP host. Requires the user to have
/// enabled remote access, an unsandboxed caller (sandboxed apps always prompt),
/// and the RDP host process actually running. Unsandboxed same-uid processes
/// can already reach the compositor capture IPC, so this grants no new access.
fn trusted_rdp_host(raw_app_id: &str) -> bool {
    is_unsandboxed_rdp_caller(raw_app_id)
        && metis_config::load_remote_config().enabled
        && native_rdp_host_running()
}

/// Ask the user whether the calling app may capture. Returns `true` when allowed.
pub async fn request_capture_consent(
    kind: CaptureKind,
    app_id: Option<&ashpd::MaybeAppID>,
) -> bool {
    let app_label = display_app_label(app_id);
    let app_label = app_label.as_str();
    if auto_approve_env() {
        tracing::debug!(?kind, app = %app_label, "capture consent auto-approved (env)");
        return true;
    }
    if trusted_rdp_host(&raw_app_id(app_id)) {
        tracing::debug!(
            ?kind,
            app = %app_label,
            "capture consent auto-approved (Metis native RDP host)"
        );
        return true;
    }

    let key = allowlist_key(kind, app_label);
    if session_allowlist()
        .lock()
        .map(|s| s.contains(&key))
        .unwrap_or(false)
    {
        tracing::debug!(?kind, app = %app_label, "capture consent remembered this session");
        return true;
    }

    let allowed = run_consent_dialog(kind, app_label).await;

    if allowed && let Ok(mut list) = session_allowlist().lock() {
        list.insert(allowlist_key(kind, app_label));
    }
    allowed
}

type UiJob = Box<dyn FnOnce() + Send>;

/// How long a dialog waits for the user before it counts as declined.
pub(crate) const DIALOG_TIMEOUT: Duration = Duration::from_secs(120);

/// GTK must stay on one thread for the life of the process.
fn ui_thread() -> Option<&'static tokio::sync::mpsc::UnboundedSender<UiJob>> {
    static UI: OnceLock<Option<tokio::sync::mpsc::UnboundedSender<UiJob>>> = OnceLock::new();
    UI.get_or_init(|| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<UiJob>();
        let spawned = std::thread::Builder::new()
            .name("metis-portal-ui".into())
            .spawn(move || {
                if let Err(err) = gtk::init() {
                    tracing::error!(%err, "portal UI: gtk init failed");
                    return;
                }
                glib::MainContext::default().spawn_local(async move {
                    while let Some(job) = rx.recv().await {
                        job();
                    }
                });
                glib::MainLoop::new(None, false).run();
            });
        match spawned {
            Ok(_) => Some(tx),
            Err(err) => {
                tracing::error!(%err, "portal UI: failed to spawn UI thread");
                None
            }
        }
    })
    .as_ref()
}

/// Show one dialog at a time on the UI thread. `build` receives the reply
/// channel; dropping it without a reply yields `None`.
pub(crate) async fn run_dialog<T, F>(build: F) -> Option<T>
where
    T: Send + 'static,
    F: FnOnce(tokio::sync::oneshot::Sender<T>) + Send + 'static,
{
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _turn = ONE_AT_A_TIME.lock().await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let job: UiJob = Box::new(move || {
        install_consent_css();
        build(tx);
    });
    ui_thread()?.send(job).ok()?;
    rx.await.ok()
}

/// Reply channel shared by a dialog's buttons; only the first answer counts.
pub(crate) struct DialogReply<T> {
    tx: RefCell<Option<tokio::sync::oneshot::Sender<T>>>,
    window: glib::WeakRef<gtk::Window>,
}

impl<T: 'static> DialogReply<T> {
    pub(crate) fn new(window: &gtk::Window, tx: tokio::sync::oneshot::Sender<T>) -> Rc<Self> {
        let reply = Rc::new(Self {
            tx: RefCell::new(Some(tx)),
            window: window.downgrade(),
        });
        let weak = Rc::downgrade(&reply);
        glib::timeout_add_local_once(DIALOG_TIMEOUT, move || {
            if let Some(reply) = weak.upgrade() {
                reply.finish(None);
            }
        });
        let on_close = Rc::clone(&reply);
        window.connect_close_request(move |_| {
            on_close.tx.borrow_mut().take();
            glib::Propagation::Proceed
        });
        let keys = gtk::EventControllerKey::new();
        let on_escape = Rc::clone(&reply);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                on_escape.finish(None);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        reply
    }

    pub(crate) fn finish(&self, value: Option<T>) {
        let Some(tx) = self.tx.borrow_mut().take() else {
            return;
        };
        if let Some(value) = value {
            let _ = tx.send(value);
        }
        if let Some(window) = self.window.upgrade() {
            window.destroy();
        }
    }
}

/// Themed overlay window used by every portal dialog.
pub(crate) fn dialog_window(title: &str, width: i32) -> (gtk::Window, gtk::Box) {
    let window = gtk::Window::builder()
        .title(title)
        .resizable(false)
        .decorated(false)
        .default_width(width)
        .build();
    window.add_css_class("metis-portal-consent-window");

    if gtk4_layer_shell::is_supported() {
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_namespace(Some("metis-portal-consent"));
        window.set_anchor(Edge::Top, true);
        window.set_margin(Edge::Top, 56);
    }

    let root = gtk::Box::new(gtk::Orientation::Vertical, 14);
    root.add_css_class("metis-portal-consent");
    root.set_width_request(width);
    window.set_child(Some(&root));
    (window, root)
}

pub(crate) fn dialog_label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_max_width_chars(60);
    label.add_css_class(class);
    label
}

async fn run_consent_dialog(kind: CaptureKind, app_label: &str) -> bool {
    let title: &'static str = match kind {
        CaptureKind::Screenshot => "Screenshot request",
        CaptureKind::Screencast => "Screen share request",
    };
    let body = match kind {
        CaptureKind::Screenshot => format!("{app_label} wants to take a screenshot."),
        CaptureKind::Screencast => format!("{app_label} wants to share your screen."),
    };
    run_dialog(move |tx| present_dialog(title, &body, tx))
        .await
        .unwrap_or(false)
}

fn present_dialog(title: &'static str, body: &str, tx: tokio::sync::oneshot::Sender<bool>) {
    let (window, root) = dialog_window(title, 420);
    root.append(&dialog_label(title, "metis-portal-consent-title"));
    root.append(&dialog_label(body, "metis-portal-consent-body"));

    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    let deny = gtk::Button::with_label("Deny");
    deny.add_css_class("metis-portal-consent-deny");
    let allow = gtk::Button::with_label("Allow");
    allow.add_css_class("metis-portal-consent-allow");
    actions.append(&deny);
    actions.append(&allow);
    root.append(&actions);

    let reply = DialogReply::new(&window, tx);
    {
        let reply = Rc::clone(&reply);
        deny.connect_clicked(move |_| reply.finish(Some(false)));
    }
    allow.connect_clicked(move |_| reply.finish(Some(true)));

    window.present();
    deny.grab_focus();
}

thread_local! {
    static CSS: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
    static SYSTEM_DARK: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

fn install_consent_css() {
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let settings = gtk::Settings::default();
    let system_dark = SYSTEM_DARK.with(|cell| {
        if let Some(dark) = cell.get() {
            return dark;
        }
        let dark = settings
            .as_ref()
            .map(|s| s.gtk_interface_color_scheme() == gtk::InterfaceColorScheme::Dark)
            .unwrap_or(true);
        cell.set(Some(dark));
        dark
    });
    let resolved = metis_config::resolve_ui_theme(system_dark);
    let tokens = resolved.tokens;
    if let Some(settings) = settings {
        let scheme = if resolved.is_dark {
            gtk::InterfaceColorScheme::Dark
        } else {
            gtk::InterfaceColorScheme::Light
        };
        if settings.gtk_interface_color_scheme() != scheme {
            settings.set_gtk_interface_color_scheme(scheme);
        }
    }

    let base = &tokens.surface;
    let surface = &tokens.surface_raised;
    let text = &tokens.text;
    let muted = &tokens.text_muted;
    let border = &tokens.border;
    let accent = tokens.accent_primary();
    let css = format!(
        r#"
        window.metis-portal-consent-window {{
            background-color: transparent;
        }}
        .metis-portal-consent {{
            background-color: {surface};
            color: {text};
            border: 1px solid {border};
            border-radius: 16px;
            padding: 18px 20px;
        }}
        .metis-portal-consent-title {{
            font-size: 16px;
            font-weight: 700;
            color: {text};
        }}
        .metis-portal-consent-body {{
            font-size: 13px;
            color: {muted};
        }}
        button.metis-portal-consent-allow {{
            background-image: none;
            background-color: {accent};
            color: #ffffff;
            border-radius: 8px;
            padding: 8px 16px;
            border: none;
        }}
        button.metis-portal-consent-allow label {{
            color: #ffffff;
            font-weight: 600;
        }}
        button.metis-portal-consent-allow:disabled {{
            opacity: 0.45;
        }}
        button.metis-portal-consent-deny {{
            background-image: none;
            background-color: transparent;
            color: {text};
            border: 1px solid {border};
            border-radius: 8px;
            padding: 8px 16px;
        }}
        button.metis-portal-consent-deny label {{
            color: {text};
        }}
        button.metis-portal-tab {{
            background-image: none;
            background-color: transparent;
            color: {muted};
            border: 1px solid transparent;
            border-radius: 8px;
            padding: 6px 14px;
            box-shadow: none;
        }}
        button.metis-portal-tab label {{
            color: {muted};
        }}
        button.metis-portal-tab:checked {{
            background-color: {base};
            border-color: {border};
            color: {text};
        }}
        button.metis-portal-tab:checked label {{
            color: {text};
            font-weight: 600;
        }}
        scrolledwindow.metis-portal-sources,
        flowbox.metis-portal-grid,
        flowbox.metis-portal-grid > flowboxchild {{
            background-color: transparent;
            padding: 0;
        }}
        button.metis-portal-source {{
            background-image: none;
            background-color: {base};
            color: {text};
            border: 2px solid transparent;
            border-radius: 12px;
            padding: 8px;
            box-shadow: none;
        }}
        button.metis-portal-source:hover {{
            border-color: {border};
        }}
        button.metis-portal-source:checked {{
            background-color: alpha({accent}, 0.14);
            border-color: {accent};
            color: {text};
        }}
        button.metis-portal-source .metis-portal-source-title {{
            color: {text};
            font-size: 13px;
            font-weight: 600;
        }}
        button.metis-portal-source .metis-portal-source-detail {{
            color: {muted};
            font-size: 11px;
        }}
        .metis-portal-thumb {{
            background-color: {surface};
            border-radius: 8px;
            color: {muted};
        }}
        .metis-portal-thumb image {{
            color: {muted};
        }}
        "#
    );
    CSS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let provider = slot.get_or_insert_with(|| {
            let provider = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            provider
        });
        provider.load_from_string(&css);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_label_fallback() {
        assert_eq!(display_app_label(None), "An application");
    }

    #[test]
    fn rdp_trust_requires_exact_unsandboxable_id() {
        assert!(is_unsandboxed_rdp_caller(""));
        assert!(is_unsandboxed_rdp_caller("metis-rdp-host"));
        assert!(!is_unsandboxed_rdp_caller("com.evil.metis-rdp-host"));
        assert!(!is_unsandboxed_rdp_caller("io.metis.rdpx"));
        assert!(!is_unsandboxed_rdp_caller("io.metis.RdpHost"));
        assert!(!is_unsandboxed_rdp_caller("metis-rdp-host-evil"));
    }

    #[test]
    fn rdp_host_exe_match() {
        use std::path::Path;
        assert!(is_rdp_host_exe(Path::new("/usr/bin/metis-rdp-host")));
        assert!(is_rdp_host_exe(Path::new(
            "/usr/bin/metis-rdp-host (deleted)"
        )));
        assert!(!is_rdp_host_exe(Path::new("/tmp/metis-rdp-host-evil")));
        assert!(!is_rdp_host_exe(Path::new("/usr/bin/bash")));
    }

    #[test]
    fn allowlist_key_stable() {
        assert_eq!(
            allowlist_key(CaptureKind::Screenshot, "app.foo"),
            "Screenshot:app.foo"
        );
    }
}
