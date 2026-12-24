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
[`docs/OKTA_SETUP.md`](../OKTA_SETUP.md) (Okta app + policies, verified device flow)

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
   C), extended with Metis features. It runs the **OAuth 2.0 Device
   Authorization Grant** (RFC 8628) against Okta / Entra / any OIDC provider,
   plus method selection, user provisioning, and offline login.
4. **The slide-out web view only opens the IdP's approval page**
   (`verification_uri_complete`). The PAM module (root) polls the token
   endpoint and validates the result. The greeter never sees tokens, codes
   for redemption, or client secrets, so a compromised greeter or web view
   cannot sign anyone in. A QR code of the same URL is shown alongside, so the
   user can approve on a phone instead.
5. **One conversation engine** (`metis-auth` crate) replaces the three
   password-only `pam_check` copies, so the greeter, lock screen, Metis Remote
   and `metis-secretsd` all speak the same interactive protocol.

### Why the device flow (not authorization-code capture in the web view)

| | Device flow + web view (chosen) | Auth-code + PKCE captured by web view |
|---|---|---|
| Who talks to the token endpoint | `pam_metis` (root) | `pam_metis` (root), but the greeter relays the code |
| What the greeter/web view holds | Nothing secret | A redeemable code (safe only with PKCE verifier kept in root) |
| Redirect interception in WebKit | Not needed | Required (loopback / custom scheme) |
| Phone approval fallback | Free (QR of the same URL) | Separate flow |
| Prior art to port | `pam_oidc_device` | None suitable |
| Weakness | Device-code phishing; some Entra tenants block the flow | More moving parts in the greeter |

