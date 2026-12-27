#!/usr/bin/env bash
# Bootstrap Metis from a git clone: install distro deps, then
# `run-metis.sh --install-session` (release build → /usr/local + greeter entry).
#
# Supported: Ubuntu 26.04+, Arch Linux. NixOS uses the flake module.
# Floor: GTK >= 4.22, gtk4-layer-shell >= 1.3, Rust >= 1.95 (see Cargo.toml rust-version).
# See docs/decisions/platform-floor.md.
#
# Usage (from repo root):
#   ./install.sh                # deps + release build → /usr/local
#   ./install.sh --pkg          # build a real distro package (pacman / .deb) and install it
#   ./install.sh --yes
#   ./install.sh --deps-only
#   ./install.sh --with-remote
#
# End users who only want a binary install should prefer the release packages
# (metis-desktop .deb / .pkg.tar.zst) or the NixOS flake — see docs/PACKAGING.md.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKSPACE="$REPO_ROOT/metis-os-workspace"
DEPS_DIR="$WORKSPACE/scripts/deps"
RUN_METIS="$WORKSPACE/metis-shell/run-metis.sh"
GTK4_LAYER_SHELL_TAG="${GTK4_LAYER_SHELL_TAG:-v1.3.0}"

YES=0
DEPS_ONLY=0
WITH_REMOTE=0
AS_PACKAGE=0

usage() {
  cat <<'EOF'
Usage: ./install.sh [options]

  --pkg           Build a distro package from this checkout and install it
                  (Arch: makepkg → pacman -U; Ubuntu: package-deb.sh → apt install).
                  Files land in /usr and are removed by the package manager.
  --yes           Noninteractive package install (-y)
  --deps-only     Install deps (+ layer-shell / rust) only; skip --install-session
  --with-remote   Also install gnome-remote-desktop (GRD backend) packages
  -h, --help      Show this help

Supported distros: Ubuntu 26.04+, Arch Linux.
NixOS: use the flake module instead (see nix/README.md).
EOF
}

log() { printf '==> %s\n' "$*"; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }

# Minimum rustc; keep in sync with `rust-version` in metis-os-workspace/Cargo.toml.
METIS_MIN_RUST="1.95.0"

# True when dotted version $1 >= $2.
version_ge() {
  [[ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n1)" == "$2" ]]
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --yes|-y) YES=1 ;;
    --pkg) AS_PACKAGE=1 ;;
    --deps-only) DEPS_ONLY=1 ;;
    --with-remote) WITH_REMOTE=1 ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
  shift
done

[[ -f /etc/os-release ]] || die "missing /etc/os-release"
# shellcheck disable=SC1091
. /etc/os-release

resolve_deps_file() {
  local id="${ID:-}"
  local ver="${VERSION_ID:-}"
  local like=" ${ID_LIKE:-} "

  case "$id" in
    ubuntu)
      if [[ -n "$ver" ]] && version_ge "$ver" "26.04"; then
        echo "$DEPS_DIR/ubuntu-26.04.sh"
      else
        die "unsupported Ubuntu VERSION_ID=${ver:-unknown}; Metis needs Ubuntu 26.04 or newer
(GTK >= 4.22, gtk4-layer-shell >= 1.3, FFmpeg >= 8.0)."
      fi
      ;;
    debian)
      die "Debian is not supported: Debian 13 ships GTK 4.18 / FFmpeg 7.1, below the Metis floor
(GTK >= 4.22, gtk4-layer-shell >= 1.3, FFmpeg >= 8.0). Use Ubuntu 26.04+, Arch, or NixOS.
See docs/decisions/platform-floor.md."
      ;;
    arch|endeavouros|cachyos|manjaro)
      echo "$DEPS_DIR/arch.sh"
      ;;
    nixos)
      die "NixOS: install Metis through the flake module (programs.metis.enable = true), see nix/README.md."
      ;;
    *)
      if [[ "$like" == *" arch "* ]]; then
        echo "$DEPS_DIR/arch.sh"
        return
      fi
      die "unsupported distro ID=$id. Supported: Ubuntu 26.04+, Arch Linux, NixOS (flake).
See docs/PACKAGING.md."
      ;;
  esac
}

# Product version (GitHub tag style 0.1.0.N) from the workspace Cargo version 0.1.N.
product_version() {
  local cargo_ver="$1"
  if [[ "$cargo_ver" =~ ^0\.1\.([0-9]+)$ ]]; then
    echo "0.1.0.${BASH_REMATCH[1]}"
  else
    echo "$cargo_ver"
  fi
}

