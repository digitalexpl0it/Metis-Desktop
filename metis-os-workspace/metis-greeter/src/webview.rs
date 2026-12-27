//! The identity provider's own sign-in page inside the login panel, so
//! people can sign in and pick their MFA factor (Okta Verify push, code, …)
//! on this screen instead of scanning a QR code.
//!
//! Greeter path: authorization-code + PKCE. The page is the authorize URL;
//! the greeter intercepts `com.metis.greeter:/callback` and returns the
//! code. `pam_metis` keeps the PKCE verifier and redeems the code. Device
//! flow remains the TTY / **Use another device** fallback. Hardening
//! (ADR § Web view hardening):
//! created only when needed, ephemeral network session, main-frame
//! navigation limited to the IdP's hosts, no pop-ups, downloads, file
//! pickers, permissions, context menu or developer tools, TLS errors fatal.

use metis_config::auth::https_host;

/// Hide the page cursor. WebKit otherwise paints a second, larger pointer
/// under the greeter's 24 px login cursor.
pub const HIDE_PAGE_CURSOR_CSS: &str = "html, body, * { cursor: none !important; }";

const CURSOR_HANDLER: &str = "metisCursor";

/// JSON string literal for embedding `value` in a user script.
pub fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

/// Report hover roles, fill the identifier field from `login_hint`, and
/// continue when that field already holds the linked account.
pub fn page_script(login_hint: Option<&str>) -> String {
    let hint = js_string(login_hint.unwrap_or(""));
    format!(
        r#"(function() {{
  if (window.__metisGreeterPage) return;
  window.__metisGreeterPage = true;
  const HINT = {hint};
  const post = (role) => {{
    try {{ window.webkit.messageHandlers.{CURSOR_HANDLER}.postMessage(role); }} catch (e) {{}}
  }};
  const roleFor = (node) => {{
    if (!node || !node.closest) return 'default';
    if (node.closest('input, textarea, [contenteditable="true"]')) return 'text';
    if (node.closest('a, button, [role="button"], input[type="submit"], .f')) return 'pointer';
    return 'default';
  }};
  document.addEventListener('mousemove', (event) => post(roleFor(event.target)), true);
  document.addEventListener('mouseleave', () => post('default'), true);

  const visible = (el) => {{
    if (!el) return false;
    const style = getComputedStyle(el);
    if (style.display === 'none' || style.visibility === 'hidden') return false;
    return el.getClientRects().length > 0;
  }};
  const identifierField = () => {{
    const selectors = [
      'input[name="identifier"]',
      'input[name="username"]',
      'input[autocomplete="username"]',
      '#okta-signin-username',
      'input[name="loginfmt"]',
      'input[type="email"]'
    ];
    for (const selector of selectors) {{
      const el = document.querySelector(selector);
      if (el && visible(el) && el.type !== 'password' && el.type !== 'hidden') return el;
    }}
    return null;
  }};
  const passwordVisible = () =>
    [...document.querySelectorAll('input[type="password"]')].some(visible);
  const nextButton = (field) => {{
    const root = field.form || document;
    const buttons = [...root.querySelectorAll(
      'input[type="submit"], button[type="submit"], button[data-type="save"]'
    )];
    return buttons.find(visible) || null;
  }};
  let submitted = false;
  const tick = () => {{
    if (submitted || !HINT) return;
    const field = identifierField();
    if (!field) return;
    const current = (field.value || '').trim();
    if (!current) {{
      field.focus();
      field.value = HINT;
      field.dispatchEvent(new Event('input', {{ bubbles: true }}));
      field.dispatchEvent(new Event('change', {{ bubbles: true }}));
    }}
    if (passwordVisible()) return;
    const value = (field.value || '').trim();
    if (value.toLowerCase() !== HINT.toLowerCase()) return;
    const button = nextButton(field);
    if (!button) return;
    submitted = true;
    button.click();
  }};
  const observer = new MutationObserver(tick);
  observer.observe(document.documentElement, {{ childList: true, subtree: true }});
  setInterval(tick, 250);
  tick();
}})();"#
    )
}

