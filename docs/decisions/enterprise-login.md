# Decision: Metis Greeter + enterprise sign-in (greetd, Rust `pam_metis`)

**Status:** proposed  
**Date:** 2026-12-23  
**Roadmap:** [`TODO.md` → Phase 27](../../metis-os-workspace/TODO.md)  
**Related:** [`secret-service-provider.md`](secret-service-provider.md),
[`platform-floor.md`](platform-floor.md),
[`metis-auth/`](../../metis-os-workspace/metis-auth) (PAM conversation engine; replaced `metis-rudp-host/src/pam_auth.rs`),
[`metis-compositor/src/lock.rs`](../../metis-os-workspace/metis-compositor/src/lock.rs),
[`assets/pam-metis`](../../metis-os-workspace/assets/pam-metis),
[`docs/RUDP_CLIENT.md`](../RUDP_CLIENT.md),
[`docs/OKTA_SETUP.md`](../OKTA_SETUP.md) (Okta app + policies, greeter auth-code + device-flow fallback)

## Question

Metis currently relies on a third-party display manager (GDM, SDDM, greetd +
someone else's greeter) and authenticates the lock screen, Metis Remote and the
secrets vault with a **password-only** PAM call. To move into enterprise
deployments we want:

- a fast, Metis-branded login screen we control;
- a **method picker** at login: Local, YubiKey, Okta, Microsoft Entra ID (each
  only when enabled);
- for identity providers (IdPs): the user types their username (usually an
  email), a panel **slides out of the login form** showing the IdP's own MFA
  page, and the login completes once the IdP approves;
- the same methods at the lock screen and for Metis Remote.

Should we write a display manager, fork one, or build on existing pieces, and
where does the IdP logic live?

## Decision

1. **Do not write or fork a display manager.** Use **greetd** unmodified as the
   privileged login daemon (PAM, logind, VT, session start). It is GPL-3.0 and
   runs as a separate process; Metis talks to it over its Unix socket, so its
   licence does not affect Metis.
2. **Write `metis-greeter`** (MIT, in the Cargo workspace): the GTK4 login UI
   greetd launches as the unprivileged `greeter` user. We implement the greetd
   IPC protocol ourselves in `metis-protocol` (the `greetd_ipc` crate is
   GPL-3.0-only and would fail `cargo deny`). [ReGreet](https://github.com/rharish101/ReGreet)
   (GPL-3.0) is a **behaviour reference only** — no code is copied.
3. **Write `pam_metis`** (MIT, Rust `cdylib` PAM module): a **Rust port of
   [`ncsa/pam_oidc_device`](https://github.com/ncsa/pam_oidc_device)** (MIT,
   C), extended with Metis features. At the greeter it runs authorization-code
   + PKCE against Okta / Entra / any OIDC provider; TTY and **Use another
   device** keep the **OAuth 2.0 Device Authorization Grant** (RFC 8628).
   Method selection, user provisioning, and offline login stay in the module.
4. **The slide-out web view opens the IdP authorize page** (with
   `login_hint` when known) and returns the redirect code. The PAM module
   (root) keeps the PKCE verifier, redeems the code and validates the ID
   token. A stolen code cannot be redeemed without the verifier. **Use
   another device** starts the device flow and shows a QR code.
5. **One conversation engine** (`metis-auth` crate) replaces the three
   password-only `pam_check` copies, so the greeter, lock screen, Metis Remote
   and `metis-secretsd` all speak the same interactive protocol.

### Why the greeter uses authorization-code + PKCE

The device flow is the right grant for a TTY and for Settings / probe, but
it is the wrong greeter UX: Okta treats every login as **Activate a device**,
then authenticates, and there is no `login_hint`, so a linked account still
types the Okta username. The greeter therefore uses the authorization-code
grant with PKCE:

| | Greeter: auth-code + PKCE | TTY / fallback: device flow |
|---|---|---|
| Who talks to the token endpoint | `pam_metis` (root) | `pam_metis` (root) |
| What the greeter holds | A redeemable code; the PKCE verifier, `state` and `nonce` stay in PAM | Nothing secret |
| Redirect | Custom URI `com.metis.greeter:/callback`, intercepted in the web view | Not needed |
| Username | Sent as `login_hint` from the typed email or the linked email in `users.json` | User types it on Okta |
| MFA | Whatever the Okta app policy requires (password + Okta Verify, or passwordless push) | Same, after activating the device code |
| Phone fallback | **Use another device** starts the device flow | QR of the approval URL |

Metis never collects the Okta password on the login card and never uses the
password grant (ROPC). The local password field is only for local PAM.
Okta's own page asks for a password and/or Okta Verify according to the
app sign-in policy.

The first login after a link may still ask Okta for the username: existing
`users.json` rows have no stored email until a successful sign-in (or a
self-link) writes one.

Entra tenants that block device-code flow via Conditional Access, or require
**compliant / registered devices**, are served by **Himmelblau** instead (see
[Entra](#microsoft-entra-id)).

## Goals and non-goals

**Goals**

- Fast cold start (local login must not wait on network or WebKit).
- Metis look: wallpaper, clock, theme tokens (light/dark), i18n, accessibility.
  The login wallpaper is set in Settings → Background → Login screen
  (`/etc/metis/greeter.json`; pictures copied to `/var/lib/metis/greeter`,
  which the greeter user can read because `/var/lib/metis` is traversable).
- Methods: Local password, YubiKey (FIDO2/U2F), Okta, Entra, generic OIDC.
- Enterprise basics: branding, legal banner, managed config, audit logs,
  offline login for laptops, break-glass local login.
- Same methods at lock screen and Metis Remote.

**Non-goals (for now)**

- Replacing greetd, multi-seat, X11 sessions in the greeter.
- Our own IdP, SCIM, or LDAP/AD domain join (SSSD covers AD).
- Full device management (Intune/Jamf). Himmelblau covers Intune for Entra.
- Password-grant (ROPC) flows — they bypass MFA and are deprecated; never add.

## Architecture

```
            boot
             │
        ┌────▼─────┐   /etc/greetd/config.toml
        │  greetd  │   [general] service = "metis-greeter"
        │  (root)  │   [default_session] command = "metis-compositor --greeter", user = "greeter"
        └──┬────┬──┘
   PAM API │    │ greetd IPC (Unix socket, length-prefixed JSON)
           │    │
┌──────────▼──┐ │  ┌───────────────────────────────────────────────┐
│ /etc/pam.d/ │ └──► metis-compositor --greeter (user: greeter)     │
│ metis-      │    │  └─ metis-greeter (GTK4 layer-shell, fullscreen)│
│ greeter     │    │      ├─ method picker / username / password     │
│  pam_metis  │    │      ├─ IdP panel: WebKitGTK web view + QR      │
│  pam_u2f    │    │      └─ key-touch, PIN, offline states          │
│  pam_unix…  │    └───────────────────────────────────────────────┘
└──────┬──────┘
       │ HTTPS (rustls): authorize / device auth, token, JWKS, userinfo
       ▼
  Okta / Entra / OIDC IdP
```

| Component | Crate / file | Runs as | Responsibility |
|---|---|---|---|
| greetd | distro package | root | PAM session, logind registration, VT, start session |
| `metis-greeter` | new crate `metis-greeter/` | `greeter` | UI only: picker, prompts, web view panel, QR, banners |
| Greeter mode | `metis-compositor --greeter` | `greeter` | Minimal compositor: wallpaper, one layer surface, input, outputs; no bar/windows/IPC bus/RUDP |
| greetd protocol | `metis-protocol::greetd` | — | Our MIT implementation of greetd IPC |
| `metis-auth` | new crate `metis-auth/` | caller | Interactive PAM conversation engine + JSON prompt schema; replaces `pam_check` copies |
| `pam_metis` | new crate `pam-metis/` (`cdylib`, `pam_metis.so`) | root (inside greetd / compositor / host) | Method dispatch, greeter auth-code + device-flow fallback, token/claim validation, user mapping/provisioning, offline cache |
| `auth.json` | `/etc/metis/auth.json` + `metis-config::auth` | root-owned, world-readable minus secrets | Enabled methods, IdP settings, policy, branding |
| Secrets | `/etc/metis/auth.d/<idp>.secret` (0600) | root | Optional `client_secret` for confidential clients |
| Settings page | `metis-settings` → **Work or school account** | user + polkit | Enrol IdPs, write `auth.json` through `metis-remote` |

## Sign-in methods

| Method | PAM path | Greeter UI | Notes |
|---|---|---|---|
| Local | `pam_metis` returns "use local" → `pam_unix` (`system-auth` / `common-auth`) | Password field | Always available as break-glass unless policy disables it per user group |
| YubiKey | `pam_metis` → `pam_u2f` (FIDO2) | "Touch your security key" animation; PIN prompt if the key asks | Optional second factor after password, or passwordless; enrol in Settings → Users |
| Okta | `pam_metis` auth-code + PKCE at the greeter; device flow on TTY and **Use another device** | Slide-out web view of Okta's sign-in page (`login_hint` from the linked email); QR fallback | Okta app: **Native**, grant types *Authorization Code* + *Device Authorization*; redirect `com.metis.greeter:/callback`; PKCE |
| Entra (device flow) | `pam_metis` device flow | Same as Okta | For tenants that allow device-code flow |
| Entra (managed devices) | **Himmelblau** PAM/NSS (`pam_himmelblau`) | Same JSON prompt renderer for its messages | Conditional Access, device compliance, Hello PIN, Intune |
| Generic OIDC | `pam_metis` device flow | Same as Okta | Keycloak, Auth0, Google Workspace (where device flow is enabled) |

### Microsoft Entra ID

Microsoft recommends blocking device-code flow in Conditional Access because of
device-code phishing, and many tenants do. So Entra has two modes in
`auth.json`:

- `"entra": { "mode": "device_flow", … }` — `pam_metis`, same as Okta.
- `"entra": { "mode": "himmelblau" }` — Metis packages/configures Himmelblau
  and the greeter renders its prompts. `pam_metis` steps aside for that method.

## Greeter UX

1. **Idle screen** — wallpaper, clock, optional org logo + legal banner
   (must be acknowledged before input when `policy.require_banner_ack`).
2. **User tile / "Other user"** — local users with UID ≥ 1000 read from
   `/etc/passwd` (no AccountsService D-Bus dependency), plus recently signed-in
   IdP users from a greeter-readable list (names + avatars only, no secrets).
   The card shows the selected user’s picture as a small circle above the
   hostname, from `~/.face`, `~/.face.icon`, or
   `/var/lib/AccountsService/icons/<username>` (the same files Metis
   Settings and GDM use).
   When more than one session is installed, a **Session** list on the card
   picks a Wayland or Xorg desktop from `wayland-sessions` / `xsessions`.
   The last choice is stored under the greeter user's state directory.
3. **Method picker** — a row of icon buttons (glyph over a short caption;
   tooltip and accessible label spell out "Sign in with Okta"): key for
   passwords, the IdP's `icon` (or a generic organisation icon), later a
   security key. Only enabled methods; default from `auth.json` and last-used
   per user. The picker and IdP flow are shown for a Metis session. Another
   desktop hides organisation sign-in and uses the local password. `icon` is a Freedesktop icon name or an absolute `.svg`/`.png`
   path (`metis_config::auth::valid_icon`: no `..`, size-capped at load, falls
   back to the generic icon). Metis ships no vendor logos; admins supply theirs,
   and file logos sit on a white badge so they stay legible on the accent fill.
4. **Username** — the selected local account (or a typed email) is enough.
   `pam_metis` sends the linked or typed email as `login_hint`. Typed emails
   are validated against `allowed_domains` before any network call. If Okta
   still shows the identifier field, the web view fills it from that hint
   and continues when the field already holds the same account.
5. **IdP panel** — slides out from the login card (GTK `Revealer`, 250 ms,
   respects reduced-motion). Contains:
   - WebKitGTK 6 web view at the authorize URL, so the user signs in and
     picks a factor (password if the Okta policy asks, Okta Verify push,
     code, …) right on the login screen,
   - **Use another device** starts the device flow and shows the QR code,
     URL and user code; **Back to sign-in page** returns with the page
     state kept,
   - the countdown, **Use password instead** and Cancel.

   The panel falls back to the QR page alone when the greeter was built
   without the `webview` cargo feature (on by default), `/etc/metis/greeter.json`
   sets `"idp_web_view": false`, `METIS_GREETER_NO_WEBVIEW=1` is set, the
   approval URL is outside the allow-list, or the page fails to load (the
   reason is shown above the QR code).
6. **Waiting / success / failure** — spinner while polling; inline errors
   (denied, expired, wrong account, offline) with **Try again** and **Use local
   sign-in** (if allowed).
7. **Session start** — greeter sends `start_session` with the selected
   session command and `XDG_SESSION_*` environment; fades out.

Other requirements:

- Theme tokens from `metis-config` (`themes/light.json` / `dark.json`, system
  default from `/etc/metis/greeter.json`); dark ink on bright accent fills
  (cyan) and white ink on dark accents. The user dropdown, password box, and
  user-list popup use the raised surface and border tokens.
- Pointer: Adwaita at 24 px, loaded by the greeter, including while the
  user-list popover is open and over the Okta web view. The page cursor is
  hidden and the greeter draws the single 24 px pointer, using the page's
  hover role for hand and text. GTK 4.22 needs `wp_cursor_shape_v1`, which
  cage 0.2.1 does not provide.
- `metis-i18n` with the system locale. `login-screen setup` copies the
  system keyboard layout (`/etc/default/keyboard` or Xorg
  `00-keyboard.conf`) into cage's `XKB_DEFAULT_*` environment. A layout
  picker on the login screen is still later work.
- Accessibility: screen reader (AT-SPI in the greeter session), high contrast,
  large text, on-screen keyboard toggle.
- Power menu: suspend / reboot / power off via logind. Packages ship
  `49-metis-greeter.rules`, which allows those logind actions (including
  multiple-sessions and the wall message) for a local `_greetd` /
  `greeter` user.
- Network: top-right Wi-Fi / Ethernet menu (`nmcli`) and a Bluetooth menu
  (`bluetoothctl`) with power, restart, and reconnect of paired devices.
  The Network menu labels the connected SSID; one click on another SSID
  asks for its password. Bluetooth queries do not use `bluetoothctl
  --timeout`, which waits out the timer even for `show`. `_greetd` /
  `greeter` get a polkit rule for NetworkManager system connections and
  login-screen power actions (`49-metis-greeter.rules`). Offline IdP
  methods stay visible until a cached login exists.
- Pointer clicks reach **Sign in** / **Sign in with Okta**; the Okta page
  loading spinner does not take those clicks.
- Touchpad: cage 0.2.1 never enables libinput tap-to-click (the libinput
  default is off). greetd starts cage with `LD_PRELOAD` of
  `libmetis-greeter-input.so`, which turns tap-to-click, tap-and-drag and
  disable-while-typing on when a touchpad appears. The helper is installed
  at `/usr/lib/metis/` (packages) or `/usr/local/lib/metis/` (from source)
  and is loaded only when the file is root-owned and not group- or
  other-writable. greetd reads `config.toml` once at daemon start, so
  `/etc/profile.d/metis-greeter-input.sh` also prepends the helper when
  `GREETD_SOCK` is set. That covers the next login screen after an upgrade
  without restarting greetd.
- Multi-monitor: card on the primary output, wallpaper on all.

### Web view hardening (WebKitGTK 6, `webkit6` crate)

- Created lazily only when an IdP method is chosen (local login never loads WebKit).
- **Ephemeral** `NetworkSession` (no disk cookies/cache); destroyed after each attempt.
- Navigation allow-list enforced in `decide-policy`: https only, on the
  issuer host, the approval / authorize URL's host and
  `idps.<name>.web_allowed_hosts` (validated DNS names, at most 16; port 443
  only, no userinfo). The greeter callback `com.metis.greeter:/callback` is
  intercepted and is not loaded. Anything else is blocked and logged. Only
  blocks the user caused (a click) show a note; background frames (Okta
  loads `login.okta.com/discovery/iframe.html`) are blocked quietly, which
  Okta tolerates.
- Deny: new windows/pop-ups, downloads, file chooser, print, fullscreen,
  context menu, developer extras, permission requests (geolocation, media
  capture, notifications), clipboard access, WebGL, WebRTC, encrypted media;
  responses whose MIME type WebKit can't display are refused.
- WebKitGTK 6 always runs web content in its bubblewrap sandbox; the greeter
  never sets `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS`.
- No JavaScript bridges, no `file://`. The only extra URI is the greeter
  callback above.
- TLS errors are fatal (no "proceed anyway").
- The web process is terminated when the panel closes (Cancel, **Use password
  instead**, success or failure).
- Passkeys/WebAuthn inside WebKitGTK may be unavailable; the QR/phone path is
  the supported fallback and the UI says so.

## Conversation protocol (`metis-auth`)

PAM only has four message styles (`PROMPT_ECHO_OFF`, `PROMPT_ECHO_ON`,
`TEXT_INFO`, `ERROR_MSG`), and greetd forwards them verbatim as
`auth_message { auth_message_type: secret | visible | info | error }`.
`pam_metis` encodes rich prompts as a single JSON line with a fixed prefix so a
Metis UI can render them and anything else (TTY, SSH) still gets readable text.

```text
METIS-AUTH/1 {"type":"select_method","methods":["local","yubikey","okta","entra"],"default":"okta"}
```

| `type` | PAM style | Payload | Greeter answer |
|---|---|---|---|
| `select_method` | `PROMPT_ECHO_ON` | `methods[]`, `default` | `{"method":"okta"}` |
| `username` | `PROMPT_ECHO_ON` | `hint`, `allowed_domains[]` | `{"username":"jane@acme.com"}` |
| `browser_sign_in` | `PROMPT_ECHO_ON` | `url`, `redirect_uri`, `expires_in`, `idp_label`, `login_hint` | `{"code":"…","state":"…"}` / `{"action":"device_flow"}` / `{"action":"cancel"}` |
| `device_flow` | `PROMPT_ECHO_ON` | `url`, `url_complete`, `code`, `expires_in`, `idp_label` | `{"action":"continue"}` / `{"action":"cancel"}` |
| `waiting` | `TEXT_INFO` | `message`, `seconds_left` | — |
| `touch_key` | `TEXT_INFO` | `message` | — |
| `secret` | `PROMPT_ECHO_OFF` | `label` (password / PIN / OTP) | raw secret (not JSON) |
| `banner` | `PROMPT_ECHO_ON` | `title`, `body` | `{"ack":true}` |
| `error` | `ERROR_MSG` | `code`, `message` | — |

Rules:

- The prefix is only emitted when the PAM stack opts in with the module
  argument `ui=metis` (set in `/etc/pam.d/metis-greeter` and `/etc/pam.d/metis`,
  whose callers are always Metis UIs). Stacks without it (`sshd`, `login`,
  `sudo`) get the plain-text form (URL, code, optional terminal QR), exactly
  like `pam_oidc_device`.
- Every JSON message has a hard size cap (8 KiB) and is parsed with
  `serde_json` into typed enums; unknown `type` → render `message` as text.
- Answers are typed too; anything that fails to parse is a cancel.
- Strings displayed to the user are sanitised (no control / ANSI sequences).
  Prompt labels are single-line (`sanitize_display`); plain info / error text
  keeps its line breaks (`sanitize_multiline`, 4096 characters) so a module's
  terminal QR code still renders.

The schema lives in `metis-protocol::auth_prompt` (`AuthPrompt`, `AuthAnswer`,
`decode` / `encode`, `sanitize_display`) so `pam_metis` (encode), `metis-auth`
and the greeter (decode) share one definition. `device_flow` and
`browser_sign_in` URLs must be `https`; `browser_sign_in.redirect_uri` must
be exactly `com.metis.greeter:/callback`. List fields are capped, and a rich
prompt sent with the wrong PAM style is refused. Fuzz target: `auth_prompt`
(`docs/FUZZING.md`).

`metis-auth` (landed) exposes a callback-driven API used by every caller:

```rust
pub enum Prompt { Secret { label }, Visible { label }, Metis(AuthPrompt) }
pub enum Info { Text(String), Error(String), Metis(AuthPrompt) }
pub trait AuthUi {
    fn on_prompt(&mut self, prompt: Prompt) -> Result<Zeroizing<String>, Cancelled>;
    fn on_info(&mut self, info: Info);
}
pub fn authenticate(service: &str, user: &str, ui: &mut dyn AuthUi, opts: AuthOptions)
    -> Result<AuthOutcome /* PAM_USER after auth */, AuthError>;
```

- `AuthOptions` defaults: `PAM_DISALLOW_NULL_AUTHTOK` and `pam_acct_mgmt`.
- The libpam FFI lives only in `metis-auth`'s `ffi` module. The conversation
  callback catches panics, frees and wipes partial answers, and returns
  `PAM_CONV_ERR` on any cancel. It never fakes success.
- Password-only callers (lock screen, Metis Remote, vault) use
  `pam_check` / `PasswordUi`: the password answers hidden prompts, the username
  answers visible ones, and `METIS-AUTH/1` prompts are cancelled because those
  callers cannot show them yet.

## `pam_metis` (Rust port of `pam_oidc_device`)

### Status: core sign-in (G3, first slice)

`pam-metis/` (`cdylib` + `rlib`) implements the core Okta/OIDC sign-in. The
rlib exposes `flow::authenticate`, the whole state machine behind small traits
(`Conversation`, `Host`, `Audit`, `HttpClient`), so it is tested end to end
with a scripted IdP and no libpam; `ffi.rs` is the only file with `unsafe`.

| Topic | Behaviour |
|---|---|
| Module arguments | `ui=metis` (rich `METIS-AUTH/1` prompts; default is plain PAM text), `config=PATH` (`/etc/metis/auth.json`), `links=PATH` (`/var/lib/metis/auth/users.json`), `idp=NAME` (`okta`), `debug`. Paths must be absolute. A bad value is `PAM_AUTHINFO_UNAVAIL`; unknown arguments are logged and ignored. |
| Files | `auth.json` and `users.json` must be regular files (no final symlink), owned by root (by the caller when not root: development and tests), not writable by group or others, at most 1 MiB. The config holds no secret, so world-readable (0644) is fine; use 0640 or 0600 if you prefer. Checked on the opened descriptor. A missing `users.json` is an empty table; an insecure or malformed one fails closed. |
| Return codes | Unusable config or links, bad arguments: `PAM_AUTHINFO_UNAVAIL`, silently, so a stack with a fallback keeps working. Every other failure, including an unknown user: `PAM_AUTH_ERR`. A panic: `PAM_SYSTEM_ERR`. `setcred` is `PAM_SUCCESS`; `acct_mgmt` and `close_session` are `PAM_IGNORE`. `open_session` writes a login ticket so `metis-secretsd` unlocks with no extra password prompt (see § Metis keyring after sign-in). |
| Pre-flight | Before any network call the typed name must be a valid local account (unknown names get a 2 s delay and the generic "Sign-in failed.", the same message a rejected sign-in gets) or an e-mail in `allowed_domains`. |
| Policy | Signature, `iss`, `aud`, `azp`, freshness (`require_fresh_auth`), MFA (`policy.require_mfa` or the IdP's `require_mfa`), and `allowed_groups` against `groups_claim` (default `groups`; Okta needs the `groups` scope and a groups claim on the authorization server, see `docs/OKTA_SETUP.md`). |
| Mapping | A link in `users.json` beats the claim rule. A typed local name becomes `expect_user`; a typed e-mail must equal the signed-in account's e-mail and sets `PAM_USER` to the mapped account. Claim-rule mapping never reaches accounts below UID 1000 (root, system users): those need an explicit link. The mapped account must exist locally. |
| Prompts | With `ui=metis` and an `authorization_endpoint`: one `browser_sign_in` prompt. The greeter returns the redirect `code`/`state`, or `{"action":"device_flow"}` for **Use another device**. Anything else cancels. Without `ui=metis`: device flow as one `TEXT_INFO` with URL, code and a terminal QR, then silent polling. Device-flow Metis UI is unchanged: `device_flow` then a `waiting` info per poll. |
| Audit | `pam_syslog` (`authpriv`, tagged with the PAM service): `sign-in succeeded user=… idp=… via=<link or claim_rule> mfa=…` and `sign-in failed user=… idp=… reason=<code>`. Never tokens, device codes, user codes or e-mail addresses (a typed e-mail is logged as `<idp-account>`). |
| Example stack | `/usr/share/metis/pam.d/metis-okta`: `auth required pam_metis.so ui=metis`, then the distro's account and session includes. **Not** installed to `/etc/pam.d`; `required`, never `sufficient`, so a failed Okta sign-in cannot fall through to a password. The multi-method jump stack below needs the method picker (G4). |
| Linking | `pam_metis::links::link_account` / `unlink_account`: atomic 0600 writes, idempotent, refuse to bind a `sub` that belongs to another account or to replace an existing account's identity. The Settings / polkit front end (G5) calls them. |

### What we port (behaviour, from upstream docs/tests)

- RFC 8628 device authorization request, `slow_down` / `authorization_pending`
  / `expired_token` / `access_denied` handling, monotonic-clock polling with
  backoff, `max_poll_seconds`.
- PKCE S256 (`use_pkce = auto|always|never`). `auto` (default) sends no PKCE
  on the device grant: RFC 8628 does not define it, discovery's
  `code_challenge_methods_supported` describes the auth-code flow, and Okta
  burns the device code if a verifier is sent. `always` is for IdPs known to
  bind PKCE to the device grant.
- Claim mapping: `claim_field`, `claim_regex` (required), capture group,
  case sensitivity.
- Pre-flight access control (reject unauthorized local accounts before
  contacting the IdP) — upstream `docs/access-control.md`.
- Group / role authorization.
- Fail-closed everywhere; config must be `root:root` 0600/0640 or load fails.
- Sanitised prompt output; optional terminal QR.
- syslog `LOG_AUTHPRIV` audit events; `debug`/`verbose` levels with the same
  PII warning.
- Upstream threat model (`docs/threat-model.md`) and test matrix
  (`docs/testing.md`) become our acceptance criteria.

### What we add

| Addition | Why |
|---|---|
| Local **JWKS signature verification** of the ID token (`iss`, `aud`, `azp`, `exp`/`nbf`/`iat`) in addition to UserInfo; the device flow has no `nonce`, so the token is bound to this attempt by the secret `device_code` held only in the module (plus a PKCE verifier where the IdP binds one), **and** `auth_time` must not predate the device-code request (rejects a reused IdP browser session; `require_fresh_auth`, default on) | Upstream delegates signatures to the UserInfo endpoint; we verify locally and cross-check `sub` |
| `amr` / `acr` policy (`require_mfa = true`) | Enforce that the IdP actually did MFA |
| Method dispatch (`select_method`) and PAM return codes for jump-based stacks | One PAM file serves Local / YubiKey / IdP |
| Email → local user mapping with `pam_set_item(PAM_USER)` | greetd re-reads the user after auth (`pam.get_user()` in greetd `worker.rs`), so the session starts as the mapped account |
| **Provisioning** on first login (create user, home, groups) via `useradd` with locked password, `admin_groups` → `wheel`/`sudo` | IdP users need local accounts; no NSS module in v1 |
| **Offline login** cache | Laptops without network |
| Metis JSON prompts | Greeter UI |
| Rate limiting per user/source | Lock-screen and Remote brute force |

### Engineering rules (exceptions to the workspace defaults)

- `crate-type = ["cdylib"]`; exports `pam_sm_authenticate`, `pam_sm_setcred`,
  `pam_sm_acct_mgmt`, `pam_sm_open_session`, `pam_sm_close_session`.
- **`unsafe` is allowed only in one `ffi` module** with `// SAFETY:` notes;
  everything else is safe Rust. Every exported function wraps its body in
  `std::panic::catch_unwind` and maps panics to `PAM_SYSTEM_ERR` (unwinding
  across FFI is UB).
- **No async runtime inside PAM.** PAM modules run inside other processes
  (greetd, our compositor, sshd); spawning tokio there is unsafe. Use a
  blocking HTTPS client (`ureq` + rustls with the aws-lc-rs provider) with
  explicit connect/read timeouts.
- **Shared OIDC core: `metis-oidc`** (landed). Discovery, the RFC 8628 device flow
  (optional PKCE), JWKS ID-token verification (asymmetric algorithms only) and
  identity mapping live in a blocking library with an `HttpClient` trait, so
  `pam_metis`, the greeter, Settings and `metis-oidc-probe` share one audited
  implementation. It uses `ureq` (not `reqwest`, whose blocking client spawns a
  tokio runtime) with rustls/aws-lc-rs and the system trust store. Verified
  against Okta: ID tokens carry `auth_time` and `amr` (`pwd`, `otp`,
  `okta_verify`, `mfa`). Okta accepts a PKCE challenge on the device request
  but, once the user approves, rejects the verifier on the token request
  (`invalid_request`) **and invalidates the device code** (next poll:
  `expired_token`). There is no safe retry, so `use_pkce: auto` never sends
  PKCE on the device grant. The secret device code, held only in the module,
  binds the token to this attempt.
- No global state that survives `pam_end`; per-handle data via
  `pam_set_data` with cleanup.
- Secrets (`client_secret`, device codes, tokens) in `zeroize::Zeroizing`.
- Minimal hand-written PAM FFI (same approach as today's `pam_auth.rs`); no
  GPL PAM binding crates. All deps must pass `cargo deny`.
- Fuzz the JSON prompt parser, config parser and claim mapping (`docs/FUZZING.md`).

### Example PAM stack (`/etc/pam.d/metis-greeter`, Ubuntu flavour)

```pam
# pam_metis decides the method and returns:
#   PAM_SUCCESS        IdP login verified           → done
#   PAM_IGNORE         local password chosen        → fall through to common-auth
#   PAM_AUTHINFO_UNAVAIL  YubiKey chosen            → jump to pam_u2f
auth  [success=done ignore=ignore authinfo_unavail=1 default=die]  pam_metis.so ui=metis
auth  [success=2 default=die]                                        pam_unix.so try_first_pass
auth  [success=1 default=die]                                        pam_u2f.so cue origin=pam://metis
auth  requisite                                                      pam_deny.so
auth  required                                                       pam_permit.so
account  required   pam_metis.so
account  include    common-account
session  include    common-session
-session optional   pam_metis.so ui=metis
```

### Metis keyring after sign-in

A Metis session uses `metis-secretsd`, not gnome-keyring. After password or
Okta sign-in, `session optional pam_metis.so` runs `metis-secrets-login`.
The helper writes a one-shot ticket under `$XDG_RUNTIME_DIR/metis/session-unlock`.
`metis-secretsd` unlocks with a machine-wrapped DEK in
`/var/lib/metis/auth/vault-dek/<user>`. There is no extra password field at
login or after login.

A password login also wraps that password under
`/var/lib/metis/auth/login-wrap.key` so a later IdP login can merge the old
password-wrapped vault. Existing GNOME login-keyring items are copied into
the Metis vault while that collection is unlocked. Disk encryption is what
keeps a stolen disk from opening the wrap.

The exact jump offsets are generated per flavour by `stage-fhs.sh`
(`PAM_FLAVOR=debian|arch|none`) and covered by a PAM-stack test using
`pamtester` in CI containers. **Never** use `sufficient` for `pam_metis`
(upstream's fail-closed warning applies).

### Sign-in modes and the stacks `metis-authctl` writes (landed, G4 admin slice)

Administrators pick one of three modes (Settings → Sign-in & Identity, or
`metis-authctl set-mode`). The mode lives in `auth.json` (`methods` +
`default_method`) and in `/etc/pam.d/metis-greeter`, which `metis-authctl`
renders from per-flavour templates and marks `# Managed by metis-authctl`.
YubiKey (`pam_u2f`) is not part of this slice.

| Mode | `auth.json` `methods` | `auth` lines (Debian flavour; Arch uses `auth include system-local-login`) |
|---|---|---|
| Local passwords | `["local"]` | `@include common-auth` |
| Local + IdP | `["local", "okta"]` | `auth [success=done ignore=ignore authinfo_unavail=ignore default=die] pam_metis.so ui=metis idp=okta` then `@include common-auth` |
| IdP only | `["okta"]` | `auth required pam_metis.so ui=metis idp=okta` |

- **Local + IdP is a jump stack, not `sufficient`.** `pam_metis` sends a
  `select_method` prompt. Picking the local password returns `PAM_IGNORE`
  (`ignore=ignore`) so the distro password stack decides; an unusable
  `auth.json` returns `PAM_AUTHINFO_UNAVAIL` and also falls back to the
  password stack, so a broken IdP config never locks people out. A failed or
  cancelled IdP sign-in is `default=die`: it ends the attempt instead of
  silently trying the password stack with no password. `sufficient` would
  turn any `pam_metis` error into "try the next module", which is exactly the
  fail-open upstream warns about.
- **IdP only** refuses to apply when nobody could sign in (no `claim_regex`
  and no linked account), unless the CLI caller passes `--confirm-no-local`.
  Settings never passes it; it also makes the administrator confirm a
  break-glass path (console / SSH admin) before enabling the mode.
- A legacy `auth.json` without `methods` means **IdP only with no picker**, in
  both `metis-config::auth` and `pam_metis`, so pre-existing test setups keep
  working.
- The greeter cannot write `/etc`, so it does not remember the last method:
  it preselects `default_method`. Per-user memory can come later from the
  greeter's own state directory.
- **NixOS:** the stack comes from `security.pam.services.metis-greeter`
  generated by `programs.metis.greeter.signIn.{mode,idp}`. `metis-authctl`
  only writes `auth.json` there and prints the matching Nix snippet.

### `metis-authctl` (privileged helper)

One small root CLI owns every sign-in write, so Settings, SSH sessions and
config management use the same code path:

- **Transactional apply:** plan → back up the current files to
  `/var/lib/metis/auth/backups/<stamp>/` (manifest + blobs, last 10 kept) →
  atomic writes (`auth.json`, then the PAM stack, then the greetd `service`
  line when asked) → restore everything on any failure. `rollback` first backs
  up the current state, so a rollback can itself be undone.
- **Refusals:** symlinked targets, `"managed": true` (unless `--force`), a
  hand-edited stack (unless `--force`), a missing `pam_metis.so` for IdP modes,
  and the IdP-only lockout above.
- **Polkit:** one `auth_admin` action per verb on `/usr/bin/metis-authctl`
  (`org.metis.auth.configure`, `.rollback`, `.list-links`, `.manage-links`,
  `.manage-links.unlink`). Self-link uses `org.metis.auth.link-self` /
  `.unlink-self` (`auth_self`) and `.my-link` (active session). Settings
  runs `pkexec metis-authctl … --json`;
  a successful `apply --json` returns the commit result (`backup`, `changed`).
  The UI itself never runs as root. After `link` or `unlink`, Settings updates
  the on-page list from that change instead of running `links` (a second
  `auth_admin` prompt). Test sign-in maps with that on-page list when it has
  already been loaded.
- **greetd:** `configure` only edits `[general] service` (opt-in), so greetd
  authenticates against `metis-greeter`. Packages never switch the display
  manager and never disable GDM/SDDM.
- **Login screen switch** (`metis-authctl login-screen`, polkit
  `org.metis.auth.login-screen`, Settings card): `status` detects greetd,
  `cage`, `metis-greeter`, whether greetd starts the greeter, the boot DM (the
  `display-manager.service` alias) and the remembered previous DM. `install`
  installs the missing distro packages (`apt-get` / `pacman`; refused on
  NixOS). `setup` writes `/etc/greetd/config.toml`
  (`systemd-cat` + cursor env + touchpad `LD_PRELOAD` + `cage -s --
  metis-greeter`, the distro's greeter user, `service = "metis-greeter"`,
  existing `vt` kept) plus
  `auth.json` and the stack through
  the same backup / rollback apply. `on` records the current DM in
  `/var/lib/metis/login-screen.json`, disables it and `enable --force`s
  greetd (rolled back if enabling fails); `off` reverses it and refuses when
  no previous DM is known. Debian's `/etc/X11/default-display-manager` is kept
  in step. The running DM is never stopped: the switch applies at the next
  boot, and the rescue path is `sudo metis-authctl login-screen off` from a
  TTY. Only an explicit admin action switches; packages still never do.
- **Test sign-in** (`metis-authctl test`, Settings button) runs the device
  flow as the calling user with the settings being edited, verifies the ID
  token exactly like `pam_metis` and reports the mapped account. It writes
  nothing.

## Users, provisioning and offline login

- **Mapping:** `claim_field` (default `email`) → regex → local username
  (`jane@acme.com` → `jane`), stored in `/var/lib/metis/auth/users.json`
  (root 0600): `{ "jane": { "idp": "okta", "sub": "...", "uid": 1001 } }`.
  The `sub` binding prevents a renamed IdP account from taking over an
  existing local user.
- **Self-link (existing accounts whose names don't follow the rule).** Example:
  local `drose` ↔ Okta `dr@example.com`, which no regex maps. In Settings →
  Users, **Link work or school account** runs the device flow as the logged-in
  user. A polkit-gated helper (`org.metis.auth.link-self`, allowed for the
  caller's own account; linking another account needs
  `org.metis.auth.manage-users`) verifies the ID token itself with
  `metis-oidc` and writes `{ "drose": { "idp": "okta", "sub": "00u…" } }` to
  `users.json`. Rules:
  - Links bind the IdP's `sub`, never an email typed by the user (emails are
    renamed and reused; a free-text field would let one user claim another's
    identity).
  - A link beats the claim rule. A local account linked to one `sub` can't be
    reached by a different IdP account through the regex.
  - One `sub` maps to one local account per IdP. At the greeter the user can
    type either the local name or the IdP email; after sign-in, a token whose
    `sub` doesn't match the selected account is rejected ("signed in as
    dr@… but this sign-in was for derrick").
  - Policy flag `allow_self_link` (default `true`; managed fleets set `false`
    so only admins bind accounts). Settings shows the linked email and last
    online sign-in, with **Unlink**.
- **Provisioning (session phase):** if the user does not exist and
  `provisioning.create_users = true`, create it with a locked password,
  `/home/<user>` from `/etc/skel`, groups from `provisioning.default_groups`;
  members of `admin_groups` get `sudo` (Ubuntu) / `wheel` (Arch). Removing a
  user from the admin group in the IdP removes local admin on next login.
- **Offline login:** after a successful online login, the user sets (or the
  policy requires) a **local PIN**. We store an Argon2id verifier plus
  `last_online_at`. Offline login accepts the PIN until
  `offline.max_days` (default 7) after the last online verification; then an
  online login is required. Wrong-PIN lockout with exponential backoff.
- **Deprovisioning:** `account` phase rejects users whose cached record is
  marked disabled; Settings can remove IdP users. No automatic home deletion.

## Secrets vault for passwordless users

The greetd session vault is unlocked by a machine-wrapped DEK, so password
and Okta logins both open it with no extra prompt. See
[`secret-service-provider.md`](secret-service-provider.md). Offline PIN
unlock, if added later, can hand the same ticket path a PIN-derived wrap.
TPM2-sealed DEK (bound to PCRs + user) remains a later alternative wrap.

## Lock screen, Metis Remote and secretsd parity

- Replace the three password-only `pam_check` implementations
  (`metis-rudp-host/src/pam_auth.rs`, `metis-secretsd/src/pam_auth.rs`, and the
  compositor lock via the host lib) with `metis-auth`. **Done (G1):** all three
  call `metis_auth::pam_check` with unchanged behaviour; the interactive
  prompts below are still to do.
- **Lock screen** (`metis-compositor/src/lock.rs`): render the same prompts
  (method picker limited to the session user's methods, IdP panel via a small
  out-of-process helper so WebKit never loads in the compositor).
- **Metis Remote:** extend the RUDP control messages with an auth-challenge
  exchange carrying `METIS-AUTH/1` prompts. This is a client-contract change:
  update `docs/RUDP_CLIENT.md` and note it in `CHANGELOG.md`.
- PAM service names: `metis-greeter` (login), `metis` (lock/Remote, existing).

## Configuration (`/etc/metis/auth.json`)

System-wide and root-owned (unlike user config under `~/.config/metis/`).
Loaded by `metis-config::auth` (shared by greeter, Settings, `pam_metis`).
Migrations must converge (no rewrite on second load), writes are atomic.

```json
{
  "version": 1,
  "methods": ["local", "yubikey", "okta"],
  "default_method": "okta",
  "policy": {
    "local_login": "always",
    "require_banner_ack": true,
    "require_mfa": true,
    "max_attempts": 5,
    "lockout_seconds": 60
  },
  "branding": {
    "org_name": "Acme Corp",
    "logo": "/etc/metis/branding/logo.svg",
    "banner_title": "Authorized use only",
    "banner_body": "…"
  },
  "idps": {
    "okta": {
      "label": "Okta",
      "icon": "/usr/share/icons/acme/okta.svg",
      "issuer": "https://acme.okta.com/oauth2/default",
      "client_id": "0oa…",
      "client_secret_file": null,
      "scopes": ["openid", "profile", "email", "groups", "offline_access"],
      "use_pkce": "auto",
      "claim_field": "email",
      "claim_regex": "^([a-z0-9._-]+)@acme\\.com$",
      "allowed_domains": ["acme.com"],
      "allowed_groups": ["metis-users"],
      "admin_groups": ["metis-admins"],
      "web_allowed_hosts": ["acme.okta.com", "login.okta.com"],
      "max_poll_seconds": 300
    },
    "entra": { "mode": "himmelblau" }
  },
  "provisioning": { "create_users": true, "default_groups": ["audio", "video"] },
  "offline": { "enabled": true, "max_days": 7, "pin_min_length": 6 }
}
```

Endpoints come from OIDC discovery (`issuer/.well-known/openid-configuration`),
cached under `/var/cache/metis/auth/` with a TTL; explicit endpoint overrides
are allowed for providers without discovery.

## Settings: **Work or school account**

- **Landed (G4 admin slice):** Settings → System → **Sign-in & Identity**
  shows whether the login screen follows `auth.json` (greetd hook-up, stack
  drift, NixOS / managed read-only state with the Nix snippet), the three
  mode cards with the IdP-only break-glass confirmation, the IdP form (Okta /
  generic OIDC preset, issuer, client ID, domain and group chips, require MFA,
  username pattern under Advanced) validated live with the helper's own
  rules, **Test sign-in** (QR, code, countdown, result), linked accounts, and
  Apply with a summary plus Undo.
- Writes go through `pkexec metis-authctl` (see above), not the
  `metis-remote` helper: the sign-in files need transactional backups and a
  CLI that works over SSH, which `metis-remote`'s per-call verbs don't give.
  Settings never writes `/etc` directly.
- Later (G5): branding, banner, offline policy, provisioning, Entra.
- Shows enrolled IdP users, last online sign-in, admin status; can revoke
  offline access.
- Settings → Users: **Work or school account** links the signed-in user
  (see *Self-link* above). The card shows the provider, local account,
  identity subject, and whether the login screen can use that link;
  **Unlink** sits on the same row. Settings runs the device flow, then
  `pkexec metis-authctl link-self --stdin` with the ID token. The helper
  re-verifies the token, takes the local username from `PKEXEC_UID`, and
  writes `users.json`. PolicyKit uses `auth_self` for `link-self` /
  `unlink-self`; `my-link` is allowed for the active session.
- Managed deployments can ship `auth.json` via config management and set
  `"managed": true` to make the page read-only.

## Packaging

| Item | Ubuntu `.deb` | Arch PKGBUILD(s) | NixOS module |
|---|---|---|---|
| greetd / cage | `Recommends: greetd, cage` (Settings can still install them) | `optdepends` | host config (`services.greetd`); the package ships `metis-greeter` |
| `metis-greeter` binary | `/usr/bin` (in `metis-desktop`) | `/usr/bin` (in `metis-desktop`) | package output |
| `pam_metis.so` | `/usr/lib/x86_64-linux-gnu/security/` | `/usr/lib/security/` | `security.pam.services.metis-greeter` text |
| `/etc/pam.d/metis-greeter` | `PAM_FLAVOR=debian` | `PAM_FLAVOR=arch` | generated |
| `/etc/greetd/config.toml` | shipped as example; **not** auto-enabled over an existing DM | same | module option |
| `greeter` user + polkit rule for power actions | greetd package + `/usr/share/polkit-1/rules.d/49-metis-greeter.rules` | same | module |
| WebKitGTK 6 | `libwebkitgtk-6.0-4` | `webkitgtk-6.0` | `webkitgtk_6_0` |
| `pam_u2f`, Himmelblau | `Recommends` / `Suggests` | `optdepends` | options |

- Switching display managers stays an explicit admin action
  (`metis-authctl login-screen on` / the Settings **Metis login screen**
  toggle with polkit, or `systemctl enable greetd` by hand). Packages never
  disable GDM/SDDM.
- Keep `scripts/check-arch-pkgbuilds.sh` in sync for new binaries/deps.
- Update `.cursorrules` (crate list, config inventory incl. `/etc/metis/auth.json`),
  `docs/PACKAGING.md`, `docs/ARCH.md`, `docs/USER_GUIDE.md`, `README.md`.

## Security requirements

1. **Break-glass:** a local admin password login on the console must always
   remain possible unless explicitly disabled by policy; document recovery.
2. **Fail closed** in `pam_metis` for every error path; tests prove it.
3. **Privilege separation:** greeter and web view run as `greeter`; only
   `pam_metis` (root, inside greetd) talks to the token endpoint.
4. **Device-code phishing:** codes originate locally, the prompt never shows a
   host name (upstream rationale), the IdP app name identifies "Metis on
   <device>", and `max_poll_seconds` is short (default 300).
5. **Token validation:** signature (JWKS), `iss`, `aud`, `azp`, time claims with
   small skew, `sub` stable binding, `amr` for MFA when required, group policy.
6. **Rate limiting & lockout** per user and per Remote source, shared with the
   existing RUDP auth guard.
7. **Audit:** `LOG_AUTHPRIV` events for method chosen, IdP, mapped user,
   success/failure reason (no tokens/PII beyond username at `info`).
8. **Memory hygiene:** zeroise secrets; no secrets in logs, env or argv.
9. **Supply chain:** `cargo deny` clean; WebKitGTK from distro; SBOM entry.
10. **External review** of `pam_metis` and the PAM stacks before the first
    release that enables IdP login.

## Licensing and attribution

- `pam_metis` is a port of `pam_oidc_device`, © 2026 The Board of Trustees of
  the University of Illinois, MIT. Keep their copyright + licence text in
  `pam-metis/THIRD_PARTY_NOTICES.md` and the installed package licence dir, and
  credit the port in the crate README and module doc comment.
- ReGreet (GPL-3.0) and greetd (GPL-3.0): no code copied; greetd is a runtime
  dependency over IPC only.
- Himmelblau (if packaged/configured): separate system component, not linked.

## Phases (mirrors `TODO.md` Phase 27)

| Phase | Deliverable | Rough effort |
|---|---|---|
| **G0 — Spikes** | greetd + `cage` + throwaway greeter in the Arch VM; WebKitGTK 6 sandbox + allow-list; port feasibility read of `pam_oidc_device` source/tests; Okta dev tenant device flow | 3–4 days |
| **G1 — `metis-auth`** | Conversation engine + JSON schema; migrate lock screen, RUDP host, secretsd off `pam_check` (password-only behaviour unchanged) | 1 week |
| **G2 — `metis-greeter` (local)** | greetd protocol, compositor `--greeter` mode, UI (users, password, power, a11y, i18n, theming), packaging on all three distros | 2–3 weeks |
| **G3 — `pam_metis` core** | Rust port: device flow, PKCE, claim mapping, access control, fail-closed, syslog, terminal fallback; upstream test matrix | 2–3 weeks |
| **G4 — IdP UX** | Method picker, slide-out web view + QR, Okta + generic OIDC end to end, `auth.json`, YubiKey via `pam_u2f` | 2 weeks |
| **G5 — Accounts** | Provisioning, admin groups, offline PIN, keyring auto-unlock, Settings page + polkit actions | 2–3 weeks |
| **G6 — Parity & Entra** | Lock screen + Metis Remote prompts (RUDP contract), Entra device flow + Himmelblau mode | 2 weeks |
| **G7 — Hardening & release** | Fuzzing, PAM-stack CI tests, external review, docs, rollout guide | 1–2 weeks |

## Open questions

- Greeter host: `metis-compositor --greeter` (consistent look, more work) vs
  `cage` (fast to ship). Plan: `cage` in G2 behind a flag, compositor mode
  before G4. **Started with `cage`:** the G2 skeleton (`metis-greeter`,
  `metis-protocol::greetd`) runs as `cage -s -- metis-greeter`
  (`assets/greetd/config.toml.example`). It has a `--demo` mode with an
  in-process fake greetd so the UI can be iterated on without touching the
  host's display manager; real greetd testing stays in a VM
  (`docs/ARCH.md` § Greeter (preview)). The greeter asks for fullscreen
  after the window is mapped: cage 0.2.1 on Ubuntu 26.04 aborts
  (`surface->initialized`) if a client requests fullscreen before that.
- **Decided 2026-12-26:** `metis-greeter` ships in the `metis-desktop` package
  so Settings can find `/usr/bin/metis-greeter`. greetd and cage stay
  Recommends / optdepends; packages never switch the display manager, so
  desktop-only installs keep GDM/SDDM.
- NSS module for IdP users (no pre-created accounts) — defer; revisit if
  provisioning proves too limited.
- WebAuthn/passkeys inside WebKitGTK 6 on the floor distros — measure in G0.
- Okta FastPass has no Linux desktop client; document push/OTP/WebAuthn-on-phone.
- Contribute generic improvements (machine-readable prompt mode) back to
  `pam_oidc_device` upstream even though we port.

## Alternatives considered

| Option | Why not |
|---|---|
| Write a display manager | Root-level PAM/logind/VT code; years of hardening already in greetd |
| Fork greetd | GPL fork to maintain; nothing we need requires changing it |
| Fork ReGreet | GPL, Relm4 + older GTK feature level, would be rewritten anyway |
| GDM + authd | Rich IdP UI exists, but GNOME Shell weight, no Metis branding, GDM-private protocol |
| SDDM / LightDM | Plain-text MFA prompts; QML / maintenance-mode trade-offs |
| Package `pam_oidc_device` (C) as-is | Fast, but root C code with a small community; can't add provisioning, local JWKS, offline, JSON prompts cleanly |
| Device flow as the greeter default | Okta labels it "Activate a device" on every login and cannot send `login_hint`; kept as TTY and **Use another device** |
| ROPC / password grant | Bypasses MFA; deprecated by IdPs |