# Arch: build the pacman package from this checkout (no tarball download) and install it.
install_arch_package() {
  local version="$1"
  install_pacman_packages base-devel git
  install_arch_providers
  local build
  build="$(mktemp -d -t metis-makepkg.XXXXXX)"
  cp "$WORKSPACE/packaging/arch/PKGBUILD" "$build/"
  cp "$WORKSPACE/packaging/arch/metis-desktop.install" "$build/"
  sed -i "s/^pkgver=.*/pkgver=${version//-/_}/" "$build/PKGBUILD"
  log "makepkg in $build (source: $REPO_ROOT)…"
  local flags=(-s -i -f --skipinteg)
  [[ "$YES" -eq 1 ]] && flags+=(--noconfirm)
  (cd "$build" && METIS_LOCAL_SRC="$REPO_ROOT" makepkg "${flags[@]}")
  log "Installed: $(pacman -Q metis-desktop)"
  log "Package file kept in $build (remove with: sudo pacman -R metis-desktop)"
}

# Ubuntu: build the .deb with scripts/package-deb.sh and install it through apt.
install_ubuntu_package() {
  local version="$1"
  try_install_apt dpkg-dev fakeroot
  (cd "$WORKSPACE" && VERSION="$version" DISTRO_SUITE=ubuntu26.04 ./scripts/package-deb.sh)
  local deb
  deb="$(ls -t "$WORKSPACE"/dist/metis-desktop_"${version}"-*_*.ubuntu26.04.deb 2>/dev/null | head -n1)"
  [[ -n "$deb" ]] || die "package-deb.sh finished but no .deb found in $WORKSPACE/dist"
  local flags=()
  [[ "$YES" -eq 1 ]] && flags+=(-y)
  sudo apt-get install "${flags[@]}" "$deb"
  log "Installed: $(dpkg-query -W -f='${Package} ${Version}' metis-desktop)"
}

confirm_install() {
  local pkgs=("$@")
  log "Will install ${#pkgs[@]} packages:"
  printf '    %s\n' "${pkgs[@]}"
  if [[ "$YES" -eq 1 ]]; then
    return 0
  fi
  read -r -p "Continue? [y/N] " ans
  [[ "$ans" == "y" || "$ans" == "Y" ]] || die "aborted"
}

install_apt_packages() {
  local pkgs=("$@")
  confirm_install "${pkgs[@]}"
  sudo apt-get update
  if [[ "$YES" -eq 1 ]]; then
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "${pkgs[@]}"
  else
    sudo apt-get install --no-install-recommends "${pkgs[@]}"
  fi
}

try_install_apt() {
  local pkgs=("$@")
  local filtered=()
  local p
  if [[ "${METIS_LAYER_SHELL_FROM_SOURCE:-0}" == "1" ]]; then
    for p in "${pkgs[@]}"; do
      [[ "$p" == *layer-shell* ]] && continue
      filtered+=("$p")
    done
    pkgs=("${filtered[@]}")
  fi
  set +e
  install_apt_packages "${pkgs[@]}"
  local st=$?
  set -e
  if [[ "$st" -eq 0 ]]; then
    return 0
  fi
  if [[ "${METIS_LAYER_SHELL_FROM_SOURCE:-0}" != "1" ]]; then
    log "apt install failed; retrying without layer-shell package (build from source)…"
    METIS_LAYER_SHELL_FROM_SOURCE=1
    filtered=()
    for p in "${pkgs[@]}"; do
      [[ "$p" == *layer-shell* ]] && continue
      filtered+=("$p")
    done
    install_apt_packages "${filtered[@]}"
    return
  fi
  die "apt install failed"
}

install_pacman_packages() {
  local pkgs=("$@")
  confirm_install "${pkgs[@]}"
  local flags=(--needed)
  [[ "$YES" -eq 1 ]] && flags+=(--noconfirm)
  sudo pacman -S "${flags[@]}" "${pkgs[@]}"
}