/// Read `login_hint` from an authorize URL when PAM put it there.
pub fn login_hint_from_url(url: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        if key == "login_hint" {
            let decoded = percent_decode(value);
            if decoded.contains('@') {
                return Some(decoded);
            }
        }
    }
    None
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
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Where the page may navigate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationPolicy {
    hosts: Vec<String>,
    redirect_uri: Option<String>,
}

impl NavigationPolicy {
    /// Hosts of the approval URLs plus the IdP's configured web hosts.
    pub fn new<'a>(urls: impl IntoIterator<Item = &'a str>, extra: &[String]) -> Self {
        let mut hosts: Vec<String> = Vec::new();
        for host in urls
            .into_iter()
            .filter_map(https_host)
            .chain(extra.iter().cloned())
        {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        Self {
            hosts,
            redirect_uri: None,
        }
    }

    pub fn with_redirect(mut self, redirect_uri: &str) -> Self {
        self.redirect_uri = Some(redirect_uri.to_string());
        self
    }

    pub fn is_redirect(&self, uri: &str) -> bool {
        if uri
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return false;
        }
        self.redirect_uri.as_deref().is_some_and(|redirect| {
            uri == redirect
                || uri.starts_with(&format!("{redirect}?"))
                || uri.starts_with(&format!("{redirect}/?"))
        })
    }

    /// May a frame navigate to `uri`? Blank frames are fine (Metis's own
    /// demo page and empty iframes); everything else must be `https://` on
    /// an allowed host, or the registered greeter redirect.
    pub fn allows(&self, uri: &str) -> bool {
        if matches!(uri, "about:blank" | "about:srcdoc") {
            return true;
        }
        self.is_redirect(uri) || https_host(uri).is_some_and(|host| self.hosts.contains(&host))
    }
}

/// Something the panel should react to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(feature = "webview"), allow(dead_code))]
pub enum WebEvent {
    /// First page finished loading.
    Ready,
    /// A navigation outside the allowed hosts was stopped.
    Blocked(String),
    /// The page could not load (offline, DNS, TLS, crash); the panel falls
    /// back to the QR code.
    Failed(String),
    /// Okta finished and redirected to the greeter callback.
    Redirected(String),
}

