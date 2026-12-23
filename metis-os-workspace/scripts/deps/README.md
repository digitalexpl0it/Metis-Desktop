# Distro dependency profiles for `./install.sh`

| File | Target |
|------|--------|
| `ubuntu-26.04.sh` | Ubuntu 26.04+ (resolute and newer) — `libgtk4-layer-shell-dev` + `libclang-dev` |
| `arch.sh` | Arch Linux (`pacman`) |

NixOS is served by the flake module (`nix/`), not by these profiles.

Support floor (Ubuntu 26.04 is the oldest target): GTK >= 4.22, GLib >= 2.88,
gtk4-layer-shell >= 1.3, PipeWire >= 1.6, FFmpeg >= 8.0, Rust >= 1.95 (via
rustup on Ubuntu; Arch's `rust` package is current). Debian 13 (GTK 4.18) and
Ubuntu 24.04 are no longer supported; see
[`docs/decisions/platform-floor.md`](../../../docs/decisions/platform-floor.md).

Each file sets package arrays and `METIS_LAYER_SHELL_FROM_SOURCE`.
All profiles install Tesseract and English language data because Extract Text is
a standard Metis Screenshot feature rather than an optional integration.
The Ubuntu profile also installs FFmpeg -dev packages (`libav*`,
`libswscale-dev`, `libswresample-dev`, `libva-dev`) for Metis Remote encode/decode;
keep those lists aligned with `.github/workflows/ci.yml` and `release.yml`.
The Arch profile mirrors `packaging/arch/PKGBUILD` `depends` (Arch packages
ship headers, so there are no separate -dev packages).

Runtime hosts (NetworkManager, UPower, BlueZ, PackageKit, PipeWire session
audio) are listed here too — Metis must not assume a full desktop meta-package
already pulled them in. Keep in sync with `scripts/package-deb.sh`
Depends/Recommends and `packaging/arch/PKGBUILD`.
