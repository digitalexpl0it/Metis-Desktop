# Okta setup for Metis sign-in

How to configure an Okta org so Metis can sign users in. The login screen
uses the OAuth 2.0 **authorization-code grant with PKCE**: pick the local
account, Okta opens with that account's email, and Okta asks for whatever
the app sign-in policy requires (password + Okta Verify, or passwordless
push). `pam_metis` verifies the returned ID token. The device-code grant
stays available for TTY login, Settings **Test sign-in**, and **Use another
device**.

> **Status:** preview. The Okta side below is tested end to end with `curl`
> and `metis-oidc-probe`. `pam_metis`, the login screen's method picker and
> code panel, and Settings → **Sign-in & Identity** (or `metis-authctl`) turn
> it on for the Metis login screen (§8). Provisioning, offline PIN and Entra
> are still to come; see
> [`decisions/enterprise-login.md`](decisions/enterprise-login.md) and
> `TODO.md` Phase 27.

Placeholders used below:

| Placeholder | Example | Where to find it |
| --- | --- | --- |
| `<okta-domain>` | `acme.okta.com` | Admin console URL **without** `-admin` |
| `<client-id>` | `0oa1abc…` | App → **General** → Client Credentials |

The client ID and domain are not secrets, but keep real tenant values out of
the repository (put them in `/etc/metis/auth.json` on the machine).

---

## 1. Create the app integration

**Applications → Applications → Create App Integration**

1. Sign-in method: **OIDC – OpenID Connect**.
2. Application type: **Native Application**. Next.
3. Fill in:

| Field | Value |
| --- | --- |
| App integration name | `Metis Desktop sign-in` |
| Client definition | **Use Okta-generated client ID** |
| Proof of possession (DPoP) | Off (may be enabled later as hardening) |
| Grant type → Core grants | **Authorization Code** (forced on for native apps), **Refresh Token**, **Device Authorization** |
| Grant type → Advanced | **All off.** Never enable **Resource Owner Password** (sends the password to Okta and skips MFA) or the Okta direct-auth grants (OTP / OOB / MFA OTP / MFA OOB) |
| Sign-in redirect URIs | `com.metis.greeter:/callback` (exact; remove the wizard default). Wildcards off |
| Sign-out redirect URIs | Empty |
| Assignments | Your users or a group (see §2) |

4. Save, then on the app's **General** tab → **Client Credentials** check:
   - **Client authentication: None** (public client — a desktop can't keep a
     secret).
   - **Require PKCE** ticked. This applies only to the browser auth-code
     flow; Okta does not apply PKCE to the device grant, so Metis omits it
     there (see Troubleshooting).
5. Copy the **Client ID**.

## 2. Assign users

**Applications → Metis Desktop sign-in → Assignments → Assign**

- **Assign to People** for a test user, or **Assign to Groups** (e.g. a
  `metis-users` group, or **Everyone** in a dev org).
- Every Okta account that should log in to a Metis machine must be assigned.
  Unassigned users fail at activation with "Device not activated … internal
  error" (System Log reason `user_not_assigned`).

## 3. Authorization server access policy

**Security → API → Authorization Servers → `default` → Access Policies**

The `default` custom authorization server issues the tokens (issuer
`https://<okta-domain>/oauth2/default`).

1. **Add New Access Policy**
   - Name: `Metis Greeter Auth`
   - Description: `used by metis greeter`
   - Assign to: **The following clients → Metis Desktop sign-in** (not *All
     clients* — least privilege).
2. **Add rule** in that policy:

| Field | Value |
| --- | --- |
| Rule name | `Device flow` |
| Grant type is | **Authorization Code**, **Device Authorization**. Everything else off |
| User is | **Any user assigned the app** |
| Scopes requested | **The following scopes:** `openid`, `profile`, `email`, `offline_access` |
| Inline hook | None |
| Access token lifetime | **15 minutes** (only used during login) |
| Refresh token lifetime | 90 days, expires if unused for 7 days (revisit with offline login) |

3. Check the rule shows **Active**.

## 4. App sign-in policy (require MFA)

**Security → Authentication Policies → App sign-in policies → Create policy**

1. Name `Metis Desktop`, description
   `Desktop login via greeter. MFA required on every sign-in.`
2. **Add rule** `Require MFA`:

