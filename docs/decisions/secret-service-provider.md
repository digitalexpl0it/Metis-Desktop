# Decision: Metis-owned Secret Service provider

**Status:** accepted  
**Date:** 2026-10-07  
**Updated:** 2026-12-29 (`Item.GetSecret` returns one `(oayays)` struct)  
**Related:** [`metis-secrets`](../../metis-os-workspace/metis-secrets/),
[`metis-secretsd`](../../metis-os-workspace/metis-secretsd/),
[UBUNTU_DEV.md](../UBUNTU_DEV.md) (Keyring section)

## Question

Should Metis depend on a desktop-environment keyring (GNOME Keyring, KWallet,
…), remain a bare client that warns when none is installed, or own a
session-default Secret Service provider?

## Decision

**Metis owns the default session provider** via `metis-secretsd`, which
implements `org.freedesktop.secrets` on the user bus.

- **Contract:** freedesktop Secret Service API. Apps (including Metis via
  `metis-secrets` / `oo7`, GitHub CLI, and other libsecret / godbus clients)
  talk D-Bus — not a Metis-private store. `Item.GetSecret` returns one
  `(oayays)` secret struct.
- **Default:** a Metis session always starts `metis-secretsd`. Chrome and other
  libsecret clients talk to that provider.
- **Compatible:** if KeePassXC, KWallet, or pass-secret-service already owns
  `org.freedesktop.secrets`, leave it alone. If gnome-keyring owns the bus,
  `metis-secretsd` imports unlocked items, stops gnome-keyring, and takes the
  name. GNOME keyring files stay on disk for a later GNOME login.
- **Unlock:** after greetd authenticates (password or Okta), `pam_metis`
  runs `metis-secrets-login`. That helper writes a one-shot ticket under
  `$XDG_RUNTIME_DIR/metis/session-unlock`. `metis-secretsd` unlocks
  `vault.login.bin` with a machine-wrapped DEK from
  `/var/lib/metis/auth/vault-dek/<user>`. There is no extra password field at
  login or after login. Existing GNOME items are copied into the Metis vault
  while the GNOME collection is unlocked.
- **Packaging:** D-Bus activation lives at
  `/usr/share/metis/dbus-1/services/org.freedesktop.secrets.service` (and
  `metis-session` prepends `/usr/share/metis` to `XDG_DATA_DIRS`). Do **not**
  install into `/usr/share/dbus-1/services/` — that path is owned by
  `gnome-keyring` on Ubuntu/Debian and breaks package upgrades.
- **At rest:** the session vault is `vault.login.bin`, encrypted with the
  machine-wrapped DEK. The older password-wrapped `vault.wrap` / `vault.bin`
  is merged when a login password is available. Nested sessions without a
  login ticket still unlock via `org.metis.Secrets1.UnlockWithPassword` or
  Secret Service `Prompt`. Legacy plaintext `vault.key` migrates on first
  password unlock.
- **Re-wrap:** after login password change, `RewrapUnlocked` / `RewrapWithPasswords`
  (Settings → Users hooks the same-user change flow).
- **Portal Secret:** `metis-portal` implements
  `org.freedesktop.impl.portal.Secret` and is pinned in `metis-portals.conf`;
  per-app keys live in Session SS (`portal_secret` kind).
- **SSH:** session starts OpenSSH `ssh-agent` + `metis-ssh-askpass`; vault items
  with kind `ssh_private_key` load via `ssh-add` after unlock.

## Residuals

- Full Secret Service feature parity (per-app ACLs, DH sessions, multi-collection UI)
- PKCS#11 / smartcard SSH

## Alternatives considered

| Option | Why not |
|--------|---------|
| Prefer gnome-keyring | Couples Metis to a GNOME stack; conflicts with DE-agnostic goal |
| Client-only + warn | Browsers/apps fall back to plaintext without a provider |
| Metis-private vault only | Breaks libsecret / other apps; TODO forbids private-only store |