# Pick virtual-dependency providers up front. `--noconfirm` would otherwise take
# pacman's first choice (tesseract-data-afr, jack2 — the latter fights PipeWire).
# Existing providers (e.g. a user's jack2) are left alone.
install_arch_providers() {
  local picks=()
  pacman -T tessdata >/dev/null || picks+=(tesseract-data-eng)
  pacman -T jack >/dev/null || picks+=(pipewire-jack)
  [[ ${#picks[@]} -eq 0 ]] && return 0
  confirm_install "${picks[@]}"
  local flags=(--needed --asdeps)
  [[ "$YES" -eq 1 ]] && flags+=(--noconfirm)
  sudo pacman -S "${flags[@]}" "${picks[@]}"
}

rustc_version() {
  rustc --version 2>/dev/null | awk '{print $2}' | sed 's/-.*//'
}

ensure_rust() {
  if command -v cargo >/dev/null 2>&1 && command -v rustc >/dev/null 2>&1; then
    local have
    have="$(rustc_version)"
    if [[ -n "$have" ]] && version_ge "$have" "$METIS_MIN_RUST"; then
      log "Rust: $(rustc --version) / $(cargo --version)"
      return 0
    fi
    if command -v rustup >/dev/null 2>&1; then
      log "Rust ${have:-?} is older than $METIS_MIN_RUST — running rustup update stable…"
      rustup update stable
      rustup default stable >/dev/null
      have="$(rustc_version)"
      version_ge "${have:-0}" "$METIS_MIN_RUST" \
        || die "rustc ${have:-?} still older than $METIS_MIN_RUST after rustup update"
      log "Rust: $(rustc --version)"
      return 0
    fi
    die "rustc ${have:-?} is older than $METIS_MIN_RUST (distro rustc packages lag behind).
Remove the distro rust/cargo packages and install rustup: https://rustup.rs"
  fi
  log "Rust toolchain not found — installing via rustup…"
  if [[ "$YES" -ne 1 ]]; then
    read -r -p "Install rustup (stable)? [y/N] " ans
    [[ "$ans" == "y" || "$ans" == "Y" ]] || die "Rust is required; install rustup and re-run"
  fi
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
  command -v cargo >/dev/null 2>&1 || die "rustup finished but cargo not on PATH"
  log "Rust: $(rustc --version)"
}

ensure_gtk4_layer_shell() {
  if pkg-config --exists gtk4-layer-shell-0 2>/dev/null; then
    log "gtk4-layer-shell: $(pkg-config --modversion gtk4-layer-shell-0)"
    return 0
  fi
  if [[ "${METIS_LAYER_SHELL_FROM_SOURCE:-1}" != "1" ]]; then
    die "gtk4-layer-shell-0 not found via pkg-config after package install.
Install libgtk4-layer-shell-dev (Ubuntu / Debian) or gtk4-layer-shell (Arch),
or set METIS_LAYER_SHELL_FROM_SOURCE=1 to build it from source."
  fi
  log "Building gtk4-layer-shell $GTK4_LAYER_SHELL_TAG from source…"
  local src="/tmp/gtk4-layer-shell-metis"
  GTK4_LAYER_SHELL_TAG="$GTK4_LAYER_SHELL_TAG" \
    "$WORKSPACE/scripts/fetch-gtk4-layer-shell.sh" "$src"
  (
    cd "$src"
    meson setup build --prefix=/usr/local -Dexamples=false -Ddocs=false -Dtests=false
    ninja -C build
    sudo ninja -C build install
  )
  if [[ -d /usr/local/lib/x86_64-linux-gnu ]]; then
    echo /usr/local/lib/x86_64-linux-gnu | sudo tee /etc/ld.so.conf.d/gtk4-layer-shell.conf >/dev/null
  fi
  sudo ldconfig
  export PKG_CONFIG_PATH="/usr/local/lib/x86_64-linux-gnu/pkgconfig:/usr/local/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
  pkg-config --exists gtk4-layer-shell-0 || die "gtk4-layer-shell still missing after source build"
  log "gtk4-layer-shell: $(pkg-config --modversion gtk4-layer-shell-0)"
}

ensure_gtk_floor() {
  local gtk
  gtk="$(pkg-config --modversion gtk4 2>/dev/null || true)"
  [[ -n "$gtk" ]] || die "gtk4 not found via pkg-config (install the GTK 4 development package)"
  version_ge "$gtk" "4.22" || die "GTK $gtk is too old; Metis needs GTK >= 4.22."
  log "GTK: $gtk"
  local layer
  layer="$(pkg-config --modversion gtk4-layer-shell-0 2>/dev/null || true)"
  version_ge "${layer:-0}" "1.3" || die "gtk4-layer-shell ${layer:-?} is too old; Metis needs >= 1.3."
  # libavcodec 62 = FFmpeg 8.0 (Metis Remote encode / Viewer decode).
  local avcodec
  avcodec="$(pkg-config --modversion libavcodec 2>/dev/null || true)"
  version_ge "${avcodec:-0}" "62" || die "libavcodec ${avcodec:-?} is too old; Metis needs FFmpeg >= 8.0 (libavcodec 62)."
}

warn_mixed_install() {
  if [[ -x /usr/bin/metis-compositor && -x /usr/local/bin/metis-compositor ]]; then
    log "WARNING: both /usr and /usr/local Metis binaries exist."
    log "  Prefer one install: metis-desktop .deb (/usr) OR ./install.sh (/usr/local)."
  fi
  if dpkg -l metis 2>/dev/null | grep -q '^ii'; then
    if ! dpkg -l metis-desktop 2>/dev/null | grep -q '^ii'; then
      log "WARNING: package 'metis' is installed — on Ubuntu that may be the unrelated"
      log "  graph-partitioning tool, or an old Metis desktop package name. Prefer metis-desktop."
    fi
  fi
}

# --- main --------------------------------------------------------------------

[[ -x "$RUN_METIS" || -f "$RUN_METIS" ]] || die "missing $RUN_METIS (run from Metis repo root)"
[[ -d "$DEPS_DIR" ]] || die "missing $DEPS_DIR"

# Workspace crate SemVer (GitHub tags like v0.1.0.18 → Cargo 0.1.18 via
# scripts/sync-version.sh / sync-versions.sh). From-source installs use whatever
# is currently in metis-os-workspace/Cargo.toml — sync before tagging a release.
METIS_CARGO_VER="$(python3 - "$WORKSPACE/Cargo.toml" <<'PY'
import re, sys
text = open(sys.argv[1]).read().splitlines()
in_wp = False
for line in text:
    if line.startswith("["):
        in_wp = line.startswith("[workspace.package]")
    if in_wp and re.match(r"^version\s*=", line):
        m = re.search(r'"([^"]+)"', line)
        print(m.group(1) if m else "")
        break
PY
)"
if [[ -n "${METIS_CARGO_VER:-}" ]]; then
  log "Metis workspace version: ${METIS_CARGO_VER} (product tag style 0.1.0.N → sync with scripts/sync-version.sh)"
fi

DEPS_FILE="$(resolve_deps_file)"
log "Distro: ${PRETTY_NAME:-$ID $VERSION_ID}"
log "Deps profile: $(basename "$DEPS_FILE")"
# shellcheck disable=SC1090
. "$DEPS_FILE"

PKG_FAMILY="$(basename "$DEPS_FILE" .sh)"
case "$PKG_FAMILY" in
  ubuntu-*)
    pkgs=("${METIS_APT_PACKAGES[@]}")
    if [[ "$WITH_REMOTE" -eq 1 ]]; then
      pkgs+=("${METIS_APT_REMOTE[@]}")
    fi
    try_install_apt "${pkgs[@]}"
    ;;
  arch)
    pkgs=("${METIS_PACMAN_PACKAGES[@]}")
    if [[ "$WITH_REMOTE" -eq 1 ]]; then
      pkgs+=("${METIS_PACMAN_REMOTE[@]}")
    fi
    install_arch_providers
    install_pacman_packages "${pkgs[@]}"
    ;;
  *)
    die "internal: unhandled deps profile $PKG_FAMILY"
    ;;