/// Offline mock of an IdP factor picker for `metis-greeter --demo`.
#[cfg_attr(not(feature = "webview"), allow(dead_code))]
pub const DEMO_PAGE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><style>
  body { font: 15px system-ui, sans-serif; margin: 0; background: #f4f6f8; color: #1d1d21; }
  .card { margin: 24px; padding: 28px 26px; background: #fff; border-radius: 10px;
          box-shadow: 0 2px 10px rgba(0,0,0,.12); }
  .logo { width: 44px; height: 44px; border-radius: 50%; border: 8px solid #007dc1;
          box-sizing: border-box; margin: 0 auto 14px; }
  h1 { font-size: 20px; text-align: center; margin: 0 0 6px; }
  p { color: #6e6e78; text-align: center; margin: 0 0 20px; }
  .f { display: flex; align-items: center; gap: 12px; padding: 12px 14px; margin-bottom: 10px;
       border: 1px solid #d7dbe0; border-radius: 8px; cursor: pointer; }
  .f:hover { border-color: #007dc1; background: #f0f8fd; }
  .i { width: 30px; height: 30px; border-radius: 6px; background: #007dc1; color: #fff;
       display: grid; place-items: center; font-weight: 700; }
  .s { color: #6e6e78; font-size: 13px; }
  #sent { display: none; text-align: center; }
  .dot { width: 10px; height: 10px; border-radius: 50%; background: #007dc1; display: inline-block;
         animation: p 1s infinite alternate; }
  @keyframes p { from { opacity: .25 } to { opacity: 1 } }
</style></head><body><div class="card">
  <div class="logo"></div>
  <h1>Verify it's you</h1>
  <p>Demo — select a security method</p>
  <div id="list">
    <div class="f" onclick="push()"><div class="i">✓</div>
      <div><b>Get a push notification</b><div class="s">Okta Verify</div></div></div>
    <div class="f" onclick="push()"><div class="i">#</div>
      <div><b>Enter a code</b><div class="s">Okta Verify</div></div></div>
    <div class="f" onclick="push()"><div class="i">✉</div>
      <div><b>Email</b><div class="s">j••••@example.com</div></div></div>
  </div>
  <div id="sent"><p><span class="dot"></span>&nbsp; Push sent — approve it in Okta Verify</p>
    <p class="s">The demo approves itself in a few seconds.</p></div>
</div><script>
function push() { document.getElementById('list').style.display = 'none';
                  document.getElementById('sent').style.display = 'block'; }
</script></body></html>"#;

#[cfg(feature = "webview")]
mod imp {
    use std::cell::Cell;
    use std::rc::Rc;

    use gtk::prelude::*;
    use webkit6::prelude::*;
    use webkit6::{
        LoadEvent, NavigationPolicyDecision, NetworkSession, PolicyDecisionType,
        ResponsePolicyDecision, Settings, UserContentInjectedFrames, UserContentManager,
        UserScript, UserScriptInjectionTime, UserStyleLevel, UserStyleSheet, WebView,
    };

    use super::{CURSOR_HANDLER, HIDE_PAGE_CURSOR_CSS, NavigationPolicy, WebEvent, page_script};

    /// One sign-in page; dropped (and its ephemeral session with it) when the
    /// attempt ends.
    pub struct ApprovalView {
        view: WebView,
        closing: Rc<Cell<bool>>,
    }

    impl ApprovalView {
        pub fn new(
            policy: NavigationPolicy,
            on_event: Rc<dyn Fn(WebEvent)>,
            login_hint: Option<&str>,
        ) -> Self {
            let session = NetworkSession::new_ephemeral();
            session.connect_download_started(|_, download| download.cancel());

            let settings = Settings::new();
            settings.set_enable_developer_extras(false);
            settings.set_javascript_can_open_windows_automatically(false);
            settings.set_javascript_can_access_clipboard(false);
            settings.set_allow_file_access_from_file_urls(false);
            settings.set_allow_universal_access_from_file_urls(false);
            settings.set_enable_back_forward_navigation_gestures(false);
            settings.set_enable_webgl(false);
            settings.set_enable_webrtc(false);
            settings.set_enable_media_stream(false);
            settings.set_enable_encrypted_media(false);
            settings.set_enable_page_cache(false);
            settings.set_enable_write_console_messages_to_stdout(false);
            settings.set_user_agent_with_application_details(
                Some("MetisGreeter"),
                Some(env!("CARGO_PKG_VERSION")),
            );

            let content = UserContentManager::new();
            content.add_style_sheet(&UserStyleSheet::new(
                HIDE_PAGE_CURSOR_CSS,
                UserContentInjectedFrames::AllFrames,
                UserStyleLevel::User,
                &[],
                &[],
            ));
            content.add_script(&UserScript::new(
                &page_script(login_hint),
                UserContentInjectedFrames::TopFrame,
                UserScriptInjectionTime::End,
                &[],
                &[],
            ));
            let _ = content.register_script_message_handler(CURSOR_HANDLER, None);
            content.connect_script_message_received(Some(CURSOR_HANDLER), |_, value| {
                crate::theme::set_web_pointer_role(value.to_str().as_str());
            });

            let view = WebView::builder()
                .network_session(&session)
                .settings(&settings)
                .user_content_manager(&content)
                .hexpand(true)
                .vexpand(true)
                .build();
            let closing = Rc::new(Cell::new(false));
            wire(&view, policy, on_event, closing.clone());
            Self { view, closing }
        }

        pub fn widget(&self) -> gtk::Widget {
            self.view.clone().upcast()
        }

        pub fn load(&self, uri: &str) {
            self.view.load_uri(uri);
        }

        pub fn load_demo(&self) {
            self.view.load_html(super::DEMO_PAGE, None);
        }

        pub fn focus(&self) {
            self.view.grab_focus();
        }

        /// Stop everything; the web process goes with the last reference.
        pub fn close(&self) {
            self.closing.set(true);
            crate::theme::set_web_pointer_role("default");
            self.view.stop_loading();
            if let Some(parent) = self.view.parent().and_downcast::<gtk::Box>() {
                parent.remove(&self.view);
            }
            self.view.terminate_web_process();
        }
    }

    fn wire(
        view: &WebView,
        policy: NavigationPolicy,
        on_event: Rc<dyn Fn(WebEvent)>,
        closing: Rc<Cell<bool>>,
    ) {
        {
            let on_event = on_event.clone();
            let policy = policy.clone();
            view.connect_decide_policy(move |_, decision, kind| match kind {
                PolicyDecisionType::NavigationAction => {
                    let action = decision
                        .downcast_ref::<NavigationPolicyDecision>()
                        .and_then(NavigationPolicyDecision::navigation_action);
                    let uri = action
                        .as_ref()
                        .and_then(|action| action.request())
                        .and_then(|request| request.uri())
                        .map(|uri| uri.to_string())
                        .unwrap_or_default();
                    if policy.is_redirect(&uri) {
                        decision.ignore();
                        on_event(WebEvent::Redirected(uri));
                    } else if policy.allows(&uri) {
                        decision.use_();
                    } else {
                        let host = metis_config::auth::https_host(&uri)
                            .unwrap_or_else(|| uri.split(':').next().unwrap_or("?").to_string());
                        decision.ignore();
                        // Background frames (Okta's login.okta.com discovery
                        // iframe) are blocked quietly; only tell the user when
                        // they clicked something that went nowhere.
                        if action.as_ref().is_some_and(|a| a.is_user_gesture()) {
                            tracing::warn!(%host, "sign-in page: blocked navigation");
                            on_event(WebEvent::Blocked(host));
                        } else {
                            tracing::info!(%host, "sign-in page: blocked background frame");
                        }
                    }
                    true
                }
                PolicyDecisionType::NewWindowAction => {
                    decision.ignore();
                    true
                }
                PolicyDecisionType::Response => {
                    let renderable = decision
                        .downcast_ref::<ResponsePolicyDecision>()
                        .is_some_and(ResponsePolicyDecision::is_mime_type_supported);
                    if renderable {
                        decision.use_();
                    } else {
                        decision.ignore();
                    }
                    true
                }
                _ => {
                    decision.ignore();
                    true
                }
            });
        }
        {
            let on_event = on_event.clone();
            let policy = policy.clone();
            view.connect_load_changed(move |view, _| {
                let Some(uri) = view.uri().map(|uri| uri.to_string()) else {
                    return;
                };
                if policy.is_redirect(&uri) {
                    on_event(WebEvent::Redirected(uri));
                }
            });
        }
        view.connect_create(|_, _| None);
        view.connect_permission_request(|_, request| {
            request.deny();
            true
        });
        view.connect_context_menu(|_, _, _| true);
        view.connect_run_file_chooser(|_, request| {
            request.cancel();
            true
        });
        view.connect_show_notification(|_, _| true);
        view.connect_print(|_, _| true);
        view.connect_enter_fullscreen(|_| true);
        {
            let on_event = on_event.clone();
            let ready = Cell::new(false);
            view.connect_load_changed(move |_, event| {
                if matches!(event, LoadEvent::Committed | LoadEvent::Finished)
                    && !ready.replace(true)
                {
                    on_event(WebEvent::Ready);
                }
            });
        }
        {
            let on_event = on_event.clone();
            let closing = closing.clone();
            let policy = policy.clone();
            view.connect_load_failed(move |_, _, uri, err| {
                if policy.is_redirect(uri) {
                    on_event(WebEvent::Redirected(uri.to_string()));
                    return true;
                }
                // Cancelled loads (blocked navigations, replaced pages) are not failures.
                if closing.get() || err.matches(webkit6::NetworkError::Cancelled) {
                    return true;
                }
                let host = metis_config::auth::https_host(uri).unwrap_or_default();
                tracing::warn!(%host, %err, "sign-in page failed to load");
                on_event(WebEvent::Failed(err.message().to_string()));
                true
            });
        }
        {
            let on_event = on_event.clone();
            view.connect_load_failed_with_tls_errors(move |_, uri, _, flags| {
                let host = metis_config::auth::https_host(uri).unwrap_or_default();
                tracing::warn!(%host, ?flags, "sign-in page: TLS error");
                on_event(WebEvent::Failed(format!("certificate problem with {host}")));
                true
            });
        }
        view.connect_web_process_terminated(move |_, reason| {
            if !closing.get() {
                tracing::warn!(?reason, "sign-in page process ended");
                on_event(WebEvent::Failed("the page stopped unexpectedly".into()));
            }
        });
    }
}

#[cfg(not(feature = "webview"))]
mod imp {
    use std::rc::Rc;

    use super::{NavigationPolicy, WebEvent};

    /// Built without WebKitGTK: never constructed (see [`available`]).
    pub struct ApprovalView(());

    impl ApprovalView {
        pub fn new(
            _policy: NavigationPolicy,
            _on_event: Rc<dyn Fn(WebEvent)>,
            _login_hint: Option<&str>,
        ) -> Self {
            Self(())
        }
        pub fn widget(&self) -> gtk::Widget {
            gtk::Box::new(gtk::Orientation::Vertical, 0).into()
        }
        pub fn load(&self, _uri: &str) {}
        pub fn load_demo(&self) {}
        pub fn focus(&self) {}
        pub fn close(&self) {}
    }
}

pub use imp::ApprovalView;

/// Was the greeter built with the sign-in page?
pub const fn available() -> bool {
    cfg!(feature = "webview")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_allows_only_idp_hosts() {
        let policy = NavigationPolicy::new(
            [
                "https://acme.okta.com/activate",
                "https://acme.okta.com/activate?user_code=X",
                "http://ignored.example",
            ],
            &["login.acme.com".to_string()],
        );
        assert!(policy.allows("https://acme.okta.com/signin/verify"));
        assert!(policy.allows("https://ACME.okta.com:443/x"));
        assert!(policy.allows("https://login.acme.com/"));
        assert!(policy.allows("about:blank"));
        assert!(!policy.allows("http://acme.okta.com/"));
        assert!(!policy.allows("https://evil.com/"));
        assert!(!policy.allows("https://acme.okta.com.evil.com/"));
        assert!(!policy.allows("https://user@acme.okta.com/"));
        assert!(!policy.allows("file:///etc/shadow"));
        assert!(!policy.allows("javascript:alert(1)"));
        assert!(!policy.allows("data:text/html,hi"));
        assert!(!policy.allows(""));
        let with_redirect = policy.with_redirect("com.metis.greeter:/callback");
        assert!(with_redirect.allows("com.metis.greeter:/callback?code=a&state=b"));
        assert!(with_redirect.is_redirect("com.metis.greeter:/callback?code=a&state=b"));
        assert!(!with_redirect.is_redirect("com.metis.greeter:/callback.evil?code=a"));
        assert!(!with_redirect.is_redirect("com.metis.greeter:/callback/../x"));
        assert!(!with_redirect.allows("com.metis.greeter:/callback.evil"));
        assert!(!with_redirect.is_redirect("com.metis.greeter:/callback?code=a state=b"));
    }

    #[test]
    fn page_script_fills_only_the_linked_identifier() {
        let script = page_script(Some("jane@example.com"));
        assert!(script.contains("jane@example.com"));
        assert!(script.contains("input[name=\"identifier\"]"));
        assert!(script.contains("passwordVisible"));
        assert!(!script.contains("input[type=\"password\"]').value"));
        let quoted = page_script(Some("jane+\"okta\"@example.com"));
        assert!(quoted.contains(&js_string("jane+\"okta\"@example.com")));
        assert!(!page_script(None).contains("jane@example.com"));
    }

    #[test]
    fn authorize_url_yields_the_login_hint() {
        assert_eq!(
            login_hint_from_url(
                "https://acme.okta.com/oauth2/v1/authorize?login_hint=jane%40example.com&state=1"
            )
            .as_deref(),
            Some("jane@example.com")
        );
        assert!(login_hint_from_url("https://acme.okta.com/oauth2/v1/authorize").is_none());
    }

    #[test]
    fn empty_policy_blocks_everything_but_blank() {
        let policy = NavigationPolicy::new(["not a url"], &[]);
        assert!(policy.allows("about:blank"));
        assert!(!policy.allows("https://acme.okta.com/"));
    }
}
