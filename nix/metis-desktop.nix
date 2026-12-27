{
  lib,
  rustPlatform,
  pkg-config,
  gtk4,
  gtk4-layer-shell,
  libadwaita,
  graphene,
  pango,
  cairo,
  glib,
  libpulseaudio,
  libopus,
  alsa-lib,
  libinput,
  seatd,
  libgbm,
  libdrm,
  libglvnd,
  libxkbcommon,
  wayland,
  libdisplay-info,
  pam,
  pipewire,
  lcms2,
  wayland-protocols,
  libei,
  openssl,
  aws-lc,
  sqlite,
  mesa,
  ffmpeg,
  freerdp,
  webkitgtk_6_0,
  gettext,
  poppler-utils,
  makeWrapper,
  wrapGAppsHook4,
  addDriverRunpath,
  src,
}:

let
  workspace = lib.importTOML ../metis-os-workspace/Cargo.toml;
in

assert lib.assertMsg (lib.versionAtLeast rustPlatform.rust.rustc.version workspace.workspace.package.rust-version)
  "metis-desktop needs rustc >= ${workspace.workspace.package.rust-version} (workspace rust-version); use a newer nixpkgs";
assert lib.assertMsg (lib.versionAtLeast gtk4.version "4.22")
  "metis-desktop needs GTK >= 4.22 (gtk4-rs feature v4_22)";
assert lib.assertMsg (lib.versionAtLeast gtk4-layer-shell.version "1.3")
  "metis-desktop needs gtk4-layer-shell >= 1.3";
assert lib.assertMsg (lib.versionAtLeast ffmpeg.version "8.0")
  "metis-desktop needs FFmpeg >= 8.0 (ffmpeg-next 9)";

rustPlatform.buildRustPackage rec {
  pname = "metis-desktop";
  inherit (workspace.workspace.package) version;

  inherit src;
  sourceRoot = "${src.name or "source"}/metis-os-workspace";

  cargoLock = {
    lockFile = ../metis-os-workspace/Cargo.lock;
    # smithay / smithay-drm-extras are git dependencies pinned by rev in
    # Cargo.lock; fetch them from the lock instead of hand-kept outputHashes.
    allowBuiltinFetchGit = true;
  };

  nativeBuildInputs = [
    pkg-config
    gettext
    makeWrapper
    wrapGAppsHook4
    rustPlatform.bindgenHook
    addDriverRunpath
  ];

  buildInputs = [
    gtk4
    gtk4-layer-shell
    libadwaita
    graphene
    pango
    cairo
    glib
    libpulseaudio
    libopus
    alsa-lib
    libinput
    seatd
    libgbm
    libdrm
    libglvnd
    libxkbcommon
    wayland
    libdisplay-info
    pam
    pipewire
    lcms2
    wayland-protocols
    libei
    openssl
    # rustls / Quinn crypto: nixpkgs' cargo hook sets AWS_LC_SYS_USE_SYSTEM=1.
    aws-lc
    # rusqlite (search tags, shell): the cargo hook links system libs, not `bundled`.
    sqlite
    mesa
    # metis-encode (Metis Remote): libavcodec VAAPI / NVENC / x264 / SVT-AV1 + swscale.
    ffmpeg
    # metis-rdp-host: FreeRDP shadow server (portal ScreenCast capture).
    freerdp
    # metis-greeter IdP sign-in page (WebKitGTK 6).
    webkitgtk_6_0
  ];

  # Same binary set as scripts/package-deb.sh and the Arch PKGBUILD.
  cargoBuildFlags = [
    "-p" "metis-compositor"
    "-p" "metis-shell"
    "-p" "metis-settings"
    "-p" "metis-portal"
    "-p" "metis-remote"
    "-p" "metis-rdp-host"
    "-p" "metis-polkit-agent"
    "-p" "metis-viewer"
    "-p" "metis-screenshot"
    "-p" "metis-gaming"
    "-p" "metis-encode"
    "-p" "metis-rudp-host"
    "-p" "metis-secretsd"
    "-p" "metis-indexd"
    "-p" "pam-metis"
    "-p" "metis-authctl"
    "-p" "metis-greeter"
  ];

  doCheck = false;

  postPatch = ''
    patchShebangs scripts assets/metis-session
  '';

  # One install layout for every distro: stage the FHS tree like the .deb /
  # PKGBUILD, then lift usr/ into $out.
  postInstall = ''
    fake_target="$TMPDIR/metis-target"
    mkdir -p "$fake_target"
    ln -s "$out/bin" "$fake_target/release"
    STAGE="$TMPDIR/metis-stage" WORKSPACE="$PWD" CARGO_TARGET_DIR="$fake_target" \
      PREFIX_LIBDIR=usr/lib PAM_FLAVOR=none \
      PAM_METIS_SO="$out/lib/libpam_metis.so" \
      bash scripts/stage-fhs.sh
    rm -rf "$TMPDIR/metis-stage/usr/bin"
    cp -a "$TMPDIR/metis-stage/usr/." "$out/"
    install -Dm755 assets/metis-session "$out/bin/metis-session"
    rmdir "$out/lib" 2>/dev/null || true

    substituteInPlace "$out/share/wayland-sessions/metis.desktop" \
      --replace-fail "=metis-session" "=$out/bin/metis-session"
    substituteInPlace "$out/share/metis/dbus-1/services/org.freedesktop.secrets.service" \
      --replace-fail "Exec=/usr/bin/metis-secretsd" "Exec=$out/bin/metis-secretsd"
    substituteInPlace "$out/share/polkit-1/actions/org.metis.policy" \
      --replace-fail "/usr/bin/metis-remote" "$out/bin/metis-remote" \
      --replace-fail "/usr/bin/metis-authctl" "$out/bin/metis-authctl"
    substituteInPlace "$out/bin/metis-session" \
      --replace-fail ": # metis-share-dirs" "metis_prepend_data_dir \"$out/share/metis\""
  '';

  # Wrap only the session entry point and the standalone GTK apps (GSettings
  # schemas, icons, pixbuf loaders). The compositor, polkit agent and
  # metis-remote stay unwrapped: they're found by exact name / pkexec path.
  dontWrapGApps = true;

  postFixup = ''
    # libEGL / libxkbcommon / libwayland-client are dlopen()ed (smithay, winit),
    # and GPU drivers live in /run/opengl-driver on NixOS. Runs before wrapping:
    # wrapProgram moves the ELF to a hidden .<name>-wrapped file.
    for f in "$out"/bin/* "$out"/libexec/*; do
      if isELF "$f"; then
        patchelf --add-rpath "${lib.makeLibraryPath [ libglvnd libxkbcommon wayland ]}" "$f"
        addDriverRunpath "$f"
      fi
    done

    for bin in metis-session metis-settings metis-viewer metis-screenshot metis-greeter; do
      wrapProgram "$out/bin/$bin" "''${gappsWrapperArgs[@]}" \
        --prefix PATH : ${lib.makeBinPath [ poppler-utils ]}
    done
    wrapProgram "$out/bin/metis-indexd" --prefix PATH : ${lib.makeBinPath [ poppler-utils ]}
  '';

  passthru.providedSessions = [ "metis" ];

  meta = {
    description = "Metis Wayland desktop environment";
    homepage = "https://github.com/digitalexpl0it/Metis";
    license = lib.licenses.mit;
    platforms = lib.platforms.linux;
    mainProgram = "metis-session";
  };
}
