# Packaging Metis

Metis supports **Ubuntu 26.04+**, **Arch Linux** and **NixOS** (nixos-unstable /
26.05+). Each has a first-class package managed by the system package manager.
Debian is not supported (GTK 4.18 / FFmpeg 7.1 are below the floor) — see
[`decisions/platform-floor.md`](decisions/platform-floor.md).

The package name is always **`metis-desktop`** — never bare `metis` (Ubuntu
universe already has an unrelated graph-partitioning package named `metis` at
5.1.x; `apt upgrade` would replace the desktop).

| Audience | Path |
|----------|------|
| Ubuntu 26.04+ | `.deb` from [GitHub Releases](https://github.com/digitalexpl0it/Metis/releases), or `./install.sh --pkg` |
| Arch | `.pkg.tar.zst` from [GitHub Releases](https://github.com/digitalexpl0it/Metis/releases), `./install.sh --pkg`, or the AUR-style [`PKGBUILD`](../metis-os-workspace/packaging/arch/PKGBUILD) / [`metis-desktop-git`](../metis-os-workspace/packaging/arch/metis-desktop-git/PKGBUILD) |
| NixOS | [`flake.nix`](../flake.nix) `nixosModules.default` + `programs.metis.enable = true` ([`nix/README.md`](../nix/README.md)) |
| Developers (Ubuntu / Arch) | [`./install.sh`](../install.sh) → `/usr/local` |
| Try without leaving your DE | Nested winit session — [User Guide §1](USER_GUIDE.md#1-launching-metis) |
| Test on Arch in a VM | [`ARCH.md`](ARCH.md) |

## Install from a `.deb` (Ubuntu 26.04+)

Ubuntu 24.04 and Debian are not supported: Metis needs GTK ≥ 4.22,
gtk4-layer-shell ≥ 1.3, PipeWire ≥ 1.6 and FFmpeg ≥ 8.0. The deb declares
`libgtk-4-1 (>= 4.22)`, `libgtk4-layer-shell0 (>= 1.3)` and `ffmpeg (>= 7:8.0)`
so apt refuses to install on older systems.

```bash
# Ubuntu 26.04: enable universe if apt reports libseat1 / kitty / layer-shell missing
sudo apt update
sudo apt install ./metis-desktop_VERSION-1_amd64.ubuntu26.04.deb
dpkg -l metis-desktop
command -v metis-remote metis-settings metis-session
```

Log out and pick **Metis** at the greeter.

**Ubuntu 26.04 note:** packages from `0.1.0.15a` and earlier declared
`Depends: libdisplay-info1`, which resolute no longer ships (it has
`libdisplay-info3`). Use a newer `…ubuntu26.04.deb` rebuilt after that fix.

### Upgrading

Use terminal `apt`, not App Center / GDebi. Log out of Metis first.

Older releases used `Package: metis` (colliding name). Installing `metis-desktop`
`Breaks`/`Replaces` those `0.1.0.x` packages only — not Ubuntu’s `metis` 5.x math
package.

If `apt upgrade` already swapped you onto Ubuntu’s math `metis`:

```bash
sudo apt remove metis
sudo apt install ./metis-desktop_*.ubuntu26.04.deb
```

Do **not** mix a `/usr` package install with `./install.sh` / `--install-session`
(`/usr/local`) without cleaning one of them first.

### Dependency policy (`.deb`)

Do **not** assume host integrations are already installed. Anything Metis
calls at runtime (`nmcli`, BlueZ, UPower, PackageKit, PipeWire session
daemons, …) must appear in `Depends` / `Recommends` / `Suggests` (and in
[`scripts/deps/`](../metis-os-workspace/scripts/deps/) for from-source
`./install.sh`).

| Field | Role |
|-------|------|
| **Depends** | Required for a usable Metis session **and** first-class shell/Settings surfaces that are empty or wrong without the host (GTK ≥ 4.22, layer-shell ≥ 1.3, seat, DRM, **libinput** (`libinput10`) for cage and the login-screen tap helper, **PipeWire session audio** (`pipewire` / `pipewire-pulse` / `wireplumber`), **`libpulse0` + `pulseaudio-utils`** (`pactl`), **`libopus0`**, **`libasound2`** (Viewer cpal), kitty, portals, polkit, **NetworkManager**, OCR/FFmpeg, **WebKitGTK 6** (`libwebkitgtk-6.0-4` / `webkitgtk-6.0`) for the packaged `metis-greeter`, …) |
| **Bundled** | Nothing by default; `BUNDLE_GTK4_LAYER_SHELL=1` is a fallback for build images without `libgtk4-layer-shell-dev` |
| **Recommends** | Installed by default with apt: portal helpers, volumes, **nftables**, **UPower**, **BlueZ**, **PackageKit** (`pkcon`), OpenVPN NM plugin, **openssh-client** (session `ssh-agent` / vault SSH keys), **Fcitx5** (+ GTK/Qt frontends + config tool) for Wayland IME, **VAAPI drivers** (Metis Remote hardware encode) and **`pci.ids`** (GPU names in the encode GPU picker; Arch `hwdata` optdepend), **greetd** and **cage** (hosts the packaged `metis-greeter`; Settings can still install them). Arch lists greetd and cage as `optdepends`. Packages never switch the display manager. |
| **Suggests** | Optional / heavy: gnome-keyring (alternate Secret Service; Metis ships `metis-secretsd`), GRD, FreeRDP client, GameMode, Flatpak, fwupd, printers, biometrics, `wireguard-tools`, IBus, Fcitx5 language engines (`fcitx5-chinese-addons`, `fcitx5-mozc`, …) |

WSL / containers that already manage networking outside NetworkManager can
install with `apt install --no-install-recommends` only after satisfying
`Depends` (NM itself is still required for Metis Network UI).

## From source: `./install.sh`

```bash
git clone https://github.com/digitalexpl0it/Metis.git
cd Metis
./install.sh                  # confirm packages, then --install-session
./install.sh --yes            # noninteractive
./install.sh --deps-only      # packages + Rust + layer-shell only
./install.sh --with-remote    # also gnome-remote-desktop (GRD backend)
./install.sh --pkg            # build a .deb (Ubuntu) / pacman package (Arch) and install it
```

Supported: **Ubuntu 26.04+** and **Arch Linux** (NixOS uses the flake; Debian
stops with an explanation). Dep lists live in
[`metis-os-workspace/scripts/deps/`](../metis-os-workspace/scripts/deps/).
Build deps include **`libclang-dev`** (bindgen for PipeWire/`libspa-sys`). Rust
≥ 1.95 is required; the installer uses rustup (distro `rustc` packages are too
old) and runs `rustup update` when an older toolchain is found. With
`METIS_LAYER_SHELL_FROM_SOURCE=1`, gtk4-layer-shell is fetched via
[`scripts/fetch-gtk4-layer-shell.sh`](../metis-os-workspace/scripts/fetch-gtk4-layer-shell.sh)
(tarball with retries) and built into `/usr/local`.

Without `--pkg` this installs to **`/usr/local`** via
`run-metis.sh --install-session` — fast to iterate on, but not tracked by the
package manager. With `--pkg` the working tree (including uncommitted changes)
is built into a real package: on Ubuntu via `scripts/package-deb.sh` then
`apt install ./dist/….deb`; on Arch via `makepkg -si` with `METIS_LOCAL_SRC`.
The package version comes from the workspace `Cargo.toml` (`0.1.N` → `0.1.0.N`).
Do not keep both a `/usr/local` and a `/usr` install.

## Arch (pacman package / AUR)

Package name: **`metis-desktop`** (release) and **`metis-desktop-git`** (master).
Both PKGBUILDs install to `/usr`, depend on `gtk4>=4.22`, `gtk4-layer-shell>=1.3`,
`pipewire>=1.6`, `ffmpeg>=2:8.0`, and stage files with the shared
`scripts/stage-fhs.sh` (`PAM_FLAVOR=arch` → `/etc/pam.d/metis` using
`system-auth`, marked `backup=`).

```bash
# Release asset (no compile):
sudo pacman -U ./metis-desktop-VERSION-1-x86_64.pkg.tar.zst

# From a clone — what ./install.sh --pkg runs:
cd metis-os-workspace/packaging/arch
METIS_LOCAL_SRC=/path/to/Metis makepkg -si

# From the GitHub release tag (AUR-style):
cd metis-os-workspace/packaging/arch && makepkg -si

# Latest master from git:
cd metis-os-workspace/packaging/arch/metis-desktop-git && makepkg -si
```

pacman asks which provider to use for `tessdata` (pick `tesseract-data-eng`)
and `jack` (pick `pipewire-jack`). Pre-install them with
`pacman -S --needed --asdeps tesseract-data-eng pipewire-jack` to skip the
prompts ([`ARCH.md`](ARCH.md#pacman-provider-prompts)).

`METIS_LOCAL_SRC` copies only tracked + untracked-not-ignored files
(`git ls-files`), so multi-GB `target/` / cache dirs are never staged.
GPU encode for Metis Remote: install `intel-media-driver` (Intel),
`libva-mesa-driver` (AMD) or `nvidia-utils` (NVIDIA) — listed as optdepends.

The two PKGBUILDs are standalone files (AUR requirement); CI runs
[`scripts/check-arch-pkgbuilds.sh`](../metis-os-workspace/scripts/check-arch-pkgbuilds.sh)
so their `depends` / `optdepends` / `makedepends` / binary lists cannot drift.
Each package ships a `.install` script that runs `metis-authctl upgrade`
after install or upgrade.

### Publishing to the AUR (maintainer)

```bash
git clone ssh://aur@aur.archlinux.org/metis-desktop.git aur-metis-desktop
cp metis-os-workspace/packaging/arch/PKGBUILD \
  metis-os-workspace/packaging/arch/metis-desktop.install aur-metis-desktop/
cd aur-metis-desktop
updpkgsums                      # replace sha256sums=('SKIP') with the tag tarball hash
makepkg --printsrcinfo > .SRCINFO
makepkg -s                      # sanity build
namcap PKGBUILD *.pkg.tar.zst
git add PKGBUILD metis-desktop.install .SRCINFO && git commit -m "Update to VERSION" && git push
```

Same for `metis-desktop-git` (no `updpkgsums`; `pkgver()` comes from git). Keep
`pkgver` in the in-tree PKGBUILD aligned with the GitHub tag.

## NixOS (flake)

See [`nix/README.md`](../nix/README.md):

```nix
inputs.metis.url = "github:digitalexpl0it/Metis";
inputs.metis.inputs.nixpkgs.follows = "nixpkgs";
# nixosSystem modules:
metis.nixosModules.default
{ programs.metis.enable = true; }
```

The module defaults `programs.metis.package` to the flake build and wires the
session, portal, polkit, PAM (`security.pam.services.metis` and
`metis-greeter`), PipeWire and VAAPI (`programs.metis.hardwareVideoEncode`).
Login-screen sign-in is declarative on NixOS:
`programs.metis.greeter.signIn.mode` (`local` / `local-idp` / `idp`) and
`.idp` generate `security.pam.services.metis-greeter`; `metis-authctl` and
Settings refuse to edit `/etc/pam.d` there and print the matching snippet. One-shot:
`nix build github:digitalexpl0it/Metis#metis-desktop`.

## Build a `.deb` locally

```bash
cd metis-os-workspace
VERSION=0.1.0.12 ./scripts/package-deb.sh          # DISTRO_SUITE=ubuntu26.04
# → dist/metis-desktop_${VERSION}-1_amd64.${DISTRO_SUITE}.deb
```

| Variable | Default | Meaning |
|----------|---------|---------|
| `VERSION` | *(required)* | Package / GitHub version (e.g. `0.1.0.13`) |
| `DISTRO_SUITE` | `ubuntu26.04` | `ubuntu26.04` (only supported suite) |
| `UBUNTU_SUITE` | — | Legacy (`26.04` → `ubuntu26.04`) |
| `BUNDLE_GTK4_LAYER_SHELL` | `0` | `1` bundles the .so into the deb |
| `SKIP_BUILD` | `0` | `1` = stage existing `target/release` only |

### Crate versions vs GitHub tags

Cargo requires SemVer (`MAJOR.MINOR.PATCH`). GitHub tags use a four-part product
scheme (`v0.1.0.13`). All crates inherit one workspace version:

```toml
# metis-os-workspace/Cargo.toml
[workspace.package]
version = "0.1.13"
```

| GitHub / `.deb` `VERSION` | Cargo workspace version |
|---------------------------|-------------------------|
| `0.1.0.13` | `0.1.13` |
| `0.1.0.13a` | `0.1.13-a` |
| `0.1.0` | `0.1.0` |

Before a release build, sync (also done automatically by `package-deb.sh`):

```bash
./scripts/sync-version.sh 0.1.0.18   # or: VERSION=0.1.0.18 ./scripts/sync-version.sh
# Alias: ./scripts/sync-versions.sh (same script)
```

Current workspace crate version is `0.1.37` (product / GitHub `0.1.0.37`).

Shared FHS staging: [`scripts/stage-fhs.sh`](../metis-os-workspace/scripts/stage-fhs.sh)
(used by the deb, both Arch PKGBUILDs, and the Nix `postInstall`). `PAM_FLAVOR`
selects `/etc/pam.d/metis` and `/etc/pam.d/metis-greeter`: `debian` (Ubuntu
`common-*`, default), `arch` (`system-auth`), `none` (NixOS builds PAM from
`security.pam.services`). `metis-greeter` is rendered by the freshly built
`metis-authctl render-stack local --flavor …`, so the packaged file and what
Settings writes later come from one template.

Every file under `/etc` is a conffile in the `.deb` (`DEBIAN/conffiles`) and
`/etc/pam.d/metis-greeter` is in `backup=` in both PKGBUILDs. After install
or upgrade, the package runs `metis-authctl upgrade`: a managed greeter
stack is rewritten from the current template (same sign-in mode), and a
greetd config that already starts `metis-greeter` gets the current command.
A hand-edited stack is left as-is. The display manager is not switched.

## GitHub Actions

Release: [`.github/workflows/release.yml`](../.github/workflows/release.yml).
Tag `v*` builds the **ubuntu26.04** `.deb` (in `ubuntu:26.04`, including
`libwebkitgtk-6.0-dev` so `metis-greeter` links) and the Arch
**`.pkg.tar.zst`** (makepkg in `archlinux:latest`, then a `pacman -U` smoke
test that the greeter binary is installed) and attaches both to the GitHub
Release.

[`ci.yml`](../.github/workflows/ci.yml): fmt, clippy, tests and `cargo deny` on
Ubuntu 26.04 (the floor, with `pkg-config` version checks), plus clippy + tests
on Arch (newest GTK / FFmpeg).

Nix: [`.github/workflows/nix-flake.yml`](../.github/workflows/nix-flake.yml) —
`nix flake check` builds the package and evaluates the module (blocking).

## What the package installs

| Path | Role |
|------|------|
| `/usr/bin/metis-{compositor,shell,settings,portal,remote,viewer,gamingd,polkit-agent,secretsd,secrets-login,ssh-askpass,authctl,greeter}` | Binaries |
| `/usr/bin/metis-session` | Greeter session launcher |
| `/usr/share/metis/dbus-1/services/org.freedesktop.secrets.service` | Activates `metis-secretsd` (Metis-scoped; not `/usr/share/dbus-1/services/`, which gnome-keyring owns) |
| `/usr/share/wayland-sessions/metis.desktop` | Session entry |
| `/usr/share/xdg-desktop-portal/…` | Portal backend |
| `/usr/share/applications/metis-*.desktop` + icons | Settings / Viewer |
| `/usr/share/metis/{wallpapers,widgets,locale}` | Assets / i18n |
| `/usr/share/polkit-1/actions/org.metis.policy` | Polkit actions for `metis-remote` (accounts, datetime, firewall, updates apply/configure, …) and `metis-authctl` (`org.metis.auth.configure`, `.rollback`, `.list-links`, `.manage-links`, `.login-screen`, `.greeter-background`; admin auth, no `auth_admin_keep` on writes). Self-link: `.my-link` (active session), `.link-self` / `.unlink-self` (`auth_self`) |
| `/usr/share/polkit-1/rules.d/49-metis-greeter.rules` | Lets the greetd login-screen user (`_greetd` / `greeter`) join Wi-Fi or Ethernet, save NetworkManager system connections, and use Suspend / Reboot / Power off |
| `/usr/bin/metis-polkit-agent` / `/usr/libexec/metis-polkit-agent` | Metis PolicyKit auth agent (session password dialogs) |
| `/etc/pam.d/metis` | Lock-screen / Metis Remote PAM (`pam-metis` on Ubuntu, `pam-metis.arch` on Arch; NixOS generates it) |
| `<libdir>/security/pam_metis.so` | Okta / OIDC sign-in PAM module (`pam-metis` crate): `usr/lib/x86_64-linux-gnu/security/` on Ubuntu, `usr/lib/security/` on Arch and Nix. Built by `cargo build --release -p pam-metis` (a `cdylib`, so `stage-fhs.sh` takes it from `release/libpam_metis.so`, or `PAM_METIS_SO`). Needs `ca-certificates` at runtime (system trust store). |
| `/etc/pam.d/metis-greeter` | PAM service of the Metis login screen (local passwords as shipped; rewritten by Settings → Sign-in & Identity / `metis-authctl set-mode`, backups in `/var/lib/metis/auth/backups/`). Writes a login ticket so `metis-secretsd` unlocks at sign-in, including after Okta (`session pam_metis`). Conffile / `backup=` |
| `/etc/metis/greeter.json` | Login-screen session, theme, IdP web view, and background. Written by `metis-authctl greeter-background` / Settings → Background. Picture copies live in `/var/lib/metis/greeter` (`0755` dir, `0644` files). `/var/lib/metis` is `0755` so the greeter can read them; `/var/lib/metis/auth` stays `0700`. |
| `/usr/share/metis/pam.d/metis-okta` | Example stack for `pam_metis` (`required`, flavour-specific). **Not** copied to `/etc/pam.d`; an administrator opts in (`docs/OKTA_SETUP.md` § 7). Nothing in `/etc/pam.d` references `pam_metis` by default. |
| `<libdir>/metis/libmetis-greeter-input.so` | cage LD_PRELOAD helper that turns on touchpad tap-to-click for the login screen (`usr/lib/metis` on Arch and Nix, `usr/lib/x86_64-linux-gnu/metis` on Ubuntu). Built by `scripts/build-greeter-input.sh`. |
| `/etc/profile.d/metis-greeter-input.sh` | Loads that helper when greetd starts the login screen (`GREETD_SOCK` set). greetd keeps the command it read at daemon start, so this snippet makes taps work on the next login screen after an upgrade. NixOS installs the same script from the module. Also copied to `/usr/share/metis/metis-greeter-input.sh`. |
| `/usr/share/metis/greetd/config.toml.example` | Example greetd config that starts `cage -s -- metis-greeter`. First-time setup is Settings → Sign-in & Identity or `metis-authctl login-screen setup`. Packages do not point greetd at Metis on a machine that still uses another greeter. If greetd already starts `metis-greeter`, package install / upgrade runs `metis-authctl upgrade` and refreshes the command, including the system keyboard layout (`/etc/default/keyboard`, or Xorg `00-keyboard.conf`) in cage's `XKB_DEFAULT_*` environment and the touchpad `LD_PRELOAD` helper. |

## Explicit non-goals (for now)

- Fedora/COPR RPM
- Flatpak/AppImage for the compositor
- Debian (any release) and other Debian derivatives below Ubuntu 26.04
- Official Arch `[extra]` or nixpkgs upstream
