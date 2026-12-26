# shellcheck shell=bash
# Metis build + session packages for Arch Linux.

METIS_LAYER_SHELL_FROM_SOURCE=0

METIS_PACMAN_PACKAGES=(
  base-devel
  rust
  pkgconf
  openssl
  clang
  curl
  git
  gettext
  gtk4
  libadwaita
  gtk4-layer-shell
  libpulse
  alsa-lib
  opus
  libinput
  seatd
  mesa
  libdrm
  libdisplay-info
  pam
  # metis-greeter: identity provider sign-in page (WebKitGTK 6).
  webkitgtk-6.0
  pipewire
  lcms2
  wayland
  wayland-protocols
  libei
  kitty
  gnome-keyring
  xdg-desktop-portal
  xdg-desktop-portal-gtk
  tesseract
  tesseract-data-eng
  ffmpeg
  libva
  # metis-rdp-host links libfreerdp-server; Viewer launches the FreeRDP client.
  freerdp
  # GPU names in Settings → Metis Remote → Encode GPU.
  hwdata
  nftables
  polkit
  # Runtime hosts Metis shells out to / talks to over D-Bus (not build-only).
  networkmanager
  networkmanager-openvpn
  upower
  bluez
  packagekit
  pipewire-pulse
  wireplumber
  # Phase 20 §A — Wayland IME (Fcitx5 preferred).
  fcitx5
  fcitx5-gtk
  fcitx5-qt
  fcitx5-configtool
)

METIS_PACMAN_REMOTE=(
  gnome-remote-desktop
)