| Field | Value |
| --- | --- |
| User type / group / user / device / platform / risk | Any (tighten later as needed) |
| Access is | **Allowed after successful authentication** |
| User must authenticate with | **Password + Another factor**, or **Any 2 factor types** / **Passwordless** so Okta Verify push (number matching + biometrics) is enough. Metis does not send the login-card password to Okta; Okta's own page follows this rule |
| Possession factor constraints | Off for now; **Phishing resistant** when testing YubiKey / FIDO2 |
| Authentication methods | Allow any method that can be used to meet the requirement |
| Re-authentication frequency | **Every time user signs in to resource** |

   Re-authentication on every sign-in matters: without it an existing Okta
   browser session could approve a desktop login without MFA.
3. Set the **Catch-all Rule** to **Denied** if Okta allows editing it.
4. **Applications** tab → **Add app** → **Metis Desktop sign-in**.
5. Make sure test users have a second factor enrolled (Okta Verify push is
   easiest: user dashboard → **Settings → Security Methods**).

## 5. Verify with curl

Discovery (public, read-only):

```bash
curl -s https://<okta-domain>/oauth2/default/.well-known/openid-configuration
```

Check `issuer`, `device_authorization_endpoint`, `token_endpoint`, `jwks_uri`,
and that `grant_types_supported` contains
`urn:ietf:params:oauth:grant-type:device_code`.

Start a device flow:

```bash
D=<okta-domain>
C=<client-id>
curl -s "https://$D/oauth2/default/v1/device/authorize" \
  -d "client_id=$C" -d "scope=openid profile email offline_access"
```

The response has `device_code`, `user_code`, `verification_uri`,
`verification_uri_complete`, `expires_in` (600 s) and `interval` (5 s).