esac

ensure_rust
ensure_gtk4_layer_shell
ensure_gtk_floor
warn_mixed_install

if [[ "$AS_PACKAGE" -eq 1 && "$DEPS_ONLY" -ne 1 ]]; then
  [[ -n "${METIS_CARGO_VER:-}" ]] || die "could not read the workspace version from Cargo.toml"
  if [[ -x /usr/local/bin/metis-compositor ]]; then
    log "WARNING: a from-source /usr/local install exists; the package installs to /usr."
    log "  Remove the old one first (sudo rm /usr/local/bin/metis-* …) to avoid mixing versions."
  fi
  PRODUCT_VER="$(product_version "$METIS_CARGO_VER")"
  case "$PKG_FAMILY" in
    arch) install_arch_package "$PRODUCT_VER" ;;
    ubuntu-*) install_ubuntu_package "$PRODUCT_VER" ;;
  esac
  log ""
  log "Done. Log out and pick **Metis** at the greeter (GDM/SDDM/…)."
  exit 0
fi

if [[ "$DEPS_ONLY" -eq 1 ]]; then
  log "Deps-only complete. Build/run with:"
  log "  cd metis-os-workspace/metis-shell && ./run-metis.sh --install-session"
  exit 0
fi

log "Building release and installing session to /usr/local…"
export PKG_CONFIG_PATH="${PKG_CONFIG_PATH:-}"
cd "$WORKSPACE/metis-shell"
./run-metis.sh --install-session

log ""
log "Done. Log out and pick **Metis** at the greeter (GDM/SDDM/…)."
log "Nested dev session (optional): ./run-metis.sh --session"
