# Packaging Metis

Metis ships as **per-suite** packages. The Debian package name is always
**`metis-desktop`** — never bare `metis` (Ubuntu universe already has an unrelated
graph-partitioning package named `metis` at 5.1.x; `apt upgrade` would replace
the desktop).

| Audience | Path |
|----------|------|
| Ubuntu / Debian users | `.deb` from [GitHub Releases](https://github.com/digitalexpl0it/Metis/releases) |
| **Arch / AUR-minded users** | In-tree [`packaging/arch/PKGBUILD`](../metis-os-workspace/packaging/arch/PKGBUILD) (`makepkg -si`) — same recipe used for AUR |
| **NixOS / flake users** | [`flake.nix`](../flake.nix) + [`nix/README.md`](../nix/README.md) (`programs.metis`) |
| From source (any supported distro) | [`./install.sh`](../install.sh) at the repo root |
| Try without leaving your DE | Nested winit session — [User Guide §1](USER_GUIDE.md#1-launching-metis) |

Arch and NixOS users are historically early adopters of experimental Rust/Wayland
compositors; keeping PKGBUILD + flake in-tree is intentional so discovery is
one command, not a forum paste.
## Install from a `.deb`

Pick the artifact that matches your OS:

| File suffix | Target |
|-------------|--------|
| `…amd64.ubuntu26.04.deb` | Ubuntu 26.04+ |
| `…amd64.debian13.deb` | Debian 13 (trixie)+ |

Ubuntu 24.04 is no longer supported: Metis needs GTK ≥ 4.18 and gtk4-layer-shell
≥ 1.0 (noble ships GTK 4.14). The debs declare `libgtk-4-1 (>= 4.18)` so apt
refuses to install on older systems.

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
sudo apt install ./metis-desktop_*.ubuntu26.04.deb   # or matching suite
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
| **Depends** | Required for a usable Metis session **and** first-class shell/Settings surfaces that are empty or wrong without the host (GTK ≥ 4.18, layer-shell, seat, DRM, **PipeWire session audio** (`pipewire` / `pipewire-pulse` / `wireplumber`), **`libpulse0` + `pulseaudio-utils`** (`pactl`), **`libopus0`**, **`libasound2`** (Viewer cpal), kitty, portals, polkit, **NetworkManager**, OCR/FFmpeg, …) |
| **Bundled** | Nothing by default; `BUNDLE_GTK4_LAYER_SHELL=1` is a fallback for build images without `libgtk4-layer-shell-dev` |
| **Recommends** | Installed by default with apt: portal helpers, volumes, **nftables**, **UPower**, **BlueZ**, **PackageKit** (`pkcon`), OpenVPN NM plugin, **openssh-client** (session `ssh-agent` / vault SSH keys), **Fcitx5** (+ GTK/Qt frontends + config tool) for Wayland IME, **VAAPI drivers** (Metis Remote hardware encode) and **`pci.ids`** (GPU names in the encode GPU picker; Arch `hwdata` optdepend) |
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
./install.sh --with-remote    # also GRD + FreeRDP packages
```

Supported: **Ubuntu 26.04+**, **Debian 13+**, **Arch Linux** (NixOS uses the flake). Dep lists live in
[`metis-os-workspace/scripts/deps/`](../metis-os-workspace/scripts/deps/).
Build deps include **`libclang-dev`** (bindgen for PipeWire/`libspa-sys`). Rust
≥ 1.95 is required; the installer uses rustup (distro `rustc` packages are too
old) and runs `rustup update` when an older toolchain is found. With
`METIS_LAYER_SHELL_FROM_SOURCE=1`, gtk4-layer-shell is fetched via
[`scripts/fetch-gtk4-layer-shell.sh`](../metis-os-workspace/scripts/fetch-gtk4-layer-shell.sh)
(tarball with retries) and built into `/usr/local`.

This installs to **`/usr/local`** via `run-metis.sh --install-session`. Prefer the
`.deb` for production machines.

## Arch (`makepkg` / AUR)

Package name: **`metis-desktop`**. The PKGBUILD is written for AUR-style tag
sources and local checkouts:

```bash
cd metis-os-workspace/packaging/arch
# From a release tag (default source=):
makepkg -si
# Or from a local clone of this repo:
METIS_LOCAL_SRC=/path/to/Metis makepkg -si
```

Publishing to the [AUR](https://aur.archlinux.org/) is a maintainer step (upload
this PKGBUILD / `.SRCINFO`). Keep `pkgver` in sync with GitHub tags. Until a
package is listed on the AUR, point Arch users at this path in the README.

## NixOS (flake)

See [`nix/README.md`](../nix/README.md). Enable `programs.metis` and set
`programs.metis.package` to the flake package:

```nix
inputs.metis.url = "github:digitalexpl0it/Metis";
# …
programs.metis.enable = true;
programs.metis.package = inputs.metis.packages.${pkgs.system}.metis-desktop;
```

One-shot: `nix build github:digitalexpl0it/Metis#metis-desktop`.

## Build a `.deb` locally

```bash
cd metis-os-workspace
VERSION=0.1.0.12 DISTRO_SUITE=ubuntu26.04 ./scripts/package-deb.sh
VERSION=0.1.0.12 DISTRO_SUITE=debian13 ./scripts/package-deb.sh
# → dist/metis-desktop_${VERSION}-1_amd64.${DISTRO_SUITE}.deb
```

| Variable | Default | Meaning |
|----------|---------|---------|
| `VERSION` | *(required)* | Package / GitHub version (e.g. `0.1.0.13`) |
| `DISTRO_SUITE` | `debian13` | `ubuntu26.04` \| `debian13` |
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

Current workspace crate version is `0.1.34` (product / GitHub `0.1.0.34`).

Shared FHS staging: [`scripts/stage-fhs.sh`](../metis-os-workspace/scripts/stage-fhs.sh)
(used by deb, Arch PKGBUILD, and aligned with Nix `postInstall`).

## GitHub Actions

Workflow: [`.github/workflows/release-deb.yml`](../.github/workflows/release-deb.yml)

Tag `v*` builds **ubuntu26.04** (in an `ubuntu:26.04` container) and **debian13**
(in a `debian:trixie` container) artifacts and attaches them to the GitHub
Release. [`ci.yml`](../.github/workflows/ci.yml) runs fmt, clippy, tests, and
`cargo deny` on Debian 13, the oldest supported platform.

Nix: [`.github/workflows/nix-flake.yml`](../.github/workflows/nix-flake.yml).

## What the package installs

| Path | Role |
|------|------|
| `/usr/bin/metis-{compositor,shell,settings,portal,remote,viewer,gamingd,polkit-agent,secretsd,ssh-askpass}` | Binaries |
| `/usr/bin/metis-session` | Greeter session launcher |
| `/usr/share/metis/dbus-1/services/org.freedesktop.secrets.service` | Activates `metis-secretsd` (Metis-scoped; not `/usr/share/dbus-1/services/`, which gnome-keyring owns) |
| `/usr/share/wayland-sessions/metis.desktop` | Session entry |
| `/usr/share/xdg-desktop-portal/…` | Portal backend |
| `/usr/share/applications/metis-*.desktop` + icons | Settings / Viewer |
| `/usr/share/metis/{wallpapers,widgets,locale}` | Assets / i18n |
| `/usr/share/polkit-1/actions/org.metis.policy` | Polkit actions for `metis-remote` (accounts, datetime, firewall, updates apply/configure, …) |
| `/usr/bin/metis-polkit-agent` / `/usr/libexec/metis-polkit-agent` | Metis PolicyKit auth agent (session password dialogs) |
| `/etc/pam.d/metis` | Lock-screen PAM |

## Explicit non-goals (for now)

- Fedora/COPR RPM
- Flatpak/AppImage for the compositor
- One `.deb` for all Debian-family suites
- Official Arch `[extra]` or nixpkgs upstream