1. Poll before approving — expect `authorization_pending`. Paste the real
   code from the response (don't type `<…>` placeholders into bash):

   ```bash
   curl -s "https://$D/oauth2/default/v1/token" -d "client_id=$C" -d "grant_type=urn:ietf:params:oauth:grant-type:device_code" -d "device_code=PASTE_DEVICE_CODE"
   ```

2. Open `verification_uri_complete` in a **private window**, sign in as the
   intended user, complete MFA, approve. The page shows **Device activated**
   and the account it used.
3. Poll again — expect `token_type`, `expires_in: 900`, `access_token`,
   `id_token`, `refresh_token`, `scope`.

Responses worth seeing once (they become `pam_metis` test fixtures):

| Response | How to trigger |
| --- | --- |
| `authorization_pending` | Poll before approving |
| `slow_down` | Poll faster than `interval` |
| `access_denied` | Not seen on Okta: the activation page has no Deny button, and a refused sign-in (user not assigned, policy denial, tab closed) keeps answering `authorization_pending` until `expired_token`. Other IdPs (Entra) do send it |
| `expired_token` | Wait past `expires_in` |
| `invalid_grant` | Reuse a device code that already returned tokens |

### What the ID token contains

Decode the middle part of `id_token` (base64url JSON) locally — never in an
online decoder. Expected claims:

| Claim | Meaning for Metis |
| --- | --- |
| `iss` | Must equal `https://<okta-domain>/oauth2/default` |
| `aud` | Must equal `<client-id>` |
| `sub` | Stable Okta user ID — the key Metis binds to a local account |
| `preferred_username`, `email` | Matched against the username typed at the greeter; display only |
| `name` | Display name |
| `amr` | Methods used, e.g. `pwd`, `otp`, `okta_verify`, `mfa`; Metis can require `mfa` |
| `auth_time`, `iat`, `exp` | Freshness checks (reject stale sessions) |
| Header `kid`, `alg: RS256` | Signature verified against `jwks_uri` |

Only the **ID token** is used for login. The access token's audience is
`api://default`, not the app, so Metis never trusts it for identity.

### Clean up test tokens

Revoke the refresh token after manual tests (it is valid for 90 days):

```bash
curl -s -X POST "https://$D/oauth2/default/v1/revoke" -d "client_id=$C" -d "token_type_hint=refresh_token" -d "token=PASTE_REFRESH_TOKEN"
```

Empty output means success. Don't paste token responses into chats, issues or
logs; access and ID tokens expire within the hour on their own.

## 6. Verify with metis-oidc-probe

`metis-oidc-probe` runs the same flow as the curl steps, but checks the token
exactly as `pam_metis` will: signature against the JWKS, `iss`, `aud`, `azp`,
expiry, `auth_time` after the code was requested, optional MFA, and the
mapping to a local account. It never prints tokens.

```bash
cd metis-os-workspace
cargo run -p metis-oidc --bin metis-oidc-probe -- \
  --issuer https://<okta-domain>/oauth2/default \
  --client-id <client-id> \
  --require-mfa --expect-user <local-user>
```

It prints the activation URL, the user code and a QR code, then counts down
while it polls. Approve in a private window. Typical result:

```text
Verified   signature RS256 (key geMQ…), issuer, audience, expiry
Subject    00u…
Account    jane@example.com (Jane Example)
MFA        yes (amr: swk, mfa, otp, pwd, okta_verify)
Signed in  12s after the code was requested
Local user jane (via ClaimRule)
RESULT     OK
```

Useful options:

| Option | Use |
| --- | --- |
| `--config /etc/metis/auth.json --idp okta` | Read issuer, client, scopes and mapping from the Metis config instead of flags |
| `--claim-regex '^([a-z0-9._-]+)@example\.com$'` / `--allowed-domain example.com` | Try a mapping rule |
| `--links users.json` | Try a self-link table (`{"drose":{"idp":"okta","sub":"00u…"}}`) |
| `--allow-stale-session` | Accept a reused IdP session (diagnostics only) |
| `--json` | Machine-readable summary on stdout |
| `--save-fixtures DIR` | Save redacted responses (tokens, codes, tenant host, client ID and personal claims removed). Review before committing |

Exit codes: `0` verified, `2` denied / expired / cancelled, `3` token or
account check failed (for example the approving Okta account doesn't map to
`--expect-user`), `1` any other error.

## 7. Configure Metis

The tenant goes in `/etc/metis/auth.json`. `pam_metis` refuses the file unless
it is a regular file (not a symlink) owned by root and not writable by group or
others (`sudo chown root:root` and `chmod 640`). A missing or unsafe file makes
the module report "unavailable" and log why to `authpriv`; it never signs
anyone in. Settings and `metis-authctl` (§8) write this file for you with the
right owner and mode; by hand it looks like this (see the ADR for the full
schema). `methods` decides what the login screen offers: `["local", "okta"]`
shows a picker, `["okta"]` is Okta only, and a file without `methods` is
treated as Okta only. `icon` (optional) is the picture on the login screen's
method button: an icon name or the full path of a `.svg` / `.png` that every
user can read (Metis does not ship Okta's logo). Without it the button shows a
generic organisation icon.

```json
{
  "version": 1,
  "methods": ["local", "okta"],
  "default_method": "okta",
  "policy": { "require_mfa": true },
  "idps": {
    "okta": {
      "label": "Okta",
      "icon": "/usr/share/icons/acme/okta.svg",
      "issuer": "https://<okta-domain>/oauth2/default",
      "client_id": "<client-id>",
      "scopes": ["openid", "profile", "email", "groups"],
      "claim_field": "email",
      "claim_regex": "^([a-z0-9._-]+)@example\\.com$",
      "allowed_domains": ["example.com"],
      "allowed_groups": ["metis-users"],
      "groups_claim": "groups"
    }
  }
}
```

`policy.require_mfa` (or `require_mfa` on the IdP) demands `mfa` in the ID
token's `amr`; `require_fresh_auth` (default on) rejects an Okta session that
predates the sign-in.

**Restricting by group (optional).** With `allowed_groups`, the ID token must
list one of the groups. In the admin console go to **Security → API →
Authorization Servers → default → Claims → Add Claim**: name `groups`,
include in **ID Token** (Always), value type **Groups**, filter *Matches regex*
`.*` (or a prefix such as `metis-`). Without the claim, every sign-in is
refused as "not in an allowed group"; `metis-oidc-probe --json` shows which
claims arrive.

**Mapping Okta users to local accounts:** an admin regex
(`jane@acme.com` → `jane`) for consistent naming, or a per-user **link** when
names differ (e.g. local `drose` ↔ `dr@example.com`). Links bind Okta's `sub`,
never a typed email, and win over the regex. They live in
`/var/lib/metis/auth/users.json` (root, 0600):

```json
{ "drose": { "idp": "okta", "sub": "00u1abc…" } }
```

A signed-in user can link their own account from Settings → Users →
**Work or school account** (their password, not an administrator password).
An administrator can also get the `sub` from **Test sign-in** (or
`metis-oidc-probe --json`) and add the link in Settings → Sign-in & Identity
→ **Linked accounts**, or
with `sudo metis-authctl link drose --idp okta --sub 00u1abc…`. A regex-mapped
sign-in can only reach regular accounts (UID 1000 and up); `root` and system
accounts need an explicit link.

### Try `pam_metis` without root

`metis-auth` ships a small CLI that runs one PAM login, so you can exercise
the real module against your tenant under cwrap's `pam_wrapper` (no PAM files
touched, no root). The config and link files must belong to you for this test:

```bash
sudo apt install libpam-wrapper                    # Arch: pam_wrapper
cd metis-os-workspace
cargo build -p pam-metis -p metis-auth --example pam_login
mkdir -p /tmp/pm/services
install -m600 /path/to/auth.json /tmp/pm/auth.json
echo '{}' > /tmp/pm/users.json && chmod 600 /tmp/pm/users.json
cat > /tmp/pm/services/metis-test <<EOF
auth required $PWD/target/debug/libpam_metis.so config=/tmp/pm/auth.json links=/tmp/pm/users.json ui=metis
EOF
PAM_WRAPPER=1 PAM_WRAPPER_SERVICE_DIR=/tmp/pm/services \
  LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libpam_wrapper.so \
  ./target/debug/examples/pam_login metis-test "$USER"
```

Open the printed URL, enter the code, approve with MFA, and the tool prints
the local account that `PAM_USER` ended up as. Drop `ui=metis` to see the plain
text (URL, code, QR) that SSH and console logins get. Use the service names
from your `services/` directory (`metis-test` above); they are not commands.
`debug` in the module arguments adds IdP error detail to the log.

### Use it for real

The package installs `pam_metis.so` into the distro's PAM module directory,
the `metis-greeter` PAM service (local passwords until you change it) and an
example stack at `/usr/share/metis/pam.d/metis-okta` for `sshd` or other
services. Keep a second root shell open (or test in a VM) the first time.

## 8. Turn it on for the login screen

These settings apply to the Metis login screen (greetd running
`metis-greeter`). Other display managers keep their own sign-in, and the
packages never switch display managers for you.

Register the greeter redirect URI on the Okta app (**General → Login →
Sign-in redirect URIs**): `com.metis.greeter:/callback`. Without it the
login-screen panel cannot finish. After a linked account signs in once,
Metis stores the Okta email and sends it as `login_hint` on the next login.
If Okta still shows the username field, the login screen fills it and
continues when the field already holds that email.

**In Settings** (System → **Sign-in & Identity**):

1. Fill in **Identity provider**: issuer URL, client ID, optional allowed
   domains / groups, and a **Username pattern** under Advanced
   (`^([a-z0-9._-]+)@example\.com$`).
2. Press **Test sign-in…** and approve with the account you want to check.
   The result shows the `sub`, groups, MFA and the local account it maps to.
   If it maps to nothing, **Link to a local account…** fills in the link.
3. Pick a mode: **Local passwords**, **Local password or organisation
   account** (recommended while rolling out) or **Organisation account only**
   (asks you to confirm a break-glass path first). Organisation sign-in is
   offered when the login screen's **Session** is Metis; another desktop
   uses the local password.
4. **Apply…** shows what the login screen will offer and asks for an
   administrator password. A backup is kept; **Undo** restores it.
5. If the banner says the login screen does not use these settings yet, press
   **Use Metis sign-in on the login screen**. It only changes the
   `[general] service` line in `/etc/greetd/config.toml`.

**From a terminal or over SSH** (same rules, same backups):

```bash
sudo metis-authctl idp set okta --issuer https://<okta-domain>/oauth2/default \
  --client-id <client-id> --domain example.com \
  --claim-regex '^([a-z0-9._-]+)@example\.com$' --require-mfa
metis-authctl test                       # device flow as you; writes nothing
sudo metis-authctl set-mode local-idp --idp okta --dry-run   # show the plan
sudo metis-authctl set-mode local-idp --idp okta --greetd
metis-authctl status                     # what the login screen uses now
sudo metis-authctl rollback              # undo the last change
```

| Mode | Login screen | `/etc/pam.d/metis-greeter` `auth` |
|---|---|---|
| `local` | Password only | the distro password stack |
| `local-idp` | Picker: password or Okta | `pam_metis` with `[success=done ignore=ignore authinfo_unavail=ignore default=die]`, then the password stack |
| `idp` | Okta only | `pam_metis` `required` |

`set-mode idp` refuses when nobody could sign in (no username pattern and no
linked account). The stack is never `sufficient`, and choosing the password
on the picker hands over to the normal password stack, so a broken Okta setup
still leaves local passwords working in `local-idp` mode. After Okta sign-in,
Metis unlocks its keyring with no extra password prompt, so Chrome can read
saved logins. Re-apply the mode after updating so `/etc/pam.d/metis-greeter`
picks up the session hook, and reinstall the session so
`metis-secrets-login` is installed.

**What users see:** choosing Okta opens Okta's activation page (code already
filled in) in a panel beside the login card. They sign in and pick a factor,
for example an Okta Verify push to their phone, and the login finishes once
Okta approves. **Use another device** shows the QR code, URL and code for
approving on a phone or another computer. The page runs in a private session
and can only visit the issuer's host and the activation URL's host. Add any
other host your sign-in page needs (a custom domain, an upstream IdP for
federated users) to `web_allowed_hosts`:

