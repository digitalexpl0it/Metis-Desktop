# Decision: Platform floor — Ubuntu 26.04, Arch, NixOS (Debian dropped)

**Status:** accepted  
**Date:** 2026-12-22  
**Related:** [`scripts/deps/`](../../metis-os-workspace/scripts/deps/),
[`.github/workflows/ci.yml`](../../.github/workflows/ci.yml),
[`docs/PACKAGING.md`](../PACKAGING.md), [`docs/ARCH.md`](../ARCH.md),
[`nix/README.md`](../../nix/README.md)

## Question

Which distros set the minimum system-library versions Metis may use? Until now
Debian 13 (trixie) was the floor: GTK 4.18, gtk4-layer-shell 1.0, PipeWire 1.4,
FFmpeg 7.1. Holding to that blocked current APIs. Examples:

- GTK 4.20+ `gtk-interface-color-scheme`
- gtk4-layer-shell 1.3
- FFmpeg 8 (Vulkan video encode, newer VAAPI/NVENC paths) for Metis Remote

## Decision

**Supported platforms: Ubuntu 26.04+, Arch Linux (rolling), NixOS
(nixos-unstable / 26.05+). Debian is no longer supported.** The floor is
whatever Ubuntu 26.04 ships, the oldest of the three:

| Library | Floor (Ubuntu 26.04) | Arch / nixos-unstable (Dec 2026) |
| --- | --- | --- |
| GTK 4 | 4.22 (crate feature `v4_22`) | 4.24 |
| gtk4-layer-shell | 1.3 (crate feature `v1_3`) | 1.3 |
| GLib | 2.88 | 2.88+ |
| PipeWire | 1.6 | 1.6 |
| FFmpeg | 8.0 (libavcodec 62); bindings `ffmpeg-next` 9 | 9.x |
| Mesa | 26.2 | 26.3 |
| Rust | workspace `rust-version` (rustup on Ubuntu) | distro `rust` |

Rules:

1. Never enable a crate feature level above what Ubuntu 26.04 ships. CI's
   `quality` job runs in an `ubuntu:26.04` container and checks these versions
   with `pkg-config --atleast-version`.
2. Arch is the leading edge. The CI `arch` job builds and tests against the
   newest GTK and FFmpeg, so new deprecations and FFmpeg major bumps surface
   there first.
3. NixOS follows nixos-unstable. `nix flake check` (blocking) builds the
   package and evaluates the module. The package asserts the same floor.
4. Raising the floor means moving to the next Ubuntu release, not adding
   backports. Revisit when Ubuntu 26.10 / 27.04 ship (GTK 4.24+, FFmpeg 9).

## Packaging per platform

| Platform | Release artefact | From a clone |
| --- | --- | --- |
| Ubuntu 26.04+ | `metis-desktop_*.ubuntu26.04.deb` (GitHub Release) | `./install.sh` (/usr/local) or `./install.sh --pkg` (.deb) |
| Arch | `metis-desktop-*.pkg.tar.zst` (GitHub Release); AUR `metis-desktop` / `metis-desktop-git` | `./install.sh --pkg` (makepkg → pacman) |
| NixOS | flake `nixosModules.default` | `nix develop` + `run-metis.sh --session` |

## Consequences

- `scripts/deps/debian-13.sh`, the Debian `.deb` suite and the Debian CI
  container are removed. `install.sh` stops on Debian with a pointer here.
- The PAM service file is per-distro: `pam-metis` (Ubuntu `common-*`),
  `pam-metis.arch` (`system-auth`), and NixOS `security.pam.services.metis`.
  `stage-fhs.sh` picks one with `PAM_FLAVOR`.
- Debian derivatives that are not Ubuntu 26.04+ will not run release packages.
  Building from source may still work if they reach the floor, but it is not
  tested.