Entra tenants that block device-code flow via Conditional Access, or require
**compliant / registered devices**, are served by **Himmelblau** instead (see
[Entra](#microsoft-entra-id)).

## Goals and non-goals

**Goals**

- Fast cold start (local login must not wait on network or WebKit).
- Metis look: wallpaper, clock, theme tokens (light/dark), i18n, accessibility.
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
       │ HTTPS (rustls): device auth, token poll, JWKS, userinfo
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
| `pam_metis` | new crate `pam-metis/` (`cdylib`, `pam_metis.so`) | root (inside greetd / compositor / host) | Method dispatch, device flow, token/claim validation, user mapping/provisioning, offline cache |
| `auth.json` | `/etc/metis/auth.json` + `metis-config::auth` | root-owned, world-readable minus secrets | Enabled methods, IdP settings, policy, branding |
| Secrets | `/etc/metis/auth.d/<idp>.secret` (0600) | root | Optional `client_secret` for confidential clients |
| Settings page | `metis-settings` → **Work or school account** | user + polkit | Enrol IdPs, write `auth.json` through `metis-remote` |

## Sign-in methods

| Method | PAM path | Greeter UI | Notes |
|---|---|---|---|
| Local | `pam_metis` returns "use local" → `pam_unix` (`system-auth` / `common-auth`) | Password field | Always available as break-glass unless policy disables it per user group |
| YubiKey | `pam_metis` → `pam_u2f` (FIDO2) | "Touch your security key" animation; PIN prompt if the key asks | Optional second factor after password, or passwordless; enrol in Settings → Users |
| Okta | `pam_metis` device flow | Email → slide-out web view + QR, countdown, waiting state | Okta app: **Native**, grant types *Device Authorization* (+ refresh); PKCE |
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
3. **Method picker** — segmented control: *Local · YubiKey · Okta · Entra*,
   only enabled methods; default from `auth.json` and last-used per user.
4. **Username** — for IdP methods, an email field with domain hint
   (`login_hint`), validated against `allowed_domains` before any network call.
5. **IdP panel** — slides out from the login card (GTK `Revealer`, 250 ms,
   respects reduced-motion). Contains:
   - WebKitGTK 6 web view at `verification_uri_complete` (code prefilled),
   - a QR code of the same URL ("or scan with your phone"),
   - the user code in large monospace text, the countdown, and a Cancel button.
6. **Waiting / success / failure** — spinner while polling; inline errors
   (denied, expired, wrong account, offline) with **Try again** and **Use local
   sign-in** (if allowed).
7. **Session start** — greeter sends `start_session(["metis-session"])` with
   locale / keyboard layout env; fades out.

Other requirements:

- Theme tokens from `metis-config` (`themes/light.json` / `dark.json`, system
  default from `/etc/metis/greeter.json`); white text on accent fills.
- `metis-i18n` with the system locale; keyboard layout switcher.
- Accessibility: screen reader (AT-SPI in the greeter session), high contrast,
  large text, on-screen keyboard toggle.
- Power menu: suspend / reboot / power off via logind (greetd's greeter user
  needs the polkit rule shipped by the package).
- Network: Wi-Fi picker (NetworkManager D-Bus) and a clear **Offline** state
  that hides IdP methods without a cached login.
- Multi-monitor: card on the primary output, wallpaper on all.

### Web view hardening (WebKitGTK 6, `webkit6` crate)

- Created lazily only when an IdP method is chosen (local login never loads WebKit).
- **Ephemeral** `NetworkSession` (no disk cookies/cache); destroyed after each attempt.
- Navigation allow-list from `auth.json` (`idp.web_allowed_hosts`) enforced in
  `decide-policy`; anything else is blocked and logged.
- Deny: new windows/pop-ups, downloads, file chooser, print, context menu,
  developer extras, geolocation, notifications, media capture, clipboard read.
- WebKit's bubblewrap sandbox enabled (fail closed if unavailable).
- No custom URI schemes, no JavaScript bridges, no `file://`.
- TLS errors are fatal (no "proceed anyway").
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
and the greeter (decode) share one definition. `device_flow` URLs must be
`https`, list fields are capped, and a rich prompt sent with the wrong PAM
style is refused. Fuzz target: `auth_prompt` (`docs/FUZZING.md`).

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
| Return codes | Unusable config or links, bad arguments: `PAM_AUTHINFO_UNAVAIL`, silently, so a stack with a fallback keeps working. Every other failure, including an unknown user: `PAM_AUTH_ERR`. A panic: `PAM_SYSTEM_ERR`. `setcred` is `PAM_SUCCESS`; `acct_mgmt` and the session hooks are `PAM_IGNORE` (provisioning and keyring hand-off are G5). |
| Pre-flight | Before any network call the typed name must be a valid local account (unknown names get a 2 s delay and the generic "Sign-in failed.", the same message a rejected sign-in gets) or an e-mail in `allowed_domains`. |
| Policy | Signature, `iss`, `aud`, `azp`, freshness (`require_fresh_auth`), MFA (`policy.require_mfa` or the IdP's `require_mfa`), and `allowed_groups` against `groups_claim` (default `groups`; Okta needs the `groups` scope and a groups claim on the authorization server, see `docs/OKTA_SETUP.md`). |
| Mapping | A link in `users.json` beats the claim rule. A typed local name becomes `expect_user`; a typed e-mail must equal the signed-in account's e-mail and sets `PAM_USER` to the mapped account. Claim-rule mapping never reaches accounts below UID 1000 (root, system users): those need an explicit link. The mapped account must exist locally. |
| Prompts | With `ui=metis`: one `device_flow` prompt (the answer must be `{"action":"continue"}`; anything else cancels), then a `waiting` info per poll interval; each is a round trip, so a UI that went away cancels the poll. Without it: one `TEXT_INFO` with URL, code and a terminal QR, then silent polling. |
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
session  optional   pam_metis.so          # provisioning, offline cache refresh
session  include    common-session
```

The exact jump offsets are generated per flavour by `stage-fhs.sh`
(`PAM_FLAVOR=debian|arch|none`) and covered by a PAM-stack test using
`pamtester` in CI containers. **Never** use `sufficient` for `pam_metis`
(upstream's fail-closed warning applies).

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

`metis-secretsd` wraps the vault DEK with Argon2id(login password). IdP users
may never type a local password, so:

1. **v1:** the vault is wrapped with the **offline PIN** (same verifier flow);
   `pam_metis` session phase hands the PIN to `metis-secretsd` over the user's
   private socket (`$XDG_RUNTIME_DIR/metis/secrets-unlock.sock`, peer-cred
   checked, one-shot, zeroised) so the "Unlock Metis keyring" prompt
   disappears at login. Local-password users get the same auto-unlock using
   their password.
2. **Later:** TPM2-sealed DEK (bound to PCRs + user) as an alternative wrap.

This also delivers the long-requested **keyring auto-unlock** for normal
local logins, independent of IdPs.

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

- New page in `metis-settings`: add/remove IdP (Okta / Entra / generic OIDC),
  **Test sign-in** (runs the device flow as the current user without changing
  anything), method toggles, branding, banner, offline policy.
- Writes go through the polkit-gated `metis-remote` helper (new actions
  `org.metis.auth.configure`, `org.metis.auth.manage-users`) — Settings never
  writes `/etc` directly.
- Shows enrolled IdP users, last online sign-in, admin status; can revoke
  offline access.
- Settings → Users: per-user **Link work or school account** (see
  *Self-link* above).
- Managed deployments can ship `auth.json` via config management and set
  `"managed": true` to make the page read-only.

## Packaging

| Item | Ubuntu `.deb` | Arch PKGBUILD(s) | NixOS module |
|---|---|---|---|
| greetd | `Depends: greetd` (or `Recommends`, see open questions) | `depends=(greetd)` | `services.greetd.enable` via `programs.metis.greeter.enable` |
| `metis-greeter` binary | `/usr/bin` | `/usr/bin` | package output |
| `pam_metis.so` | `/usr/lib/x86_64-linux-gnu/security/` | `/usr/lib/security/` | `security.pam.services.metis-greeter` text |
| `/etc/pam.d/metis-greeter` | `PAM_FLAVOR=debian` | `PAM_FLAVOR=arch` | generated |
| `/etc/greetd/config.toml` | shipped as example; **not** auto-enabled over an existing DM | same | module option |
| `greeter` user + polkit rule for power actions | postinst | `.install` / sysusers.d | module |
| WebKitGTK 6 | `libwebkitgtk-6.0-4` | `webkitgtk-6.0` | `webkitgtk_6_0` |
| `pam_u2f`, Himmelblau | `Recommends` / `Suggests` | `optdepends` | options |

- Switching display managers stays an explicit admin action
  (`systemctl enable greetd` / Settings button with polkit). Packages never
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
  (`docs/ARCH.md` § Greeter (preview)).
- `Depends` vs `Recommends` on greetd for the desktop package, or a separate
  `metis-greeter` package (preferred: separate package so desktop-only installs
  keep GDM/SDDM).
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
| Auth-code + PKCE captured in the web view | More greeter attack surface for no UX gain over device flow + web view |
| ROPC / password grant | Bypasses MFA; deprecated by IdPs |