```json
"okta": { "issuer": "https://<okta-domain>/oauth2/default",
          "web_allowed_hosts": ["login.example.com"] }
```

To show only the QR page, set `"idp_web_view": false` in
`/etc/metis/greeter.json`.

**NixOS:** set the mode in `configuration.nix` instead (Settings shows the
snippet):

```nix
programs.metis.greeter.signIn.mode = "local-idp";
programs.metis.greeter.signIn.idp = "okta";
```

## Troubleshooting

Okta's **Reports → System Log** gives the real reason for every failure;
filter to the last few minutes and expand the red event
(`app.oauth2.as.authorize`, `policy.evaluate_sign_on`) → `outcome.reason`.

| Symptom | Cause / fix |
| --- | --- |
| Activation page: "Device not activated … internal error", log reason `user_not_assigned` | User not assigned to the app (§2) |
| Activation signs in the **wrong account** | The browser reused an existing Okta session. Use a private window. Metis's web view always starts with an empty session, and `pam_metis` rejects a token whose `sub` doesn't match the selected account |
| Login screen panel says "The sign-in page tried to open … which is not part of …'s sign-in", or the page stops at a redirect | The sign-in page tried to open a host that isn't allowed (custom domain, federated IdP). Add it to `web_allowed_hosts` (§8); the greeter log names the blocked host. If Okta reports a redirect URI mismatch, add `com.metis.greeter:/callback` to the app (§1) |
| Login screen asks to activate a device | The greeter is still on the old device-flow build. Rebuild and install `pam_metis.so` and `metis-greeter` |
| First Okta login still asks you to type the username | Metis stores the linked email when the account is linked or after a successful sign-in, then fills the Okta username field and continues when it matches. A blank field means that email is not stored yet |
| Okta asks for a password after the push | That prompt comes from the Okta app sign-in policy, not from the Metis login card. To stay passwordless, keep the app rule at a possession factor only |
| Login screen shows only the QR code | Greeter built without WebKitGTK, `"idp_web_view": false`, `METIS_GREETER_NO_WEBVIEW=1`, or the page failed to load (the reason is shown above the QR code) |
| Token poll: `unauthorized_client` | Access-policy rule lacks **Device Authorization**, or the policy isn't assigned to the app (§3) |
| Token poll: `invalid_client` | App isn't a public client — set Client authentication to **None** (§1) |
| Token poll: `invalid_scope` | Rule's scope list is missing one of the requested scopes (§3) |
| Approved without an MFA prompt | App sign-in policy not assigned, or re-authentication frequency isn't **every time** (§4) |
| Probe: `the identity provider reused an earlier sign-in` | Same cause: Okta approved from an existing session, so `auth_time` predates the request. Set re-authentication to **every time** (§4) |
| `invalid_request: PKCE code challenge should be specified in the authorize request` | Okta ignores PKCE on the device grant, rejects a `code_verifier` at the token endpoint and invalidates the device code (the next poll says `expired_token`). Don't send one: use `use_pkce: auto` (default) or `never`, not `always`. Start a new sign-in |
| Probe: `multi-factor authentication was not performed` | `--require-mfa` and the token's `amr` lacks `mfa` — fix the app sign-in policy (§4) |
| Probe: `… does not map to a valid local username` | No `claim_regex` and the email isn't a valid Linux username; add a regex or a link |
| `bash: syntax error near unexpected token 'newline'` | A `<placeholder>` was pasted into the shell; replace it with the real value |
| `expired_token` | Device codes last 10 minutes; start a new flow |
