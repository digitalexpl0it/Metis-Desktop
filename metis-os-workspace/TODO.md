# Metis Shell — Edge Bar (v2)

**Current phase:** Phases **1–17** are complete for their shipped product bars
(Phase 17 Task View / Super+Tab shipped).
**2026-09-27 engineering review** folded into **Urgent priorities** (portal
consent + Mutter lock/EIS gates) and **Engineering review backlog**
(security P1/P2, perf/resources, maintainability).
**Phase 18** (security / IPC / isolation polish) **A–D complete** 2026-08-08;
§E: colour management UAF stays track-only; **MultiRenderer** Wave A/B/C landed
(blur/HDR/LUT on Multi; transfer fail-fallback) — see **Urgent priorities**.
**Phase 19** (Gaming Setup UX — guided drivers + first-run polish) shipped
2026-08-08 — see Phase 19 below; **per-app Gamescope UI** landed.
**Phase 20** (Desktop power-user polish — IME, scratchpads, dock display
profiles) **A–C complete** 2026-10-21; **§D handheld deferred** (no Deck/Ally
product push) — see Phase 20 below.
**Phase 21** (Visual / interaction polish — blur corner mask, kinetic scroll,
genie hit-test, ambient tint) **A–D landed** 2026-10-21 — see Phase 21 below.
**Phase 22** (Secrets identity + dock interop — vault rewrap/Prompt, wlr
foreign-toplevel management, SSH agent) **§A–C complete 2026-10-21** — see
Phase 22 below
**Phase 23** (Security hardening + RUDP host isolation — icon confused-deputy,
unlock-on-auth default off, about PATH scan, out-of-process Quinn host, fuzz,
state.rs carve) **§A–F complete 2026-10-22** — see Phase 23 below.
**Phase 24** (Metis Remote stream quality — Performance + High / Medium / Low
presets for gaming, CAD, Blender, movies, and everyday desktop) **engineering
closed 2026-10-23** (workload validation still open) — see Phase 24 below.
**Phase 25** (Metis Remote mic uplink + Viewer audio UX) **landed 2026-10-23**
— see Phase 25 below.
**Phase 26** (Desktop search + taskbar peeks — `metis-indexd` **Tantivy**
content index + tags/categories, edge-bar Files search, live window peeks)
**closed 2026-11-15** (extractors + tag polish) — see Phase 26 below. Metis
file manager deferred.
**Phase 16** (Engineering hardening) closed 2026-08-02 — PR CI quality gate,
trust-boundary tests, compositor panic triage, portal coverage, `cargo-deny`,
command-file allowlist, PERF_AUDIT refresh, shell poll D-Bus path, packaging CI
alignment. **Phase 15** (Security hardening) closed 2026-07-25 — supply-chain /
compiler, spawn + Polkit, lock/VT, capability IPC, opt-in XWayland isolation.
**Phase 15 §F stretch complete 2026-07-26** (first-party viewer, RustDesk preset,
image RDP clipboard, lock fingerprint / YubiKey niceties). **`ext-session-lock-v1`
shipped 2026-07-27** (optional third-party lockers; Metis PAM lock stays default).
**Phase 3** multi-GPU hardware validation closed 2026-07-26 on hybrid
iGPU+dGPU (HDMI projector, gaming PRIME, input). **Phase 5** (Display pipeline)
closed 2026-07-25 with HDR H1–H3 and Stage 2 GLES 3D-LUT colour; 2026-07-26
stretch added BT.2020 encode + HLG path and VT LUT invalidate. Default-on
`wp_color_management_v1` remains deferred (upstream wayland-rs **server/sys**
ObjectData UAF — see Phase 5 §B). **Phase 8** (i18n) complete 2026-07-24.
**Phase 7** (remote access security closeout) complete 2026-07-25. See
individual phase sections for deferred follow-ups.

---

## Urgent priorities (updated 2026-10-20)

Active front-of-queue work. Phase history stays in the sections below.
Security items from the **2026-09-27 code review** sit above product stretch.
**Desktop maturity** backlog (crash recovery, colour protocol, interop, widgets)
is tracked under **Product backlog — Desktop maturity** below.

### Security — do first

- [x] **S1. Portal capture consent** — xdg ScreenCast / Screenshot show a
      layer-shell Allow/Deny dialog before capture (`metis-portal` `consent.rs`).
      Session allowlist per app; `METIS_PORTAL_AUTO_APPROVE=1` for CI. (2026-09-27)
- [x] **S2. Mutter ScreenCast honour session lock** — on `BeginCaptureOverlay`
      rejection, abort and destroy the PipeWire stream (no pump). (2026-09-27)
- [x] **S3. Gate Mutter `ConnectToEIS`** — requires started Remote Desktop
      session **and** `remote.json` `enabled`; otherwise AccessDenied/Failed.
      (2026-09-27)

### Product (promoted 2026-09-20)

- [x] **1. GLES `MultiRenderer` / zero-copy cross-GPU path** — **Wave A/B/C
      (2026-10-03):** hybrid outputs present via `GpuManager::renderer`
      MultiRenderer (`hybrid_multi`) with textured SSD, blur
      (`HybridTexShaderElement` via MultiFrame→GlesFrame), HDR decode, and
      same-node offscreen LUT/HDR encode. `cross_gpu` full-frame transfer is
      fail-fallback only (ExportMem still available).
      → Wave 3a, Phase 3 multi-GPU notes, Phase 18 §E.
      *(dmabuf transfer 2026-09-27; MultiRenderer Wave A/B/C 2026-10-03)*
- [x] **2. True per-surface HDR decode** (2026-10-20 close-out) — mixed
      SDR+HDR on HDR outputs uses a Rec.709 **scene-linear** composite (HDR
      decode + SDR client/wallpaper/layer-shell lift, linear SSD + blur +
      night-light/battery-dim taps; prefer float/10-bit FBO) with BT.2390 EETF
      at encode (knee + fixed dark-room black lift); Stage-2 ICC uses a linear
      Rec.709→display atlas on the float path (sRGB atlas elsewhere);
      scroll/genie crop on GLES and hybrid Multi. Falls back to display-referred
      sRGB decode when float/10-bit is unavailable or the panel is SDR. HDR-only
      / fullscreen still pass-through (night light skipped only on that path).
      **Still deferred (not part of #2):** default-on `wp_color_management_v1`
      (blocked on wayland-rs#949; keep `METIS_COLOR_MGMT=1` opt-in) — Wave
      **3b** / maturity **M2**.
      → Phase 5 §B. *(decode 2026-09-27; crop+decode + tone-map + float
      scene-linear + BT.2390/chrome 2026-10-03; ICC + layer/night-light
      2026-10-10; EETF black-lift + docs close-out 2026-10-20)*
- [x] **3. Metis-native remote host** — **Landed (2026-10-03…2026-10-11):**
      **RUDP** Phases 1–8 + clipboard/audio/HW decode/AV1/packet queue;
      **Metis native RDP** via `metis-rdp-host` (portal ScreenCast + FreeRDP;
      **default** on **Remote access** as of M5). **2026-10-10:** RUDP auth
      rate-limit/lockout, unlock-on-connect policy, LAN fail-closed, pause
      stream while locked. **2026-10-11:** RUDP protocol **v3** multi-monitor
      (`DesktopLayout` / `SubscribeOutputs` / per-output streams; Viewer
      multi-window + `--monitor` / `--all-monitors`); native RDP credential
      parity (stdin → runtime password file); software AV1 encode
      (`libsvtav1`/`libaom-av1`; Settings Encoder → Software; Auto+AV1 ladder
      HW AV1 → soft AV1 → HW H.264/HEVC).
      → Wave 4c, Phase 7 §B RUDP-Stream, Phase 15 §F, maturity **M5**,
      [`docs/decisions/remote-host-native-vs-grd.md`](../docs/decisions/remote-host-native-vs-grd.md).
- [x] **4. Per-Steam-appid Gamescope profile UI** — Settings → Gaming editor for
      `gamescope_profiles`; Metis spawn wraps matching `-applaunch` /
      `steam://rungameid` with sanitized `gamescope [flags] --`. Big Picture
      still uses `gamescope_big_picture`.
      → Phase 19 §C. *(landed 2026-09-27)*

**Suggested order:** S1–S3 + MultiRenderer **1** + HDR float scene **2** landed
→ colour protocol default-on (**3b** / **M2**, blocked) or engineering backlog;
Gamescope **4** and native remote **3** landed.
**Phase 26 landed 2026-11-14** (Tantivy desktop search + tags + taskbar peeks).
Phase 24/25 **live validation** still human/two-machine (Gaming / CAD / Blender /
Movie / Everyday + mic allow/deny/lock / Sound mute); agent prep 2026-11-14
installed session + audio/protocol smoke. Webcam / AEC deferred. Colour **M2**
still blocked on the wayland-rs#949 fix (#996 closed; fix PR #1003 opened
2026-12-20). Metis file manager **on hold**.

### Platform floor — Ubuntu 26.04 / Arch / NixOS (landed 2026-12-22)

Decision: [`docs/decisions/platform-floor.md`](../docs/decisions/platform-floor.md).

- [x] **Drop Debian 13.** Floor raised to GTK 4.22 (`v4_22`), gtk4-layer-shell
      1.3 (`v1_3`), PipeWire 1.6 and FFmpeg 8.0, with `ffmpeg-next` 9. Removed
      the `gtk-application-prefer-dark-theme` usages in favour of
      `gtk-interface-color-scheme`.
- [x] **CI** — `quality` job in `ubuntu:26.04` with `pkg-config` floor checks;
      `arch` job (clippy + tests on rolling); `nix flake check` is blocking;
      `scripts/check-arch-pkgbuilds.sh` keeps the PKGBUILDs in sync.
- [x] **Release** — `release.yml` (renamed from `release-deb.yml`): Ubuntu
      `.deb` plus Arch `.pkg.tar.zst` with a `pacman -U` smoke test.
- [x] **Arch** — PKGBUILD fixes (polkit agent, `PAM_FLAVOR=arch`,
      `git ls-files` local staging), `metis-desktop-git`, `./install.sh --pkg`,
      and the VM guide [`docs/ARCH.md`](../docs/ARCH.md).
- [x] **NixOS** — `allowBuiltinFetchGit`, `providedSessions`, wrapped GTK apps,
      store-path rewrites, `nixosModules.default` with a package default,
      `hardwareVideoEncode`, `module-eval` flake check, committed `flake.lock`.
- [ ] **AUR upload** — publish `metis-desktop` / `metis-desktop-git` (needs a
      maintainer AUR account; steps in `docs/PACKAGING.md`).
- [ ] **Arch hardware pass** — after VM testing: DRM session, VAAPI/NVENC
      encode, HDR, suspend/resume on real Arch hardware.

### Product backlog — Themes, icons, default apps (2026-10-18)

Cross-desktop icon themes first: Metis should consume normal Freedesktop /
GTK icon themes (the same packs users download for GNOME, KDE Plasma, XFCE,
etc. — Papirus, Tela, Candy, …). Discover `index.theme` under
`/usr/share/icons` and `~/.local/share/icons`, apply via GTK
`gtk-icon-theme-name` (and session gsettings where useful). No Metis-only pack
format; install = extract a standard theme tree; Inherits= chains resolve like
other DEs. KDE “breeze” / oxygen-style themes that ship a valid `index.theme` +
hicolor layout work the same way; reject or warn only on broken archives, not
on “wrong DE”.

- [x] **Icon / theme manager** (2026-10-19) — Settings → Desktop → **Icons**:
      select Freedesktop themes, install zip/tar/tar.gz into
      `~/.local/share/icons/<Name>/` (path-safe, requires `index.theme`), remove
      user installs only. Persist in `icons.json`; live `reload-icons`. Colour
      tokens stay in `themes/*.json`.
- [x] **Cursor themes** (2026-10-21) — Settings → Icons **Cursor theme** + size
      (16–64); `icons.json` `cursor_theme` / `cursor_size`; gsettings + compositor
      `ReloadCursors` (DRM XCursor + spawn `XCURSOR_*`).
- [x] **Default programs** (2026-10-19) — Settings → System → **Default
      applications** (browser, files, terminal, mail, images, audio, video, PDF)
      via `xdg-mime` / `xdg-settings`; Menu terminal / file manager stay aligned.
- [x] **Custom app icons** (2026-10-19) — per-`desktop_id` overrides in
      `icons.json`; menu / taskbar honour before `.desktop` Icon=.
- [x] **Custom Metis DE / brand icons** (2026-10-19) — launcher + Settings PNG
      paths in `icons.json` (home/XDG only); fallback to packaged assets.

**Landed order:** icon theme select → default programs → brand + per-app
overrides → install/remove packs → cursor themes.

### Product backlog — Desktop maturity (2026-10-20)

Track-and-build list from the 2026-10 maturity review. Several Gemini suggestions
were **already landed** (MultiRenderer Wave A/B/C; `metis-rdp-host`); those are
called out as residuals only. Prefer working top→bottom.

#### Reliability

- [x] **M1. Compositor session restore / crash recovery** (2026-10-20) —
      `metis-session` supervises the compositor (clean logout → greeter; unclean
      exit → in-session restart + `METIS_SESSION_RESTORE`). Debounced snapshot at
      `$XDG_STATE_HOME/metis/session-snapshot.json`; preference
      `session.json` / Settings → Startup → **Restore windows after crash**.
      Relaunch by desktop id + best-effort place (not Wayland reattach).
      Crash-loop brake (≥3 / 60s). ADR:
      [`docs/decisions/session-restore.md`](../docs/decisions/session-restore.md).
      Limits: XWayland / exclusive fullscreen / in-app state not faithfully
      restored. Complements Phase 16 panic triage.

#### Colour & display protocols

- [ ] **M2. Default-on `wp_color_management_v1`** — unblock upstream wayland-rs
      server/sys ObjectData UAF ([docs/upstream/](../docs/upstream/README.md),
      wayland-rs#949), then flip from `METIS_COLOR_MGMT=1` opt-in to default-on
      with a safe kill-switch. Same item as Wave **3b** / Urgent **#2** residual.
- [x] **M3. Fractional-scale protocol polish** (2026-10-20) —
      `wp_viewporter` + `wp_fractional_scale_v1`; `wl_compositor` v6 with
      `preferred_buffer_scale` / transform synced from primary scan-out
      (DRM/winit + output prefs). Residuals closed: `Scale::Custom` floors
      the advertised integer (`1.25` → `wl_output` 1, fractional 1.25);
      XWayland `set_client_scale` tracks the primary output’s fractional scale.

#### Interop & ecosystem

- [x] **M4. `ext-foreign-toplevel-list-v1` (and related)** (2026-10-20;
      management 2026-10-21) — list + `zwlr_foreign_toplevel_management_v1`
      (activate/minimize/maximize/fullscreen/close + state); same-euid bind
      filter. Metis taskbar stays on `metis-protocol` IPC.
      → [`docs/decisions/foreign-toplevel-list.md`](../docs/decisions/foreign-toplevel-list.md)
      / Phase 22 §B.
- [x] **M5. MetisNative RDP GA** (2026-10-20) — multi-monitor virtual-desktop
      atlas (`rdp-layout.json` + multi-stream ScreenCast); FreeRDP
      `EnumMonitors`; MetisNative session autostart without `grdctl`;
      packaging/QA checklist; **`RemoteBackend` default = MetisNative**
      (GRD opt-in). Native host audio/clipboard still absent (use GRD/RUDP).
      → Wave **4c** / [`docs/decisions/remote-host-native-vs-grd.md`](../docs/decisions/remote-host-native-vs-grd.md).

#### Graphics residuals

- [x] **M6. MultiRenderer edge polish** (2026-10-20) — Wave A/B/C residual:
      documented known hybrid limits (PERF_AUDIT / USER_GUIDE); skip Multi while
      locked; rate-limited Multi→transfer→local warns with `CrossGpuStats`;
      stale README/udev Wave C wording fixed. Not a rewrite.
      → Wave **3a** residual.

#### Widget extensibility

- [x] **M7. Sandboxed widget WASM (Extension API v2)** (2026-10-20) —
      Wasmtime host (`metis-widget-wasm`); ADR + ABI + authoring docs; `api: 2`
      manifest `wasm.module`, node `id`, `wasm_event`; shell desktop-widgets
      instantiate/tick/effects; example `com.metis.example.wasmstatus`.
      Kill-switch `METIS_WIDGET_WASM=0`. v1 JSON + helpers unchanged.
      → Wave **2** / Phase 14 §E.2.

**Suggested order:** **M1**/**M3**–**M7** + Urgent **#2** HDR landed → **M2**
when upstream allows.

**Related next product phases:** **Phase 20** (IME / scratchpads / dock display
profiles / handheld power deepen) and **Phase 21** (visual / interaction polish)
— opened 2026-10-21; not maturity M-items.

---

## Engineering review backlog (2026-09-27)

Standing review across security, performance/resources, and maintainability.
Not all items are urgent; tick as capacity allows. Cross-links: [`SECURITY.md`](../SECURITY.md),
[`docs/PERF_AUDIT.md`](../docs/PERF_AUDIT.md).

### Security (P1 / P2)

- [x] **Fail-closed secret / capture paths** (2026-10-03) — never fall back to
      `/tmp` for password files, VPN passwd files, or screenshot PNGs when
      `XDG_RUNTIME_DIR` is missing (`metis-remote` `pkhelpers`, portal
      `capture/mod.rs`, shell/settings VPN helpers). Match protocol’s
      fail-closed runtime dir.
- [x] **Biometric unlock vs empty PAM** (2026-10-03) — `PAM_DISALLOW_NULL_AUTHTOK`
      on authenticate/acct; empty lock submit only when fingerprint/YubiKey
      cues are present (`lock.rs`, `pam_auth.rs`).
- [x] **Clipboard `image_path` allowlist** (2026-10-03) — `SetClipboard` only
      reads under `$XDG_RUNTIME_DIR` or Metis state/cache roots.
- [x] **Portal / screensaver panic hygiene** (2026-10-03) — soft-fail poisoned
      screensaver owner locks + screencast pump thread spawn (no
      `unwrap`/`expect` panic path).
- [x] **Session Secret Service story** (2026-10-07) — `metis-secretsd` owns
      `org.freedesktop.secrets` when the bus is free (encrypted vault under
      `$XDG_DATA_HOME/metis/secrets/`); leave third-party owners alone; portal
      `Secret=` unpinned; gnome-keyring is Suggests/fallback only. Decision:
      [`docs/decisions/secret-service-provider.md`](../docs/decisions/secret-service-provider.md).
- [x] **Secrets PAM vault + portal Secret** (2026-10-20) — vault format v2
      (`vault.wrap` Argon2id + ChaCha20Poly1305; migrate/delete legacy
      `vault.key`); daemon starts locked; `UnlockWithPassword` via PAM
      (`metis` → `system-login` → `login`); shell unlock prompt; fail-closed
      search/get until unlocked. `metis-portal`
      `org.freedesktop.impl.portal.Secret` + packaging pin. Residual: SSH agent;
      SS prompt/ACL parity; re-wrap after login password change.

### Performance / resources

- [x] **ScreenCast MemFd path** (2026-10-03) — DmaBuf success path skips mmap
      `to_vec`; MemFd BGRx convert uses row `copy_from_slice` + opaque alpha
      (`metis-portal` capture session/pump).
- [x] **Throttle DRM housekeeping** (2026-10-03) — `on_battery()` sysfs sample
      throttled to 2 s inside `BatteryDimRuntime` (16 ms heartbeat kept for IPC /
      reap / FX).
- [x] **Portal / polkit watchdogs** (2026-09-30) — portal watchdog backoff +
      terminate stale owner when Mutter ScreenCast is missing (avoids NameTaken
      spawn-storm). ashpd `build_with_connection` blocks on `connection.closed()`;
      Mutter / PowerProfile / screensaver register *before* that await so GRD
      sees capture APIs.
      when D-Bus name claim is slow (`metis-compositor` `main.rs`).
- [x] **Pause NC timers when closed** (2026-10-03) — 1 s date/world + 500 ms
      calendar `try_recv` armed only while the notification center is open.
- [x] **Refresh `PERF_AUDIT.md`** (2026-10-07) — four-bin `release` **~53.6 MiB**
      (was ~40 MiB Jun); `release-small` ~42.9 MiB; DRM idle with Cursor ~6% one
      core compositor / <1% shell; portal capture-test ~0.13 s. Residual:
      continuous ScreenCast + `perf top` (needs OBS/GRD +
      `perf_event_paranoid`≤2); empty-desktop idle.
- [x] **Shell poll D-Bus dirty + fewer forks** (2026-10-07) — BlueZ/UPower
      dirty wakes; UPower via zbus; gate `bluetoothctl info` / `solaar`; stretch
      nmcli heartbeat when NM watcher is alive.
- [x] **Shell poll BlueZ OM + libpulse** (2026-10-20) — inventory / power /
      battery via `org.bluez` ObjectManager + `Battery1`; volume/mute/defaults
      via in-process libpulse worker + `AUDIO_DIRTY` (no bar/HW `pactl` /
      `bluetoothctl` forks). Optional Solaar CLI overlay kept. Residual:
      equalizer monitor source still resolves default sink via one-shot `pactl`
      when needed.

### Code quality / maintainability

- [x] **Layer-shell popover invariant** (2026-10-07) — Folders desktop-widget
      menus + clipboard settings nest use `autohide(false)` +
      `register_bar_popover` + idle `popup`; CI
      `scripts/check-layer-shell-popovers.sh` bans `autohide(true)` in
      `metis-shell`. Residual: tooltips / nested `Popover` under NC/calendar/toast.
- [x] **Config load/save helpers** (2026-10-07) — shared
      `persist::write_json_atomic` / `write_bytes_atomic` for all
      `~/.config/metis/*.json` saves; calendars/clocks no longer rewrite on
      parse failure (seed only when missing). `bar` migrate once-guard unchanged.
- [x] **Split `state.rs`** (2026-10-07) — X11 lifecycle → `xwayland.rs`; geometry →
      `window_geometry.rs`; desk/scroll/workspaces → `desk.rs` (`OutputDesk`
      re-exported from `state`).
- [x] **`state.rs` spawn / IPC / bar reflow extract** (2026-10-20) —
      `spawn.rs`, `ipc_handlers.rs`, `bar_reflow.rs` (mechanical; no behavior
      change). Residual: `state.rs` still ~4.5k → **Phase 23 §F** extracted
      RUDP session glue to `rudp_session.rs` (~4.3k residual).
- [x] **Split / share CSS** (2026-10-08) — `metis-config` `css/` modules;
      Settings uses `build_settings_app_stylesheet` (opaque + appearance
      preview + chrome) instead of the shell sheet; shared
      `resolve_ui_theme` / `resolve_ui_theme_for_mode` across shell /
      settings / viewer / screenshot / polkit-agent. Residual: controls
      dedup into `controls.rs`; Viewer/Screenshot/Polkit sheets still local.
- [x] **Break up large UI modules** (2026-10-08) — onboarding; dashboard
      (`lifecycle`/`panel`/`processes`); bar (`geometry`/`autohide`/`lifecycle`);
      menu → `widgets/menu/`; settings `network`/`desktop_widgets`/`gaming`
      directories; screenshot `editor/`. Residual: secondary fat widgets
      (`sys`/`tray`/`tasks`/clock calendar) not in this bullet.
- [x] **Test floor** (2026-10-10) — watched-config migrate/sanitize fixed-points
      (`bar`, desktop widgets, dashboard, startup, screenshot, keybinds,
      updates, decorations); shell poll/tray_menu/tray geometry helpers;
      settings net/bluetooth/proxy parsers; compositor layer-popup grab skip
      + outside-press dismiss matrix (`popup_grab_allowed_for_root_kind`,
      `should_close_shell_popovers_on_press`).
- [x] **`cargo deny` tighten** (2026-10-10) — `multiple-versions = "deny"` with
      `[bans.skip]` snapshot of current lockfile duplicates; `unmaintained` /
      `unsound` scope `all` with documented `[advisories.ignore]` for
      Smithay/`paste`, fontdue/rustybuzz (both since removed), opus/`audiopus_sys`, and
      reed-solomon (`instant`/`lru`). Residual: shrink skips/ignores when those
      trees upgrade (cargo-deny 0.20 uses scopes, not warn/deny lints).
- [x] **Dependency security hardening** (2026-12-20) — `cargo update`; rustls
      on `aws-lc-rs` with hybrid post-quantum key exchange; zbus 6 / oo7 0.7 /
      ashpd 0.14 (clears zvariant/zbus_names advisories; portal backends gain
      caller authorization); tantivy 0.27 (clears `lru` 0.12 unsound) with
      self-healing index on format skew; Smithay `ac5991e`; `rustybuzz` removed;
      RustCrypto `sha2` 0.11 / `argon2` 0.6 / `chacha20poly1305` 0.11 with a
      vault known-answer test; vault / portal key material straight from
      `getrandom`; daily scheduled `cargo deny check advisories` in CI.
      Remaining ignores carry their rationale in `deny.toml`: `paste`
      (pixman), `audiopus_sys` (kept for distro
      libopus), `instant` / `lru` 0.7 (RUDP FEC wire format), chrono.

---

## Optional stretch (Waves 1–4)

Sequenced leftover stretch after Phases 1–15. See plan *Optional stretch backlog*.

### Wave 1 — Dim on battery
- [x] Compositor overlay from `power.json` → `dim_on_battery` + AC/battery poll
- [x] Skip when HDR-active; live-reload; USER_GUIDE / CHANGELOG

### Wave 2 — Widget §E.2 helpers
- [x] Pack `helper` manifest + argv-only spawn + `{helper.*}` + example pack
- [x] In-process **WASM** (M7, 2026-10-20) — Wasmtime + `api: 2` host ABI
      (Rhai/Lua declined)

### Wave 3 — Graphics
- [x] **3a** Primary→secondary transfer for hybrid outputs (CPU readback path;
      local+no-blur fallback). **2026-09-27:** prefer GBM dmabuf bind/import
      (CPU ExportMem fallback). **2026-10-03 Wave A/B/C:** MultiRenderer hybrid
      with SSD/blur/HDR/LUT; `cross_gpu` fail-fallback only.
- [ ] **3b** Default-on `wp_color_management_v1` — **blocked** on upstream
      wayland-rs server/sys ObjectData UAF; keep `METIS_COLOR_MGMT=1` opt-in
      ([docs/upstream/](../docs/upstream/README.md)) — see maturity **M2**
- [x] **3c** Per-surface HDR **pass-through** into encode path (PQ/HLG hints;
      mixed SDR+HDR). **Landed (2026-09-27 / 2026-10-03 / 2026-10-10 /
      2026-10-20):** per-window PQ/HLG decode (scroll/genie crop) + float
      scene-linear on HDR outputs (windows/wallpaper/SSD/blur/layer-shell) +
      BT.2390 EETF encode (knee + black lift) + HDR-only pass-through;
      linear-aware Stage-2 ICC + night-light/battery-dim on encode (not
      HdrOnly). Colour-protocol default-on remains Wave **3b** / **M2**.

### Wave 4 — Remote
- [x] **4a** `metis-remote rustdesk status|enable|disable` + firewall/Polkit +
      Settings; MetisNative is now the Remote access default (**M5**)
- [x] **4b** Decision doc:
      [`docs/decisions/remote-host-native-vs-grd.md`](../docs/decisions/remote-host-native-vs-grd.md)
- [x] **4c** Wayland/portal-backed FreeRDP host — `metis-rdp-host` (ScreenCast +
      PipeWire + FreeRDP) landed 2026-10-03; Viewer polish 2026-09-27; RUDP
      Phases 1–8; multi-monitor atlas + autostart + **MetisNative default**
      2026-10-20 (**M5**). See
      [`docs/decisions/remote-host-native-vs-grd.md`](../docs/decisions/remote-host-native-vs-grd.md).

### Wave 5 — Session startup
- [x] `startup.json` — global enable + ordered desktop ids + per-entry enable/delay
- [x] Settings → System → **Startup** — master toggle, list, app picker (no custom CLI)
- [x] Compositor delayed one-shot spawn after shell (~2s); skip if onboarding incomplete
- [x] USER_GUIDE / CHANGELOG / config table
- [x] Portal `Background.enable_autostart` — confined Flatpak entries stored
      as `portal` entries in `startup.json` (flock shared with Settings),
      launched via `flatpak run --command=…`; Settings shows an
      "Added by the app" chip

### Wave 6 — Edge bar polish
- [x] `bar_fill` — theme / solid / gradient + direction
- [x] `length_percent` — centered strip 40–100%
- [x] Auto-hide with peek + delay; force-show on popover / Control Center / NC
- [x] While auto-hidden: snap/maximize fill the edge; reseat on show
- [x] Settings Edge bar controls + USER_GUIDE / CHANGELOG

---

## Phase 1 — Edge bar

- [x] `bar.json` config — position (top/bottom/left/right), height/width, opacity, widget order
- [x] Live reload when `bar.json` changes (cosmetic edits apply in place; full
      rebuild only when widgets, position, displays, clock format, or workspace
      count change)
- [x] Bar position — top/bottom/left/right dropdown (Settings → Appearance → Edge bar);
      exclusive zone, pill flush-to-edge, and popover/menu open direction adapt per side
- [x] Distance from edge — slider for the gap between the bar and its anchored screen edge
- [x] Edge-bar border — `bar_border` (accent gradient / solid / custom gradient + width,
      0 disables); rounded gradient via layered `background-clip`, flows along the long axis
- [x] Workspace indicator — live virtual workspaces (click a dot or `Super`+`n` to switch)
- [x] Workspace slide animation (2026-10-20) — directional horizontal slide on
      switch (bar / Super+Alt / Super+N / Task View); gated by `window_animations`
- [x] Clock popover — tabbed: calendar, world clocks, stopwatch, timer, alarms
      *(superseded by Phase 13 Notification Center)*
- [x] World Clocks — inline searchable timezone picker (up to 3 zones)
- [x] Stopwatch with scrollable lap list
- [x] Timer — movable, always-on-top layer-shell HUD with pause/close
- [x] Alarms — segmented sound selector
- [x] Battery, network, volume indicators
- [x] Bluetooth bar widget — appears when an adapter is present; popover lists
      connected devices with battery level and charging icon (UPower / HID sysfs /
      optional Solaar for Logitech HID++; BlueZ fallback); low-battery alerts
- [x] Wi-Fi icon stability — holds the last known active network during rescans so
      the signal icon does not flicker offline
- [x] Notifications popup — badge, grouped duplicates + count badge, per-kind icons,
      clear-all with slide-out animation, scrollbar, in-bar alert routing
      *(list UI moved into Phase 13 Notification Center; optional bell widget remains)*
- [x] **Clipboard history widget** — edge-bar popover listing recent clipboard
      entries (text previews + image thumbnails); click a row to recall via
      compositor IPC; history persisted to `~/.local/state/metis/clipboard.json`
      (max 50 entries; 10 MB image cap; clear-history button)
- [x] WiFi / audio popover controls
- [x] **Airplane mode** — Network overlay switch soft-blocks Wi-Fi / WWAN /
      Bluetooth (`nmcli radio all` + BlueZ); airplane bar icon; click-armed like
      the Wi-Fi radio switch (2026-11-21)
- [x] **Power profiles + brightness** — Battery overlay: Power Saver / Balanced /
      High Performance (`powerprofilesctl`) + brightness slider when backlight
      present (2026-11-21)
- [x] **Accessibility** — edge-bar icon + overlay toggles; Settings → Accessibility
      (Vision / Hearing / Mobility); `accessibility.json` (2026-11-21)
- [x] Weather widget — icon + temperature with a forecast popover (see Phase 2);
      cached snapshot re-applied after bar rebuilds (no empty flash)
- [x] System tray — collapsed popover vs pinned-on-bar modes; readable tooltips
      (SNI title / bus-name fallback); light-mode pixmap/symbolic icon rendering
- [x] Removable volumes — USB / SD / optical / ISO icons left of tray; open in
      file manager; Mount / Unlock (LUKS) / Unmount / Eject via Gio VolumeMonitor
- [x] Light-mode bar popover styling — theme-token entries, buttons, and icon
      actions in dropdown panels (clock calendar, clipboard, network, notifications)
- [x] Bundled default wallpapers (`default.png` … `default9.png`) listed in
      Settings → Background picture picker
- [x] **System wallpapers** (2026-09-19) — Settings → Background also lists
      `/usr/share/backgrounds` (and related data dirs) under a System section;
      paginated grid with async thumb decode/cache so large libraries stay
      responsive
- [x] **Settings scroll polish** (2026-09-19) — Cairo GSK default for
      `metis-settings`, strip touchpad kinetic scroll hitch, async Display
      `list_outputs`, timed compositor IPC connect (fixes multi-second freezes
      on Windows/Display under GTK 4.22 / hybrid NVIDIA)
- [x] **Settings UI 2.0** (2026-09-19) — Home overview + mini sidebar; category
      panels via GtkStack slide (not Overlay); top-drop confirm / colour / font /
      Wi‑Fi / VPN / Calendars / Remote password sheets; Network **DNS** tab;
      Wi‑Fi + Bluetooth zebra rows; Home search
- [x] **Settings quit-on-close** (2026-09-19) — window close clears chrome,
      quits unique-instance `GtkApplication`, hard-exits so page poll timers
      cannot leave a zombie `metis-settings`
- [x] **Bottom-bar + maximized freeze** (2026-09-19) — compositor
      `reclamp_maximized_geometry` compares client geometry only (CSD bbox
      overflow no longer configure-storms Settings / the bar)
- [x] **Wallpaper crossfade + fast apply** (2026-09-19) — soft-hold previous GPU
      texture while decoding; ~280 ms ease-out fade into picture / solid /
      gradient; crop-then-resize cover; `~/.cache/metis/wallpaper-rgba/` warmed
      from Settings thumbs; `ApplyBackground` off the GTK thread
- [x] Bar symbolic icons — bluetooth, clipboard, and notifications match other bar
      icons (GTK symbolic + theme text color)
- [x] Theme file watcher (live `themes/*.json` reload)
- [x] Freedesktop notification D-Bus daemon (`org.freedesktop.Notifications`)
- [x] Themeable token palette — accent + secondary accent, semantic status colors,
      `text_on_accent`, configurable shadows/glows drive the stylesheet
- [x] Bar transparency (`opacity`) + compositor backdrop blur (`blur`/`blur_radius`)
- [x] App launcher — ArcMenu-style popover off the brand icon: quick launchers +
      power actions rail, Frequent/alphabetical app list with apps-only search,
      and a pinnable apps grid; translucent panel (`menu_opacity`) with in-surface
      tooltips, dismissed synchronously on launch
  - [x] **Selectable layouts** — Metis (default = today’s menu), Whisker, ArcMenu,
        Mint via `menu.json` `style` + Settings thumbnails; optional user header,
        rail, and pinned toggles; `reload-bar` applies live
  - [x] Dedicated **Settings · Metis Menu** page — Quick launchers (configurable
        Terminal / File-manager from auto-detected installs or a custom binary path,
        persisted to `menu.json`; shell falls back to env hint → known candidates →
        `xdg-open`) plus the menu panel opacity (moved out of the Edge bar card)
  - [x] Input robustness — compositor gives the bar popover top pointer priority so
        the app list scrolls even over a window behind it; click-outside (desktop or
        another window's titlebar) reliably dismisses; type-to-search works without
        clicking the search box first (`SearchEntry` key capture, no focus grab); and
        the scroll gutter/scrollbar stay flat in dark mode (GTK variant synced to the
        active theme)
- [x] **Drag-reorder + toggle edge-bar status icons** (2026-10-18) — Settings →
      Edge bar → Status icons toggles optional widgets; on-bar drag (threshold)
      and ↑/↓ reorder persist to `bar.json` `widgets`. Migrate no longer
      force-restores removed optionals; tray/updates/volumes still cluster when
      present. Custom gradient fill respects opacity on every stop.

---

## Phase 2 — Settings app + Window decorations

A standalone `metis-settings` GTK4 toplevel (the first real window-managed
client) with a sidebar and per-domain pages, plus compositor-drawn server-side
decorations so it (and every app) gets a real titlebar.

### Shared crates
- [x] `metis-config` — pure (serde + fs, no GTK) config + theme-token types and
      stylesheet builder, shared by the shell and settings app
- [x] `metis-secrets` — shared freedesktop Secret Service (`oo7`) wrapper

### `metis-settings` shell
- [x] New `metis-settings` binary — sidebar nav + content stack, `--page` preselect
- [x] Launch from the bar launcher icon and via `metis-cmd settings [page]`
- [x] **macOS-style sidebar** (2026-06-30) — grouped sections (Displays, Desktop,
      Connectivity, Input, System), coloured icon badges, page headers with
      subtitles, inset cards, sidebar search filter, Display as default page
- [x] Appearance page — Light/Dark style chooser, accent/secondary/semantic
      colors, opacity, blur + blur radius (writes `themes/*.json` + `bar.json`,
      live reload)
- [x] Appearance page — background picker with three types: Picture (bundled +
      imported grid, "Add Picture…"), Solid colour, and Gradient (start/end +
      direction); live switch via `ApplyBackground` IPC, persisted to
      `wallpaper.json`
- [x] Background picture sources (2026-09-19) — Your pictures → Metis → System
      (`system_wallpaper_dirs` / `/usr/share/backgrounds`); pagination + async
      thumbs in Settings → Background
- [x] Network page — wired/NIC config (DHCP vs static), Wi-Fi scan/connect/forget;
      bar "wired-only" network click opens this page; **wifi_present** (2026-10-09)
      hides Wireless/DNS + bar Wi-Fi chrome on wired-only machines; eth Connect
      when no active profile
- [x] Network page — **VPN** tab (OpenVPN `.ovpn` + WireGuard `.conf` import,
      simple WireGuard create, connect/disconnect/delete via `nmcli`); dedicated
      edge-bar VPN icon + popover. Deferred: PPTP/L2TP/IPsec editors, full
      cert/MFA wizards, auto-connect-on-Wi-Fi
- [x] Calendars page — moved CalDAV/MS365 account config out of the clock popover
- [x] **Split Appearance page** — extracted Background, Edge bar, and Windows into
      separate sidebar pages under Desktop; Appearance now holds only theme mode,
      colours, and font. Per-display wallpaper lives on the new Background page
      (kept with the rest of the wallpaper controls rather than moved to Display).
      Shared plumbing sits in `pages/appearance_common.rs`; Edge bar/Windows each
      persist only their own `bar.json` fields via `update_bar`.

### Window decorations (server-side)
- [x] `zxdg_decoration_manager_v1` + `XdgDecorationHandler`; force SSD so GTK
      omits its client-side headerbar
- [x] Frame vs client geometry split — titlebar + border replace the old undrawn
      44 px grid tile-header inset
- [x] Compositor-drawn titlebar (title via `fontdue`), border, and close /
      minimize / maximize buttons
- [x] Decoration input — button actions + titlebar drag (`MoveSurfaceGrab`)
- [x] Border resize — compositor-side edge/corner hit-test (`RESIZE_MARGIN_PX`)
      starts `ResizeSurfaceGrab`, floats tiled windows out of the grid, persists
      the new geometry, and shows directional resize cursors on hover
- [x] Resize edge occlusion — auto-hide, maximized, and fullscreen windows block
      lower-window resize bands (client geometry + 12 px halo) without stealing
      titlebar/decoration input
- [x] Auto-hide titlebar pointer routing — revealed overlay chrome and permanent
      SSD border strips own pointer hits above the mapped client rect so hover and
      clicks cannot fall through to windows below
- [x] **Terminal right-click / primary-selection paste** — right/middle press
      syncs data-device + primary-selection focus before chrome handlers so
      context menus and middle-click paste work in kitty/foot on tiled, floating,
      maximized, and auto-hide-titlebar layouts
- [x] Per-app geometry memory — free-layout windows save their position/size per
      `app_id` to `~/.config/metis/windows.json` and restore it on reopen (placement
      defers until `app_id` is known so the restore isn't lost to a centered default)
- [x] Polish — rounded, anti-aliased control buttons with glyphs (× / + / −) and
      focus-aware dimming (traffic-light colors when focused, gray when not)
- [x] Snap zones / hot-spots — drag a window to a screen edge for a live
      translucent preview that drops it into half / quarter / maximize regions
      (`metis-grid::pixel_snap_target`, wired through `MoveSurfaceGrab` + winit
      overlay; computed against the usable area so the top zone clears the bar)
- [x] Theme-aware + translucent titlebar — palette follows the active light/dark
      theme (live ~1s poll), background opacity via `titlebar_opacity`, rounded
      top corners + a border that wraps under the titlebar; text/buttons stay opaque
- [x] Title pill border — flat solid pill plate ringed by a thin stroke on the
      focused window; configurable via `titlebar_pill_border` (accent gradient /
      solid / custom gradient + width) from Settings → Appearance → Windows
- [x] Window frame border — independent of the pill (`window_border`): accent
      gradient / solid / custom gradient, vertical top→bottom ramp, with a
      configurable thickness that also insets the client body (live-applied via a
      runtime `metis_grid::set_app_tile_border_px` + relayout)
- [x] Auto-hide titlebar — maximized and left/right/top-corner snaps hide the
      titlebar (client fills the footprint) and reveal it as a borderless
      translucent overlay on top-strip hover; oversized clients are re-anchored so
      the screen-edge gap survives
- [x] XWayland — spawn/manage an X11 server (`X11Wm`/`XwmHandler`) so X11-only
      apps run in the nested session alongside Wayland clients
- [x] **First-class XWayland windows** — X11 toplevels join the shared window
      registry via a `WindowSurface` enum, get a Metis server-side titlebar,
      bar-aware floating placement, move/resize/snap, focus/stacking, and
      dock/IPC events; override-redirect surfaces stay undecorated (2026-07-02).
- [x] **Electron apps prefer native Wayland** — the compositor's client-spawn env
      (and `metis-session` / `run-metis.sh --session`) set
      `ELECTRON_OZONE_PLATFORM_HINT=auto` + `CLAUDE_USE_WAYLAND=1`, since Electron's
      XWayland launch juggling is unstable under Metis (Claude Desktop "opened then
      closed"). Overridable per app (2026-07-02).
- [x] **Ozone / Chromium hybrid GPU speed** — skip `DRI_PRIME`/PRIME offload for
      Ozone clients; Auto dGPU is games-only; GBM-filter scanout dmabuf feedback;
      `--render-node-override` for compositor render node on Ozone spawns
      (GitHub Desktop Electron 32; Cursor already self-applies) (2026-10-20).
- [x] **Client xdg fullscreen** — Chromium / Firefox video fullscreen and other
      `xdg_toplevel.set_fullscreen` requests map the window to the output under
      the cursor (`fullscreen_request` / `unfullscreen_request` wired 2026-07-01).
- [x] **X11 / XWayland fullscreen** — `_NET_WM_STATE_FULLSCREEN` requests from
      X11 clients (e.g. Steam, legacy video players) map to the output the window
      is on and restore prior geometry on exit.

### Weather
Backend: **Open-Meteo** (keyless) — reuse/extend `briefing/connectors/weather.rs`
for `current` + `hourly` + `daily`, plus the Open-Meteo geocoding API for city
search. Attribution shown in the popover footer.

- [x] Bar widget — condition icon + temperature (matches reference screenshot)
- [x] Popover — current conditions (temp, label, H/L), hourly strip, saved
      locations list, attribution footer
- [x] Auto-detect location — IP geolocation (city-level, keyless ipwho.is) with
      an offline system-timezone (`zoneinfo`) fallback; 12s HTTP timeouts, cached,
      retries every 30s on failure
- [x] `weather.json` config (unit, `auto_detect`, `ip_geolocation`, locations)
- [x] Settings → Weather page — manual location override + search, multiple saved
      locations (reorder/remove), °F/°C unit toggle, IP-geolocation toggle

---

## Phase 2.5 — Taskbar / running-apps dock

A dock-style `tasks` widget on the edge bar, driven by live compositor window
state. Built for a single output now, but designed forward-compatible with the
Phase 3 per-output bars + per-output workspaces.

- [x] Protocol — `WindowInfo` gains `minimized`/`focused` (+ `output`/`workspace`
      placeholders for Phase 3); new `SetMinimized`/`ActivateWindow` commands and a
      `WindowMinimized` event; `WindowFocused` now also pushed on the event bus
- [x] Compositor — minimize/restore/activate by id (grid tiles routed through
      `set_tile_mode`, floating windows directly), focus emitted on pointer focus
- [x] Shell window-state cache (`services/windows.rs`) — folds the compositor event
      stream into a snapshot, seeded by `list_windows()` with a slow reconcile
- [x] Per-app grouping — windows grouped by resolved app identity (desktop id /
      `StartupWMClass`, case-insensitive `app_id` match, fallback icon)
- [x] Dock icons follow the menu — running windows also match display name,
      normalized class (`GitHub Desktop` → `github-desktop`), and title, and
      the dock paints with the same icon loader as the launcher (2026-12-26)
- [x] Empty-class X11 splash windows inherit the launcher identity so the dock
      icon stays and **Pin to taskbar** remains available (Minecraft Launcher,
      2026-12-26)
- [x] Running indicator dot + focus highlight; minimized apps dimmed
- [x] Click — toggle focus/minimize (single window), window picker popover
      (multi-window), launch (pinned-but-not-running)
- [x] Right-click — pin/unpin (separate `taskbar_pinned` list in `bar.json`) and
      close window(s)
- [x] Overflow — horizontal scroll when the dock outgrows the bar

---

## Phase 3 — Multi-monitor, workspaces & tiling

Broaden window management beyond the single-output, single-desktop stub. Staged
so each milestone is shippable on its own:

- [x] **Virtual workspaces (single output)** — fixed-N workspaces on the one
      output, each its own set of tiled app windows with shared desk widgets.
      `SwitchWorkspace`/`MoveWindowToWorkspace` commands + `WorkspaceChanged`
      event; `Super`+`1..9` / `Super`+`Shift`+`1..9` keybinds; `Super`+`Alt`+`←`/`→`
      cycles workspaces in order (wraps at 1..=count); bar dots wired
      through IPC; `WindowInfo.workspace` populated. Count from `bar.json`
      `workspace_count`. (Per-output split comes with the refactor below.)
- [x] **Output-agnostic refactor** — remove the `space.outputs().next()` /
      single-monitor assumptions; thread an output id through placement, grid,
      snapping, decorations, and IPC. Per-output placement/snap routing, absolute-
      pointer mapping across outputs, `ListOutputs` IPC (name, geometry, primary
      flag, sorted left-to-right).
- [x] **Virtual outputs under winit** — `METIS_VIRTUAL_OUTPUTS=2` tiles the
      nested window into two side-by-side logical outputs (dedicated full-window
      render output + multi-output layer/blur/frame loop). The test rig for the
      rest of the refactor; cursor + cross-output drag now work on it.
- [x] **Per-output edge bar** — one bar per output (`gtk4-layer-shell`
      `set_monitor`), rebuilt on monitor hotplug; `bar.json` `displays`
      (`all`/`primary`) + Settings control to limit it to the primary output.
- [x] **Per-output state** — each output owns its own usable area, grid, and
      wallpaper. Per-output wallpaper — each display is cover-cropped to its
      own resolution and can carry its own picture via `wallpaper.json` `per_output`
      (Settings · Appearance · Per-display background; outputs discovered via the
      `ListOutputs` IPC); per-output usable area drives floating placement,
      snapping, and maximize; per-output grid/tiling landed with per-output
      workspaces below; per-output dock landed with "Taskbar follows" below.
- [x] **Per-output workspaces** — Hyprland-style: each output owns an independent
      set of workspaces, its own active workspace, and its own grid of app
      windows. Compositor state is now per-output (`OutputDesk` per output: grid +
      active workspace + stashed tiles); windows are tagged with their output and
      map only while their output's active workspace matches. `Super`+`n` /
      `Super`+`Shift`+`n` act on the output under the pointer; `SwitchWorkspace` /
      `WorkspaceChanged` carry an output id; each per-output bar drives and
      reflects its own output's workspaces (matched via the GDK monitor connector).
- [x] **Workspace mode toggle** — Settings → Appearance → Edge bar → Workspaces
      chooses `separate` (independent per output, default) or `linked` (every output
      switches to the same workspace at once). `bar.json#workspace_mode`; the
      compositor routes `Super`+`n` / `SwitchWorkspace` through `switch_workspace_routed`,
      fanning out to all outputs in linked mode (each emits its own `WorkspaceChanged`).
- [x] **Cross-output moves** — drag a window onto another monitor (or snap it
      there) and its desk tile + scroll membership follow automatically
      (`maybe_adopt_window_output` on drag-drop / snap). `Super`+`Shift`+`←`/`→`
      moves the focused window to the adjacent output on grid workspaces
      (scroll mode keeps those keys for column moves). `MoveWindowToOutput` IPC.
      Move a whole workspace with `Super`+`Ctrl`+`Shift`+`←`/`→` (independent
      per-output mode) or `MoveWorkspaceToOutput` IPC.
- [x] **Automatic dynamic tiling** — grid workspaces auto-split among open app
      windows on open/close and workspace switch (below desk widgets; master stack
      for three; focused window gets the primary slot)
- [x] **Scrolling layout option** — niri/PaperWM/paneru-style horizontally
      scrolling workspace, selectable per-workspace as a second mode in `metis-grid`
      (`scroll.rs`: `ScrollState` of columns, each a vertical window stack). App
      tiles stay the membership/stash source of truth; scroll mode only overrides
      pixel placement + hit-testing. Toggle live with `Super`+`\`; settings default
      for new workspaces via `bar.json#default_layout`. Keybinds (scroll workspace
      only): `Super`+arrows focus, `Super`+`Shift`+arrows move, `Super`+`,`/`.`
      consume/expel a window into/out of a column stack, `Super`+`-`/`=` snap the
      column to full/half width. `SetWorkspaceLayout` IPC.
  - Full-height columns with **continuous, mouse-resizable widths** (drag the
        right border to grow a window and push the rest over; left border resizes
        the previous column — `ScrollResizeGrab`). Width is a fraction of the
        viewport, not fixed presets.
  - Opening a window appends a column and **never resizes existing windows**;
        the strip reflows on open/close so columns slide into place.
  - Off-screen columns are clipped to their own output (`CropRenderElement`) so a
        column scrolled past the edge never bleeds onto an adjacent monitor; fully
        off-screen columns stay unmapped; scroll offset is clamped to strip width.
  - Viewport pan **eases** toward the focused column (`advance_scroll_animation`);
        client surfaces stay mapped at the target offset and render with an X nudge
        (`scroll_x_target - scroll_x`) so resize-averse clients are not reconfigured
        every frame.
- [x] **Taskbar follows** — each output's dock shows only the windows on that
      output's currently-visible workspace (pinned launchers persist everywhere).
      `WindowInfo.output` carries the monitor name; the dock filters by
      `(output, active workspace)`, repaints on workspace switch, and dedups per
      bar. The "Per-output state" per-output dock item is now also covered.
- [x] **DRM/udev backend (real standalone session)** — DRM/KMS + libseat +
      libinput backend selected alongside the nested winit dev path
      (`METIS_BACKEND` / autodetect). Damage-gated per-output page-flips on the
      primary GPU's `GlesRenderer`, dmabuf global for EGL clients, libinput input
      with VT-switch / safe-quit / suspend-resume, software/HW cursor (XCursor +
      client surfaces), and live connector hotplug with output re-packing.
      Login-manager entry installable via `run-metis.sh --install-session`
      (`metis-session` + `metis.desktop`); `--session --drm` runs from a TTY.
  - [x] **Full multi-GPU device/output ownership** (2026-07-24) — Smithay
        `GpuManager<GbmGlesBackend<…>>`, all seat GPUs opened at startup/hotplug,
        and per-device scanners, output managers, render nodes, notifier tokens,
        and CRTC surface maps. Outputs render with their device's
        `single_renderer`; primary-GPU client buffers are early-imported.
        **Caveat (updated Wave C, 2026-10-03):** hybrid outputs prefer Smithay
        `MultiRenderer` (`hybrid_multi`) including blur/HDR/LUT; full-frame
        transfer is fail-fallback, then local+no-blur. Wallpaper/decoration GL
        caches (and hybrid wallpaper ImportMem) are invalidated on
        renderer-context switches. **Hardware validation (2026-07-26):** hybrid
        iGPU+dGPU laptop — HDMI projector output, gaming PRIME offload (fast),
        pointer/input stable.
- [x] **Settings portal (`org.freedesktop.portal.Settings`)** — `metis-portal`
      serves color-scheme (`u` uint32 per xdg-desktop-portal spec), gtk-theme,
      and empty decoration/button layouts from `metis-config` so GTK /
      Electron clients pick up Metis light/dark prefs; registered via
      `metis.portal` + `metis-portals.conf`, started by the compositor before
      `xdg-desktop-portal` in the DRM session. (2026-07-25: fixed ashpd signing
      color-scheme as `i`, which broke Chromium `DarkModeManagerLinux`.)
- [x] **Screenshot portal** — compositor exposes
      `ext-image-copy-capture-v1` / `ext-image-capture-source-v1`; `metis-portal`
      serves `org.freedesktop.impl.portal.Screenshot` via a native Wayland capture
      client (SHM buffer + PNG encode). Compositor retains capture `Session` objects
      for the client lifetime. Verified with Flameshot via `xdg-desktop-portal`.
      Registered in `metis.portal` + `metis-portals.conf`.
- [x] **ScreenCast portal (live streaming)** — `metis-portal` registers
      `org.freedesktop.impl.portal.ScreenCast`; persistent
      `ext-image-copy-capture-v1` session + ~30 Hz frame pump pushes frames into
      a PipeWire output stream. DRM sessions advertise dmabuf capture and the
      portal prefers GBM/`SPA_DATA_DmaBuf` with MemFd fallback (2026-07-24).
- [x] **ScreenCast window capture** (2026-12-27) — compositor exposes
      `ext-foreign-toplevel-image-capture-source-manager-v1`; `metis-portal`
      advertises `WINDOW` and shows a screen / application picker. Window
      streams are SHM, renegotiate PipeWire on resize and end on close.
- [x] **ScreenCast dmabuf zero-copy** — compositor advertises
      `DmabufConstraints` and renders into client dmabufs (no GLES readback);
      portal allocates via linux-dmabuf + GBM and pushes `SPA_DATA_DmaBuf` when
      the peer accepts it, otherwise MemFd from a linear mmap (2026-07-24).

---

## Phase 4 — System settings expansion

Grow `metis-settings` from appearance / menu / weather / network / calendars into a
proper control center. Most pages need real device or service backends (libinput,
D-Bus services, PipeWire) that only work under the DRM/udev session — under the
nested winit dev session they degrade to read-only or no-op. Group the sidebar into
**Input**, **Devices**, and **System** sections as it grows.

### Input devices (libinput / xkb)
Compositor applies device config from a new `input.json`; settings writes it and the
compositor live-reloads (mirrors the `bar.json` watcher pattern).

- [x] **Mouse** — pointer speed / acceleration, acceleration profile (flat vs
      adaptive), natural scroll, primary button (left/right-handed), scroll
      wheel speed multiplier; compositor applies via libinput + axis scaling from
      `input.json` with live reload
- [x] **Touchpad** — tap-to-click, tap-and-drag, natural scroll,
      disable-while-typing, pointer speed + acceleration profile, scroll speed;
      stored in `input.json`, applied when a touchpad is present
- [x] **Keyboard** — layout(s) + variant, repeat delay + rate, compose key,
      Caps/Esc/Control remap via xkb options; applied via Smithay xkb config +
      `wl_keyboard` `repeat_info`

### Devices (D-Bus services)
- [x] **Bluetooth** — adapter on/off, scan (toggle + auto-stop), pair / connect /
      trust / remove, battery level and charging state where reported; via BlueZ
      D-Bus (bar: ObjectManager / Battery1; Settings may still use CLI tools)
      with UPower and optional Solaar (Logitech HID++) overlays.
      Bar indicator appears only when an adapter is present
      (`BarWidgetId::Bluetooth`); popover lists connected devices with battery
      icons; low-battery in-bar alerts (≤20%, hysteresis, suppressed while
      charging)
- [x] **Printers** — list queues via CUPS (`lpstat`); launcher for
      `system-config-printer` / CUPS web UI

### System
- [x] **Power / Battery** — power profiles (power-saver / balanced / performance) via
      `powerprofilesctl`, battery details via sysfs, idle blank via compositor +
      suspend/lid via logind (best-effort); persisted to `power.json`; battery widget
      links to Power settings; **Connected devices** section lists Bluetooth peripherals
      with battery + charging status. **Follow-up:** wire **Dim on battery** to compositor.
- [x] **Sound** — output / input device selection via libpulse default sink/source;
      volume readout on the settings page (bar volume widget uses the same worker)
- [x] **Display (settings UI)** — Settings → Display: monitor picker chips, per-output
      scale/enabled, night-light prefs in `outputs.json`; scale and enable/disable
      apply live via `ReloadOutputs` IPC + compositor file poll. Resolution /
      refresh and multi-monitor arrangement are Phase 5 below; night-light
      compositor pipeline remain open.

---

## Phase 5 — Display pipeline (mode-setting, HDR / VRR / colour)

Advanced output features, all gated on the real DRM/udev backend (deferred in
Phase 3) — none of these are possible under the nested winit dev session.

### A. Display settings & mode-setting (Settings → Display)

- [x] **Wire `outputs.json` scale to the compositor** — `ReloadOutputs` IPC +
      ~1s file poll; fractional scale applied live; window reflow + wallpaper relayout
- [x] **Per-output enable/disable** — honour the Display page “Enabled” switch
      (unmap output, reclaim desktop space, evacuate windows to another display)
- [x] **Display picker UX** — basic monitor chips + per-display panel (make/model
      from EDID when available); refresh list on hotplug / manual refresh
- [x] **Resolution & refresh rate** — `ListOutputModes` IPC, DRM mode list in
      Settings, saved to `outputs.json` (`mode_width`/`mode_height`/
      `mode_refresh_millihz`), applied via `DrmOutput::use_mode` on
      `ReloadOutputs`; Windows-style keep/revert confirmation on save
- [x] **Multi-monitor arrangement** — draggable canvas preview (multi-monitor
      only; single output is preview-only), `layout_x`/`layout_y` in
      `outputs.json`, **Save display settings** + 15 s keep/revert dialog
- [x] **Mirror / clone displays** — Settings **Duplicate displays** toggle +
      **Show on** source picker; `display_mode` / `mirror_source` in
      `outputs.json`; DRM compositor renders source once per frame and
      scale-to-fits (letterbox) onto every enabled output; arrangement canvas
      hidden while duplicating; nested winit ignores mirror prefs

### B. Colour pipeline

- [x] **VRR / adaptive sync** — per-output opt-in toggle in Settings → Display
      (**Adaptive sync** under Applies live); saved as `vrr_enabled` in
      `outputs.json`; compositor sets DRM `VRR_ENABLED` via Smithay on real DRM
      sessions when the connector advertises `vrr_capable`
- [x] **Colour management** — ICC paths saved per output in Settings → Display;
      compositor loads profiles from `outputs.json`. Stage 1 is live: the ICC
      `vcgt` calibration curves are parsed (`color_management/vcgt.rs`) and
      uploaded to each CRTC's hardware gamma ramp (`output_gamma.rs`), re-applied
      after outputs reload, connector bring-up, mode-set, and VT resume.
      Stage 2 GLES 3D-LUT shipped (see H3 below). `wp_color_management_v1` is
      hardened (no request can leave a `New<>` uninitialised / panic the session;
      description records are reclaimed on destroy) but remains **opt-in**
      (`METIS_COLOR_MGMT=1`): advertising the global still crashes the session
      with heap corruption (`malloc_consolidate(): unaligned fastbin chunk`),
      blanking the display.
      **Root-caused (2026-07-02):** reproduced deterministically (~4 s) in a
      nested `--session` under gdb with a Chromium client, matching the hardware
      signature. The abort is a use-after-free dropping a wayland `ObjectData`
      `Arc` inside `wayland-backend`'s **server/sys** `resource_dispatcher` —
      **not** Metis code — when Chromium destroys a `wp_image_description_v1` and
      reuses its freed id for a `wp_image_description_info_v1` in the same
      dispatch batch. No Metis `unsafe` runs in the crash trace.
      **Reconfirmed (2026-07-25 closeout):** crates.io `wayland-backend` **0.3.16**
      / `wayland-server` **0.31.14** only fix **client/sys** races (`server_impl`
      unchanged); Metis still locks **0.3.15** / **0.31.13** via smithay. Bumping
      alone will not clear the Chromium path. **Rejected ship workarounds:**
      default-on now; Chromium/Electron blacklist; disabling `get_information`;
      dropping `use_system_lib` only for colour management (whole-compositor
      backend change, unproven). **Decision:** keep the global **opt-in** until a
      **server-side** wayland-rs fix is in the lockfile and nested Chromium retest
      (~4 s) stays clean — then flip `color_protocol_enabled()` to default-on.
      Upstream:
      [Smithay/wayland-rs#949](https://github.com/Smithay/wayland-rs/issues/949)
      (local copy:
      [`docs/upstream/wayland-rs-server-objectdata-uaf.md`](../docs/upstream/wayland-rs-server-objectdata-uaf.md)).
      **Corrected root cause (2026-12-20):** the id-reuse theory above (and the
      fix proposed in wayland-rs#996) was wrong. `resource_dispatcher` writes the
      handler's returned object data into the new object's user data **after**
      the handler already destroyed that object (`get_information` ends with
      the destructor event `info.done()`), i.e. a write into freed memory
      (`mod.rs:1651` on 0.3.17; same bug in `global_bind` and on wayland-rs
      master). Proven with an upstream regression test (SIGSEGV on server/sys,
      panic on server/rs, still SIGSEGV with #996), valgrind, gdb, and nested
      Metis + Chrome (unpatched SIGSEGV in ~1.5 s; patched clean, 11 min
      Chrome run). Fix PR:
      [wayland-rs#1003](https://github.com/Smithay/wayland-rs/pull/1003)
      (v0.31.x backport offered; #996 closed). Remaining: merge + 0.3.x
      release + smithay bump, then default-on gate and DRM retest.
      Mode-set / VT resume re-apply for CRTC gamma + HDR blobs is **wired**;
      VT also invalidates LUT/HDR GL atlases (2026-07-26). Hardware QA across a
      real mode-set/VT switch remains welcome.
- [x] **Night light schedule** — local-time From/To window in Settings → Display;
      compositor toggles the warm overlay inside the schedule while the master
      night-light switch is on
- [x] **HDR foundation (H1, 2026-07-24)** — detect HDR-capable DRM connectors
      (`HDR_OUTPUT_METADATA` **and** EDID ST.2084/HDR10); per-output `hdr_enabled` in
      `outputs.json` + Settings → Display toggle; apply/clear Colorspace +
      HDR10 static metadata blob + `max_bpc=10`; log negotiated 10-bit vs 8-bit
      primary-plane scanout format; skip night-light on HDR-only pass-through
      (warm overlay allowed on display-referred encode + Mixed scene-linear).
      Nested winit / SDR eDP (DRM prop without EDID HDR) report `hdr_available=false`.
- [x] **HDR encode (H2, 2026-07-24)** — when `hdr_active`, DRM path composites
      SDR offscreen then blits through an sRGB→linear→ST.2084 PQ texture shader
      (BT.2408 203‑nit reference white) so enabling HDR visibly maps the desktop
      into the HDR10 signal (`hdr_encode.rs`). Falls back to SDR scanout if the
      shader/offscreen path fails. Identity CRTC gamma while HDR is active.
- [x] **HDR H3 / Stage 2 colour (2026-07-25)** — GLES 3D-LUT (`lcms2` bake,
      33³ atlas) for ICC sRGB→display gamut mapping; high-bit offscreen when
      available; unified LUT→PQ post-pass; skip CRTC `vcgt` when LUT owns the
      output. Opt-in `wp_color_management_v1` (`METIS_COLOR_MGMT=1`) advertises
      PQ/HLG/BT.2020 and stores parametric TF/primaries; **default-off** until
      upstream wayland-rs **server/sys** ObjectData UAF is fixed (0.3.16 does not
      fix it — see §B). **Phase 5 product scope closed** with this residual gate.
- [x] **HDR stretch (2026-07-26)** — Rec.709→BT.2020 in encode + BT.2020 mastering
      metadata / prefer DRM BT.2020 Colorspace; HLG EDID detection + HLG encode
      (EOTF=3) when HLG-only (PQ preferred when both); VT resume invalidates LUT/
      HDR GL and dirties ICC rebake. Mode-set/VT gamma+HDR re-apply is **wired**
      (hardware QA still welcome). **Still deferred (upstream):** default-on
      colour protocol
      ([wayland-rs#949](https://github.com/Smithay/wayland-rs/issues/949)).
      **2026-10-10:** linear-aware Stage-2 ICC + layer-shell/night-light on
      Mixed float path landed; Urgent #2 residual is protocol-only (Wave **3b**).
---

## Phase 6 — Flatpak, Steam & gaming

Sandboxed apps (Flatpak), **Steam / Proton**, and native games share the same
Wayland session and **xdg-desktop-portal** stack. Metis does not ship gaming-specific
code today — apps work incidentally when the host has the right packages, portal
daemons, and device permissions. This phase makes Flatpak and **SteamOS-class gaming**
(first-class Steam client, Proton, controllers, optional Gamescope) explicit and
fills portal gaps launchers expect.

**Target:** a Metis session where you can install Steam (`.deb` or Flatpak), launch
Proton titles, use Steam Input / common controllers, and optionally wrap games in
**Gamescope** — the same building blocks Valve uses on SteamOS (minus replacing
SteamOS's own Gamescope gaming-mode session).

**Permissions model (three layers):**

1. **Flatpak manifest / overrides** — `socket=wayland`, `device=dri`, `device=all`
   (gamepads), `share=network`, etc. (`flatpak override --user …`).
2. **Portal runtime prompts** — screenshot, screencast, file access; persisted by
   system **`xdg-permission-store`** (not `metis-portal`).
3. **Metis portal backends** — only interfaces registered in `metis.portal` /
   `metis-portals.conf` (Settings, Screenshot, ScreenCast today; gtk default for
   file dialogs and notifications).

**Gamepads:** Wayland has no standard gamepad protocol on `wl_seat`. Games read
`/dev/input/event*` via SDL/Proton/evdev. The compositor seat is keyboard +
pointer only; libinput gamepad events are not forwarded. Flatpak games typically
need `--device=all` (or equivalent overrides), not a compositor gamepad driver.

### A. Flatpak session integration

- [x] **Host prerequisites** — documented in `docs/USER_GUIDE.md` (Flatpak apps
      and games) and `docs/UBUNTU_DEV.md`: `flatpak` + `xdg-desktop-portal` +
      `xdg-desktop-portal-gtk`, Flathub remote, `input`/`video`/`render` group
      membership, and how Metis surfaces Flatpak apps in the launcher via
      `XDG_DATA_DIRS` (2026-07-03).
- [x] **Session env** — `metis-session` (and `run-metis.sh --session`) now
      augment `XDG_DATA_DIRS` with the Flatpak export trees
      (`${XDG_DATA_HOME:-~/.local/share}/flatpak/exports/share`,
      `/var/lib/flatpak/exports/share`) before the activation-environment export,
      deduped and harmless when Flatpak is absent. A login-manager session often
      does not source `/etc/profile.d/flatpak.sh`, so this is what makes Flatpak
      apps visible at all (2026-07-03).
- [x] **App launcher** — Flatpak `.desktop` entries now appear alongside native
      apps in the launcher and dock. Discovery is via `gio::AppInfo` (already
      path-agnostic), so the session-env change above is the only requirement; no
      launcher code change was needed (2026-07-03).
- [x] **Window identity** — `AppEntry` now captures the `X-Flatpak` desktop key,
      and both the launcher (`resolve_entry_for_app_id`) and dock
      (`matches_app_id`) match a running window's `app_id` against it in addition
      to the desktop-id basename and `StartupWMClass` — so Flatpak windows
      reporting their reverse-DNS Flatpak id group and icon correctly (2026-07-03).
      2026-12-26: matching also accepts the desktop display name and treats
      spaces / hyphens as the same separator, and the dock paints icons through
      the menu loader so FileIcon paths stay visible.

### B. Portal completeness for sandboxed apps

- [x] **Inhibit portal** — block idle blank while a game or media app holds an
      inhibit request (2026-07-02). Compositor now blanks the display (DRM `DPMS`
      off) after the `power.json` blank timeout and wakes on input; three
      inhibitor sources feed one count that suspends it — Wayland
      `zwp_idle_inhibit_manager_v1`, `ext_idle_notify_v1`, and the legacy D-Bus
      `org.freedesktop.ScreenSaver` / `org.freedesktop.PowerManagement.Inhibit`
      names owned by `metis-portal` (per-caller cookies forwarded over new
      `InhibitIdle`/`UninhibitIdle` IPC; crashed peers auto-released via
      `NameOwnerChanged`). Blank timeout live-reloads via `ReloadPower`. While
      inhibited the compositor also holds a **logind `idle` inhibitor**
      (`systemd-inhibit --what=idle --mode=block`) so auto-suspend is blocked too.
      Follow-up: **idle→session-lock** — ~~blocked on there being a lock
      screen~~ **done** (2026-07-02). Metis now ships a compositor-rendered lock
      screen (Option A) with PAM auth; the **Lock when the screen blanks** toggle
      in Settings → Appearance → Background → Lock screen wires idle-blank to
      `lock_session()`. See Phase 7 "Session lock".
- [x] **ScreenCast live pump** — OBS / Discord / browser share via PipeWire SHM
      pump (~1080p30). **Deferred:** dmabuf zero-copy perf pass (Phase 3 / Phase 7)
- [x] **Background / PowerProfile** — stub backends in `metis-portal` (2026-07-05):
      Background allows sandboxed background runs; PowerProfileMonitor mirrors
      `powerprofilesctl` for GIO clients. GameMode remains a standalone D-Bus service
- [x] **Permission UX docs** — `flatpak permission-show/reset`, override cookbook,
      portal file locations in `docs/USER_GUIDE.md` (2026-07-05)

### C. Controllers & input (host + Flatpak)

- [x] **Flatpak override guide** — override cookbook + controller notes in
      `docs/USER_GUIDE.md` (2026-07-05)
- [x] **Settings → Gaming** — read-only gamepad/touchscreen list, Steam detection,
      GPU hint; `metis-cmd settings gaming` (2026-07-05)
- [x] **libinput audit** — confirmed compositor does not EVIOCGRAB gamepad nodes;
      capability logging on device add; documented in `device_input.rs` + USER_GUIDE
      (2026-07-05)
- [x] **Touch** — `wl_touch` on seat for touchscreen Flatpak apps; lazy
      `seat.add_touch()` on libinput touch device (2026-07-05)

### D. Steam & Proton (SteamOS-class desktop gaming)

Steam on Metis runs as a **normal Wayland client** (native `.deb` or Flatpak
`com.valvesoftware.Steam`). Games launch as child processes with Proton/Wine;
most do **not** go through compositor gamepad protocols — they use evdev, Steam
Input, and SDL. SteamOS Desktop Mode uses KDE today; Metis aims to be a viable
alternative desktop with the same Steam/Proton stack.

- [x] **Native Steam (.deb)** — documented Valve repo install on Ubuntu/Debian
      (`USER_GUIDE.md` §Steam): 32-bit (`i386`), Vulkan, PipeWire/Pulse note,
      `steam-devices` udev rules
- [x] **Flatpak Steam** — documented `com.valvesoftware.Steam` from Flathub;
      pressure-vessel / `~/.var/app` layout; `--device=all` and `--filesystem`
      overrides; portal permissions (`USER_GUIDE.md`)
- [x] **Proton** — documented Proton Experimental / GE-Proton (ProtonUp-Qt) and
      common failures (missing i386 Vulkan, wrong GPU → new client-GPU default +
      `DRI_PRIME`, anti-cheat / ProtonDB). On-hardware Proton launch: verify on hw
- [x] **Gamescope (optional)** — per-game launch option
      (`gamescope -W … -H … -- %command%`) documented as nested compositor
      (existing snippet retained)
- [x] **Big Picture / `-gamepadui`** — Steam-gated app-menu rail button runs
      `steam -gamepadui` (or Flatpak equivalent); hidden when Steam is absent
      (`menu.rs` + `applications::steam_big_picture_command`)
- [x] **Steam Input & hardware** — documented Steam Controller / Deck / Switch Pro
      via Steam user-space mapping; confirmed Metis/libinput does **not** grab
      exclusive evdev on gamepad nodes (games read `/dev/input/event*` directly)
- [x] **Steam overlay** — audited: click-to-focus (no focus-follows-mouse) keeps
      Shift+Tab working; documented XWayland vs native-Wayland caveats
- [x] **Steam Remote Play / Link** — relies on the shipped ScreenCast portal +
      PipeWire pump (§B); host-side encode is hardware-dependent
- [x] **Power while gaming** — idle-inhibit wired end-to-end (Wayland +
      `ScreenSaver`/`PowerManagement` D-Bus + logind); documented Settings → Power
      performance-profile tie-in
- [x] **Client GPU steering** — compositor forwards its render node's PCI identity
      to spawned clients as `DRI_PRIME` + `MESA_VK_DEVICE_SELECT` (if-unset;
      `METIS_NO_CLIENT_GPU=1` opt-out), so hybrid laptops default to the right card
- [x] **Automatic dGPU offload for games** — `DgpuOffload::detect` PRIME-offloads
      Steam/Proton/game launches onto the discrete GPU when distinct from the display
      GPU; `METIS_GAME_GPU=igpu|dgpu|off` overrides (2026-07-04)
- [x] **Pointer lock & relative motion** — `zwp_pointer_constraints_v1` +
      `zwp_relative_pointer_v1` for mouse-look (2026-07-04). **Follow-up
      (2026-07-19):** Mutter/KWin-aligned path — re-arm inactive locks while the
      pointer stays over the surface (removed `ClientDeactivated` latch);
      `set_cursor_position_hint` restores the cursor on unlock only (no locked
      click remapping — Proton hint streams during look caused camera jumps on
      fire). Verified on The Mound (`steam_app_2569760`).
- [x] **Proton keyboard focus (XWayland)** — keyboard events routed through
      `X11Surface::KeyboardTarget` (`XSetInputFocus`); map-before-surface race
      fixed on first surface commit (2026-07-04)
- [x] **Steam tray Quit / focus stealing** — dbusmenu clicks re-resolved by label;
      focus-stealing prevention while a game is running (2026-07-04)
- [x] **On-hardware Proton smoke test** — MOUSE: P.I. For Hire (`steam_app_2416450`):
      title screen, in-game menu clicks, Esc/keyboard verified (2026-07-04)

### E. SteamOS & handheld compatibility (optional / stretch)

Running **Metis on SteamOS** (replacing Desktop Mode) or on Deck-class hardware
is a stretch goal — SteamOS is immutable/read-only and ships Gamescope for Gaming
Mode. Track compatibility either way:

- [x] **Steam Deck / handheld inputs** — documented in `USER_GUIDE.md` (SD reader,
      volume buttons, gyro via evdev → Steam Input); on-hardware verification not
      done (no Deck in test rig)
- [x] **SteamOS host notes** — documented (`USER_GUIDE.md`): read-only root,
      `steamos-readonly disable` caveat, one-session-compositor-at-a-time; marked
      experimental / unsupported
- [x] **Gamescope vs Metis** — documented roles: Metis = session compositor,
      Gamescope = optional per-game nested compositor (run one outer session, not
      both)

### F. Gaming polish (optional)

- [x] **gamemoded** — documented as a standalone D-Bus service
      (`com.feralinteractive.GameMode`); install `gamemode` and use
      `gamemoderun %command%`. No Metis portal/stub needed (a compositor
      performance-profile tie-in could be a later follow-up)
- [x] **Fullscreen / pointer confinement** — compositor implements
      `zwp_pointer_constraints_v1` + `zwp_relative_pointer_v1` (mouse-look lock,
      region confinement; cursor hints restore on unlock only as of 2026-07-19)
      (2026-07-04 / 2026-07-19)
- [x] **XWayland game notes** — documented XWayland vs native-Wayland caveats
      (overlay, Proton) in `USER_GUIDE.md`
- [x] **MangoHud / vkBasalt** — documented `%command%` prefix patterns in Steam
      launch options (no Metis code required)
- [x] **INVESTIGATE: in-game GPU performance regression vs GNOME/Mutter** — Hytale
      (native-Wayland) was only playable on **Low** under Metis while **High** ran
      smoothly on gnome-shell/Mutter on the same hardware. **Root cause:** the
      compositor kept drawing wallpaper, night light, and the theme cursor under
      fullscreen, repainted on every locked-pointer mouse move, and armed every
      output on each client commit — so fullscreen games never got a clean direct
      scanout path. **Fixed (2026-07-04):** skip wallpaper/blur/night-light under
      fullscreen, hide compositor cursor during pointer lock, stop
      `schedule_redraw` on locked-pointer motion, per-output commit damage
      (`render.rs`, `night_light.rs`, `input.rs`, `state.rs`,
      `handlers/compositor.rs`). **Verified on hardware:** Hytale **High** runs
      perfectly under Metis after the fix. Remaining if needed: profile Proton/
      cross-GPU PRIME titles separately (dGPU render → iGPU scanout).
- [x] **Settings → Gaming: per-game injection catalog** — see Phase 11
      **Per-title Steam launch injection UI** (toggle + preset dropdown per
      Steam appid; Cyberpunk/RED Engine first). Landed as **Game fixes**.

---

## Phase 7 — Remote access (full desktop sharing)

**Status: complete for the GNOME RDP path (2026-07-25 security closeout).** Metis
hardens session sharing via `metis-remote` + `gnome-remote-desktop` + portal
clipboard/input. **Phase 15 §F:** first-party **viewer** + RustDesk Settings
preset shipped; host remains GRD by default. **2026-09-27 / 2026-10-03:**
Metis-native portal RDP host (`metis-rdp-host`) + Viewer host grid /
dedicated workspace (Wave 4c). Deep per-app X11 isolation shipped as
Phase 15 §E opt-in.

Let you **remote into a Metis machine from another device** (laptop, tablet,
phone) with full interactive control — not just “share screen” in a call.
ScreenCast (Phase 3) covers **local video capture** for portal apps; remote
desktop also needs **remote input injection**, **network transport**, and
**session security**. Third-party servers (RustDesk, RDP) may work incidentally
today when installed on the host; this phase makes remote access a documented,
tested, and optionally Metis-integrated capability.

**Target:** from another machine on LAN or over the internet, connect to a Metis
session and see + control the desktop (windows, bar, games) with acceptable
latency and clear setup docs.

### A. Third-party remote desktop (document + verify)

- [x] **RustDesk** — documented host install, firewall ports, Wayland/portal
      capture notes, and Metis DRM verification checklist in `docs/UBUNTU_DEV.md`
      + USER_GUIDE appendix (2026-07-24). Optional `metis-remote` backend still TBD.
- [x] **RDP (gnome-remote-desktop headless)** — `metis-remote` orchestrates
      `gnome-remote-desktop-headless.service` + `grdctl --headless`; Settings →
      **Remote access** master toggle; `remote.json` + session autostart; USER_GUIDE
      + UBUNTU_DEV spike docs. **Video + input + text clipboard v1** (2026-07-05).
      **Deferred:** classic `xrdp` X11 login sessions (out of toggle scope).
- [x] **Other tools** — compatibility matrix in `docs/UBUNTU_DEV.md` for
      AnyDesk, Chrome Remote Desktop, TigerVNC / `wayvnc` (known-good /
      known-broken / not integrated) (2026-07-24).
- [x] **Settings → System → Remote access** — master switch, status card, password
      gate, install hint, copy connection address (`metis-cmd settings remote`)

### B. Metis-native / portal integration (longer term)

- [x] **Remote input path (v1)** — compositor injects EIS pointer/keyboard via
      `remote_input.rs`; pointer clicks sync selection focus at the click location
      so RDP focus and clipboard targeting match local behaviour (2026-07-05).
      **Follow-up:** multi-monitor edge cases, scroll/wheel polish, game pointer-lock.
- [x] **RDP clipboard bridge (v1)** — `metis-portal` Mutter session clipboard
      D-Bus (`EnableClipboard`, `SetSelection`, `SelectionRead`/`Write`); compositor
      `ClipboardChanged` events forwarded to active GRD sessions (2026-07-05).
      **2026-07-26:** image clipboard (`image/png|jpeg|bmp`) via portal shim;
      text path unchanged. **Follow-up:** format conversion when client asks for
      BMP but local store is PNG-only.
- [x] **ScreenCast as capture backend** — GRD RDP already consumes Mutter
      ScreenCast → `metis-portal` PipeWire (memfd BGRx). **2026-07-24:** multi-
      monitor `RecordMonitor(connector)` selects the matching `wl_output` by
      name for the live pump (portal + Mutter shim). **2026-07-24:** dmabuf
      zero-copy path (GBM capture + PipeWire `SPA_DATA_DmaBuf`, MemFd fallback).
- [x] **First-party remote viewer** (Phase 15 §F, 2026-07-26) — `metis-viewer`
      GTK connect UI spawns FreeRDP (argv-only); host remains GRD + `metis-remote`.
      Settings **Connect with Metis Viewer…**; recent hosts in `viewer.json`
      (no passwords). Viewer polish: early FreeRDP failure feedback, recent
      one-click connect/remove, dedicated icon.
- [x] **Viewer RDP session options** (2026-09-28) — Remmina-style **Advanced
      Desktop Settings** notebook on the host profile (Display / Local resources /
      Experience / Advanced). Per saved host in `viewer.json` (no passwords);
      mapped to FreeRDP argv via `ViewerRdpOptions::freerdp_args`. Placement stamp
      under `$XDG_RUNTIME_DIR/metis/` — dedicated workspace (default) vs window on
      current desk. Dedicated mode uses ephemeral desk `count+1` with an
      accent edge-bar dot while FreeRDP is active. Defaults stay LAN-safe
      (clipboard off, `/cert:ignore`).
- [x] **Viewer RUDP dedicated desktop** (2026-10-11) — same Metis placement stamp
      for Metis Remote session windows (`Metis Remote…` titles; not connect UI);
      multi-monitor windows share one ephemeral desk; Window mode latch per
      output; accent edge-bar dot parity with FreeRDP; dedicated mode true
      fullscreen (local edge bar hidden; bar restored when switching away).
- [x] **Viewer RUDP connection bar** (2026-10-11) — peek strip (top-edge hover /
      Ctrl+Alt+Home): Disconnect, Clipboard client mute, stream status; Super+Q
      still closes. Follow-ups: local Mbps/FPS estimate, host bitrate control
      message; FreeRDP N/A (external client).
- [x] **Viewer RUDP dedicated tip** (2026-10-11) — first-run overlay on dedicated
      desk (Super+Alt, connection bar, Super+Q) with don’t-show-again in
      `viewer.json`.
- [x] **RustDesk Settings preset** (2026-07-26) — Settings → Remote access card:
      detect system/Flatpak, Open RustDesk, copy install instructions + ports/
      portal notes. Optional `metis-remote` RustDesk backend still TBD.
- [x] **FreeRDP shadow one-click install** (2026-09-30) — `freerdp-shadow-x11` on
      `APT_ALLOWLIST`; Settings **Install FreeRDP shadow** via
      `pkexec metis-remote pk-apt-install`; Enable installs first when missing.
- [x] **RUDP-Stream Phase 1 — compositor capture export** (2026-09-30) — DRM-only
      second compose pass into a GBM dmabuf pool (`stream_export.rs`); publishes
      `ExportedFrame` (owned plane FDs + optional sync fence FD) on a latest-wins
      hub with RAII pool-slot release. Prefers tiled/`Modifier::Invalid` GBM
      layouts (LINEAR last-resort only). **No** render-thread `sync.wait()`;
      **no PipeWire / portal.** Arm with `METIS_STREAM_EXPORT=1` (debug consumer
      logs FPS + synthetic 6 ms encode latency). Winit nested: no-op.
- [x] **RUDP-Stream Phase 2 — Quinn host skeleton** (2026-09-30) — `rudp_host.rs`:
      dedicated OS threads (Quinn/Tokio + frame pipeline); arms/disarms
      `StreamExportHub` on spawn/Drop; drain via `take_latest` + `wait_ready` →
      encode stub (no mmap). Env: `METIS_RUDP_HOST=1` or `IP:port` (default
      `:7843`). Self-signed TLS for now (Phase 4 TOFU/mTLS).
- [x] **RUDP Settings gate + allowlist** (2026-09-30) — `rudp.json` + Settings →
      **Metis Remote** page (on/off, UDP port, LAN-only, per-local-user toggles;
      seeds `$USER` on first enable). Compositor `ReloadRudp` starts/stops/rebinds
      from config (env override kept). Classic RDP stays on **Remote access**.
- [x] **RUDP-Stream Phase 3 — dual hardware encode** (2026-09-30) — `metis-encode`
      crate: `HwEncoder` + FFmpeg DRM-PRIME import; VAAPI (`*_vaapi`) and NVENC
      (`*_nvenc`); Auto → NVIDIA NVENC else VAAPI; codec ladder HEVC then H.264
      (AV1 follow-up). Compositor frame worker `submit`/`drain` → latest-wins
      `EncodedPacket` outbox (Phase 6 sends datagrams). Settings: encoder /
      preferred codec / bitrate in `rudp.json`. **Stability fix 2026-10-01:**
      VAAPI codec `pix_fmt` is `VAAPI` (NV12 hw frames) — never send raw
      `DRM_PRIME` into `*_vaapi` (that aborted the DRM session); linear-first
      export pool; open/submit failures fall back to null encoder instead of
      crashing. Residual: AV1; true zero-copy RGB→NV12 when hwmap works.
- [x] **RUDP-Stream Phase 4 — auth + control plane** (2026-09-30) — persistent
      host TLS (`~/.config/metis/rudp/host.{crt,key}`) + SHA-256 fingerprint in
      Settings; Quinn bi-di control stream Hello → AuthChallenge → PAM
      (`allowed_users`) → SessionOk; `metis-rudp-smoke` CLI with TOFU
      `known_hosts`; LAN-only UDP firewall (`metis_rudp` nft/ufw) via
      `metis-remote firewall rudp-*`. Residual: Viewer TOFU UI (Phase 8);
      clipboard / input on control plane (Phase 7).
- [x] **RUDP-Stream Phase 5 — damage-aware encode** (2026-10-01) — persistent
      `OutputDamageTracker` + `damage_output` classifies scene damage; skip
      export when idle; `damage_full` when coverage ≥ 35% or rect cap exceeded;
      full-frame compose into the rotating GBM pool (partial redraw unsafe);
      `EncodedPacket` carries damage tags; force IDR on encoder open / sparse→full.
      Residual: region bitstreams (future); Viewer (Phase 8).
- [x] **RUDP-Stream Phase 6 — datagram video + FEC** (2026-10-01) — Quinn
      unreliable datagrams for delta AUs (MTU shards + `reed-solomon-erasure`
      adaptive parity); keyframes on host uni-stream; `VideoReady` control;
      protocol v2; `metis-rudp-smoke --video-secs` reassembles. Residual:
      input (Phase 7); Viewer decode (Phase 8).
- [x] **RUDP-Stream Phase 7 — native input path** (2026-10-01) — control-stream
      pointer/keyboard/relative → calloop → `remote_input` inject (session-lock
      gated); host advertises `PointerLock`; `metis-rudp-smoke --input-smoke`.
      Relative Wayland emission when locked landed with Phase 8.
      **2026-10-21:** inject shares SSD chrome / focus with local libinput;
      remote motion unthrottled; stream omits host cursor (local pointer only);
      key inject uses evdev→XKB `+8`; Viewer window-level key Capture.
- [x] **RUDP-Stream Phase 8 — first-party client** (2026-10-01) — `metis-decode`
      (FFmpeg H.264/HEVC → RGBA); `metis-rudp-client` lib; Metis Viewer
      Metis Remote mode (TOFU UI, video present, PointerLock input switching);
      Settings bind address + **Connect with Metis Viewer…**; host relative
      inject when locked. Metis native RDP promoted past experimental via portal
      host (2026-10-03); became **Remote access** default with **M5** (2026-10-20).
      **2026-10-03:** client integration guide
      [`docs/RUDP_CLIENT.md`](../docs/RUDP_CLIENT.md) (Win/mac deferred).
- [x] **RUDP Viewer HW decode** (2026-10-03) — `metis-decode` Auto ladder
      VAAPI → NVDEC/cuvid → software; HW surfaces downloaded to CPU RGBA for
      GTK `MemoryTexture` (no dmabuf/GL zero-copy yet); Viewer status shows
      FFmpeg decoder name.
- [x] **RUDP text clipboard** (2026-10-03) — `RudpControlMsg::ClipboardSet`
      (UTF-8, ≤48 KiB) on the Quinn control stream; host fans local
      `wl_data_device` captures to clients and installs Viewer sets via
      `set_clipboard_from_command` (lock-gated, capture-suppressed echo);
      Metis Viewer syncs GDK clipboard both ways with serial/dedupe.
- [x] **RUDP auto-unlock Metis PAM lock** (2026-10-03) — after Quinn PAM auth
      as the session owner, calloop posts `UnlockPamSession` → `unlock_session()`
      when `lock.locked` (not `ext-session-lock`). Non-owner allowlist users stay
      locked with input gated.
- [x] **RUDP audio v1** (2026-10-03) — host Pulse default-sink monitor → Opus
      (48 kHz stereo, ~20 ms) over `MRUA` datagrams; `AudioReady` on control;
      Viewer Opus decode + cpal playback. Demand-gated on authenticated
      sessions; soft-fail to video-only. No mic uplink.
- [x] **RUDP host crash containment** (2026-10-02) — enabling Metis Remote
      crashed the DRM session at login (Y-tiled export BO, `AVDictionary`
      double-free, then `av_hwframe_map` treating our DRM descriptor as an
      unmap → segfault). Now: all FFmpeg/libva/CUDA runs in an isolated
      `metis-encode-probe worker` (socketpair + SCM_RIGHTS, PDEATHSIG, fd
      scrub, bounded timeouts); validated LINEAR mmap + `DMA_BUF_IOCTL_SYNC`
      + swscale NV12 upload (no hwmap); export/encode demand-gated on
      authenticated sessions (IDR + forced full frame on join); bounded
      fence waits / Quinn shutdown; encoder restart back-off (3 then give up);
      crash-loop guard marker auto-disables the host with a Settings notice;
      Auto backend = render-GPU encoder first, cross-vendor fallback.
      Residual **closed 2026-10-23 (Phase 24 E):** zero-copy VAAPI/CUDA VPP
      RGB→NV12 with mmap fallback (`METIS_ENCODE_ZEROCOPY`).
- [x] **RUDP encoded-packet queue** (2026-10-03) — bounded keyframe-aware
      outbox replaces latest-wins `EncodedPacket` slot so deltas survive slow
      keyframe uni-stream writes (export hub stays latest-wins).
- [x] **RUDP AV1 codec** (2026-10-03) — `RudpCodec::Av1` / Settings preference;
      `av1_vaapi`/`av1_nvenc` encode ladder; Viewer soft+HW decode (`av1` /
      `av1_vaapi` / `av1_nvdec`/`av1_cuvid`); wire `CODEC_AV1=3`.
- [x] **Metis native portal RDP host** (2026-10-03) — `metis-rdp-host` ScreenCast
      client → PipeWire → FreeRDP shadow subsystem; `metis-remote native` spawn;
      Settings **Metis native RDP** (default as of **M5** 2026-10-20).
- [x] **RUDP multi-monitor (protocol v3)** (2026-10-11) — host `DesktopLayout`
      + `SubscribeOutputs` (default primary, max 4); per-output export frames /
      pools / damage trackers in `stream_export.rs`, one encoder + `stream_id` per
      output in `rudp_host.rs`; `metis-rudp-client` per-stream reassembly;
      Viewer `--monitor` / `--all-monitors` + `viewer.json`
      `rudp_separate_monitor_windows`; smoke `--monitor`.
- [x] **Native RDP credential parity** (2026-10-11) — stdin `set-credentials` →
      runtime `rdp-password` 0600 + `remote.json` username; honest `password_set`;
      enable gate; host rejects empty-password auth.

### C. Security & session policy

- [x] **Firewall / LAN-only defaults** — `remote.json` `lan_only: true` (default);
      Settings **Security** toggle; apply on enable / LAN-on while sharing
      (Retry under Security if needed); `metis-remote firewall apply|clear`
      (nftables preferred, ufw fallback, timed `pkexec`). Status reports
      `firewall_applied` / `firewall_backend` / last error (2026-07-25).
- [x] **Credential hygiene** — `metis-remote set-credentials <user>` reads the
      password from stdin; Settings pipes it (never on Metis argv). `grdctl` still
      requires argv (GRD limitation). Documented in USER_GUIDE (2026-07-25).
- [x] **Session lock** — local lock (2026-07-02) plus **remote pause** (2026-07-25):
      lock runs `metis-remote pause` (RDP disable, keep `remote.json.enabled`);
      unlock runs `resume` if still enabled. Capture/inject remain denied while
      locked. `ext-session-lock-v1` for third-party lockers shipped 2026-07-27.
- [x] **Multi-user / VT** — documented in `docs/UBUNTU_DEV.md` (2026-07-24):
      Metis is a single graphical session per seat; switching TTYs pauses the
      DRM session; remote RDP attaches to the active logged-in session only;
      multi-seat is unsupported.
- [x] **IPC hardening** (2026-07-24) — `$XDG_RUNTIME_DIR/metis` `0700`, sockets /
      command files `0600`, `SO_PEERCRED` same-UID check, refuse `/tmp/metis`,
      expanded lock-screen IPC denylist. Documented in USER_GUIDE / UBUNTU_DEV.
- [x] **Flatpak gaming optimize confirmation** — Settings modal + CLI
      `--yes` / `METIS_GAMING_OPTIMIZE_YES` gate.
- [x] **Calendar keyring cleanup** — delete CalDAV / M365 secrets on account remove.
- [x] **XWayland abstract socket** — `config.json` `xwayland_abstract_socket`
      default **false** (2026-07-25). Residual: one shared X11 server remains.
- [x] **Deeper X11 isolation** (Phase 15 §E, 2026-07-25) — opt-in
      `xwayland_mode: isolated` two-bucket prototype (default stays shared).
      XSECURITY research note in USER_GUIDE.

---

## Phase 8 — Internationalization (i18n / l10n)

**Status: complete (2026-07-24).** Metis UI strings route through gettext (shell /
settings) and Fluent (compositor); catalogs ship in `assets/locale/` and the
`.deb`. Live language Apply rebuilds Settings, the edge bar, Notification Center,
and desktop widgets. Remaining catalog gaps fall back to English msgids; native
translation review is welcome but not a phase gate.

Metis previously shipped **English (US) only** — all user-facing strings in the
shell (edge bar, launcher, popovers, notifications), the settings app, the lock
screen, and the compositor's on-screen text (titlebars, lock clock/labels) were
hard-coded English literals. This phase made Metis translatable and locale-aware.

**Target:** a Metis session that renders its own UI in the user's system locale
(with a manual override in Settings), falls back cleanly to English for missing
strings, and lays out correctly for RTL scripts — without per-string rebuilds.

### A. Foundations (decide the stack first)

- [x] **Pick the i18n toolchain** — **Hybrid:** GNU gettext for GTK
      (`metis-shell` / `metis-settings`); **Fluent** for `metis-compositor`.
      Documented in `docs/I18N.md`.
- [x] **`metis-i18n` shared crate** — locale resolve, `tr`/`trn`/`tr_ftl`,
      catalog roots, formatting helpers.
- [x] **Locale detection + override** — `locale.json` + Settings → System →
      **Language & region**.
- [x] **Users + Date & Time** — Settings pages for profile/accounts (Polkit via
      `metis-remote` + `metis-polkit-agent`) and NTP/timezone/`datetime.json`
      week start (2026-09-19). User list avatars resolve `~/.face` /
      AccountsService icons (2026-09-20).
- [x] **Native Polkit agent** — `metis-polkit-agent` GTK4 dialog; socket-activated
      helper on polkit ≥ 127 (2026-09-20).

### B. Extract & translate strings

- [x] **Audit and externalize hard-coded strings** — shell, settings, onboarding,
      bar overlays, NC, desktop widgets, splash/toast; remaining gaps use English
      msgid fallback via gettext.
- [x] **Catalog extraction + build wiring** — `scripts/i18n-extract.sh`,
      `scripts/i18n-compile.sh`; install under `/usr/local/share/metis/locale`
      and `/usr/share/metis/locale` (`.deb` / release CI).
- [x] **Translation workflow docs** — `docs/I18N.md`.

### C. Locale-aware formatting & layout

- [x] **Numbers / dates / times** — chrono localized formatting behind
      `metis_i18n::format_*` / `format_pattern`.
- [x] **RTL support** — GTK default direction; compositor lock text via
      `unicode-bidi` visual order (the unused `rustybuzz` probe was removed in
      the 2026-12 dependency hardening).
- [x] **Compositor text shaping** (2026-12-21) — lock screen, lock tooltips
      and SSD titles go through `text_layout`: bidi visual runs → face/script
      items → `harfrust` shaping (Arabic joining, ligatures, marks, kerning) →
      `skrifa` outlines filled by `tiny-skia`. Per-character fallback walks
      fontconfig's sorted `sans` list using its charsets (one `fc-match` at
      startup; faces load on first use). Dropped `fontdue` and the unmaintained
      `ttf-parser` (RUSTSEC-2026-0192 ignore removed).
- [x] **Fonts / CJK & complex scripts** — fontconfig sorted fallback stack
      (`text_layout::FontStack`) shared by decoration and lock; documented in
      `docs/I18N.md`.

### D. Polish

- [x] **Per-string fallback** — gettext/Fluent fall back to English source /
      English Fluent bundle.
- [x] **Live language switch** — `reload-locale` force-rebuilds bar widgets,
      Notification Center, desktop widgets; Settings rebuilds in-place; compositor
      `ReloadLocale` for Fluent lock/SSD.

---

## Phase 9 — First-run setup wizard (onboarding)

A welcoming **first-login wizard** that runs once on a fresh install, greets the
user, and walks them through a few simple choices before dropping them at the
desktop. Implemented as a GTK4 layer-shell overlay in `metis-shell` (`ui/onboarding.rs`).

**Target:** on first session start (when `onboarding_complete == false`), the
shell presents a clean, modern, multi-step wizard; finishing (or skipping) sets
`onboarding_complete = true` so it never shows again. Re-runnable on demand from
Settings → Appearance ("Run setup again") or `metis-cmd.sh show-onboarding`.

### A. Shell & trigger

- [x] **Wizard surface** — centered layer-shell overlay (`Layer::Overlay`,
      namespace `metis-onboarding`); blocks interaction until completed or skipped;
      desktop visible behind for live preview.
- [x] **First-run gate** — read `onboarding_complete` after splash fade; launch the
      wizard when false, and call `mark_onboarding_complete()` on finish/skip.
      `METIS_NO_ONBOARDING=1` disables for dev. "Run setup again" in Settings
      Appearance re-triggers via `show-onboarding` runtime command.
- [x] **Factory reset** — Settings → System → Reset clears `~/.config/metis`
      (backup / keep custom themes / re-run onboarding options) (2026-09-20).

### B. Steps (keep it short and friendly)

- [x] **Welcome** — branded greeting + intro to Metis.
- [x] **Theme** — Light / Dark toggle (Light default; live preview).
- [x] **Wallpaper** — bundled thumbnails only; live apply via compositor IPC.
- [x] **Clock** — 12h / 24h format (`bar.json`).
- [x] **Edge bar** — position, show on all/primary, opacity, blur.
- [x] **Network** — Wi-Fi list / connect + wired status (2026-09-20).
- [x] **Weather** — auto-detect on; optional city search (Open-Meteo geocoding).
- [x] **Desktop widgets** — optional master switch; seeds a resolution-aware
      default pack when enabled with an empty layout (2026-09-20; pack +
      non-overlap Add / Reset 2026-10-14).
- [x] **Gaming** — hybrid/Steam summary + auto GPU / Flatpak optimize prefs.
- [x] **Optional software** — detect Remote / Flatpak / GameMode / Bluetooth /
      printers / keyring; grey out installed; toggles + `pkexec apt-get install`
      for selected packages (deb `Suggests:` alignment).
- [x] **(Later) Language & region** — once Phase 8 lands, offer locale selection
      here as the very first step. **Done (Phase 8):** first wizard step writes
      `locale.json` and rebinds gettext for later steps.
- [x] **Finish** — keybind cheatsheet + pointer to Settings → Display for monitors.

Display arrangement / resolution / Hz deliberately deferred to Settings → Display.

### C. Polish

- [x] **Skippable** — clear "Skip" that still marks onboarding done.
- [x] **Resumable** — remember progress if the session restarts mid-wizard
      (`config.json` → `onboarding_step`; cleared on Finish/Skip).
- [x] **Accessible & translatable** — keyboard-navigable, and route all copy
      through the Phase 8 i18n catalog so the wizard itself is localizable
      (chrome + language step; remaining step bodies continue via `tr()`).

---

## Phase 10 — Edge-bar system dashboard (pull-down monitor)

A **system dashboard** that slides down from the edge bar — the Metis answer to
GNOME's usage popover / KDE's system monitor tray, but richer and gesture-driven.
Click-and-drag **down** on the bar (or a dedicated strip/handle) reveals a
full-width panel under the bar with live resource graphs, storage/network
throughput, and a process list with end-task actions. Designed from the start for
**pluggable widgets** so users can add/reorder panels later (weather summary,
GPU stats, custom scripts, etc.) without rewriting the shell.

**Target UX:** feels like pulling down a shade from the bar — smooth slide
(~200–300 ms), bar stays visible at the top, dashboard fills the area below
(does not steal the whole screen unless expanded to a "full monitor" mode later).
Dismiss: drag up, click outside (compositor `close-popovers`-style signal), or
`Esc`. Same layer-shell lifetime rules as splash/onboarding — park off-screen,
never destroy mid-session.

### A. Shell surface & gesture

- [x] **Pull-down gesture** — press the bar pill and drag toward the desktop;
      panel tracks the drag (rubber-band) and snaps open past a threshold.
      Direction follows bar edge: top→down, bottom→up, left→right, right→left
      (2026-07-05). Skips bar icon widgets so popovers still work.
- [x] **Dashboard layer surface** — `gtk4-layer-shell` `Layer::Overlay`,
      namespace `metis-dashboard`, anchored below the bar; height animates to
      `max_height_percent` from config (2026-07-05).
- [x] **Overlay behavior** — dashboard uses `exclusive_zone(0)` so it draws on top
      of tiled windows without pushing or reflowing them (2026-07-05).
- [x] **Dismiss & focus** — pointer-outside via compositor `close-popovers`
      (dashboard included in bar UI hit test), Esc, drag-up on header, close
      button; `KeyboardMode::Exclusive` while open so Processes search receives
      keys (2026-07-05; Exclusive 2026-07-11).

### B. Core widgets (v1)

- [x] **CPU** — aggregate % + sparkline history (sysinfo, ~1 Hz refresh).
- [x] **Memory** — RAM + swap used/total with level bar + history chart.
- [x] **Disk** — per-mount used/free (sysinfo disks).
- [x] **Network** — aggregate RX/TX rates from `/proc/net/dev` + throughput charts.
- [x] **Processes** — PPID tree with expand/collapse; search keeps ancestor paths;
      All/User/System filter; end task (SIGTERM) / force quit; End process tree
      actions; Metis PIDs highlighted; zebra rows (tree nesting 2026-07-11).
- [x] **System health** — CPU/memory/storage health badges (semantic colors).
- [x] **Firewall** — ufw / firewalld status card on Network tab (2026-07-05).
- [x] **Hardware** — hostname, CPU model, cores, kernel on System tab (2026-07-05).

### C. Data & services (`metis-shell`)

- [x] **`spawn_dashboard_pollers()`** — dedicated thread + channel snapshots
      (2026-07-05).
- [x] **Shared snapshot type** — `DashboardSnapshot` in `metis-shell` services
      (2026-07-05).
- [x] **Process actions** — `kill_process()` / `kill_process_tree()` via `nix`
      (own uid only; tree walks descendants then root) (2026-07-11).

### D. Extensibility (v2+)

- [x] **`dashboard.json`** — enabled flag, widget order, max height %, refresh
      interval, confirm-before-kill, optional `process_monitor` launcher
      (2026-07-05; process monitor picker 2026-07-11). **Live reload** via file
      monitor (2026-07-07).
- [x] **Overview v2 layout** — CPU | Memory, Network | Disk I/O, Session | Storage,
      System row with temp gauges; embedded in bar window (no gap) (2026-07-06).
- [x] **Control Center button** — workspace-dot grid icon toggles panel with
      slide animation (2026-07-06).
- [x] **Control Center keyboard dismissal** — Esc (capture phase) and Super+Q
      close the panel without closing the underlying app (2026-07-20).
- [x] **Chart polish** — gradient fills/strokes, smooth curves, Y-axis ticks,
      per-core CPU palette, aggregate fill behind core lines (2026-07-06).
- [x] **Widget registry** — built-in widgets register by id in
      `metis-shell/src/ui/dashboard/widgets.rs`; later: JSON-defined script widgets
      or Rust plugin slots (2026-07-07).
- [x] **GPU temperature (partial)** — discrete GPUs only; sysfs `hwmon` + DRM
      device paths; `nvidia-smi` fallback on hybrid laptops without NVIDIA
      `hwmon`; Intel iGPU skipped (2026-07-06).
- [x] **Optional additions** — GPU load % on discrete GPU gauges (`gpu_busy_percent`
      / `nvidia-smi`); Open monitor auto-detects TUI/GUI monitors (terminal for
      btop/htop) from Settings → Control Center (2026-07-11).
- [x] **Process context menu** — right-click End task / Force quit / End process
      tree / Force quit tree / Copy PID; cursor-anchored popover, list refresh
      paused while open (2026-07-07; tree actions 2026-07-11).
- [x] **Optional additions** — battery history graph, log tail snippet
      (journalctl; card hidden/unavailable when missing) (2026-07-27).

### E. Settings & docs

- [x] **Settings → Control Center** — enable/disable dashboard, max height,
      refresh interval, confirm-before-kill toggle, overview widget checkboxes,
      process monitor picker (`dashboard.json`) (2026-07-07; monitor 2026-07-11).
- [x] **Settings → Keyboard → Shortcuts** — capture/edit desktop shortcuts;
      `keybinds.json` + compositor `ReloadKeybinds` / `SetKeybindCapture`;
      reserved DRM VT/quit binds locked (2026-07-11).
- [x] **Settings → Shortcuts (guide)** — searchable grouped read-only chord list
      under Input; links to Keyboard for editing (2026-07-24).
- [x] **Multimedia & hardware keys** — `XF86*` volume/mute/mic, display + keyboard
      backlight (logind `SetBrightness`), MPRIS media transport, and `XF86Display`
      mirror⇄extend toggle, with a bottom-center OSD. Compositor forwards intents;
      shell services them on a worker thread (`services/hardware.rs`, `ui/osd.rs`);
      listed under Shortcuts → System (2026-07-20).
- [x] **Shell launch polish** — standalone Super toggles the Metis Menu and
      focuses type-to-search; the menu's Settings action restores an existing
      minimized Settings window instead of spawning a duplicate (2026-07-20).
- [x] **USER_GUIDE** — gesture, overview layout, temp gauges, discrete GPU
      behaviour, kill semantics (2026-07-06; process tree + keybinds 2026-07-11).
- [x] **Metis Settings icon** — transparent `metis-settings.png` for Settings app
  only; edge-bar menu launcher unchanged (`metis_icon.png`) (2026-07-06).

**Dependencies:** Phase 1 edge bar (done); benefits from Phase 4 System page
patterns; i18n (Phase 8) before shipping strings broadly.

---

## Phase 11 — Gaming Platform 2.0

Beat Pop!_OS out of the box: hybrid GPU switching without launch-option hacks,
Flatpak Steam/Lutris/Heroic auto-setup, first-run gaming wizard, compositor hybrid
PRIME + fullscreen scanout polish, and a lean event-driven `metis-gamingd` service.

**Principles:** productize compositor dGPU offload (`gaming.json` + Settings UI);
automate first-run setup; finish hybrid PRIME / scanout perf; stay lean (no polling
daemon).

### A. GPU switching (productize compositor wins)

- [x] **`gaming.json`** — `graphics_mode`, `on_battery_prefer_igpu`,
      `auto_performance_profile`, `auto_gamemode`, `flatpak_gpu_env`,
      `steam_prefer_native`; per-game Gamescope profiles (optional).
- [x] **Compositor wiring** — read `gaming.json` on spawn + `ReloadGaming` IPC;
      map modes to `prefer_dgpu` / battery-aware offload.
- [x] **Settings → Gaming v2** — editable controls, hybrid GPU summary, optimize
      button (replaces read-only diagnostics page).

### B. Flatpak zero-config

- [x] **`metis-gaming` Flatpak optimizer** — idempotent overrides for Steam,
      Lutris, Heroic (`--device=all`, sockets, GPU env); state in
      `gaming-flatpak.json`.
- [x] **Flatpak GPU env injection** — NVIDIA/Mesa offload vars via `flatpak override`.
- [x] **Menu launcher wrappers** — `~/.local/share/metis/bin/launch-steam` for
      Flatpak + GPU env when configured.

### C. First-run gaming onboarding

- [x] **Onboarding gaming step** — optional skippable step before Finish; detect
      Steam / hybrid GPU / i386 Vulkan / gamemode.
- [x] **Gaming setup wizard** — re-runnable from Settings → Gaming.
- [x] **`gaming_setup_complete`** flag in `config.json`.

### D. Compositor performance (hybrid PRIME + scanout)

- [x] **`scripts/gaming-prime-smoke.sh`** — hybrid PRIME validation helper.
- [x] **Fullscreen scanout promotion** — trace when primary-plane scanout succeeds;
      audit `surface_primary_scanout_output` path.

### E. Auto-detect and self-heal

- [x] **Health check engine** — Steam, Flatpak overrides, i386 Vulkan, gamemode,
      input group, NVIDIA driver, PipeWire; per-row Fix in Settings.
- [x] **`metis-gamingd`** — event-driven: compositor `GameSession` +
      `WindowFullscreen` / idle inhibit; auto performance profile + GameMode hooks.
- [x] **Protocol** — `ReloadGaming` command, `GameSession` event.

### F. Session integration

- [x] **Spawn `metis-gamingd`** — from `metis-session` / `run-metis.sh`.
- [x] **`metis-cmd reload-gaming`** — runtime reload hook.
- [x] **Docs** — `USER_GUIDE.md`, `PERF_AUDIT.md`, `CHANGELOG.md`.

**Deferred (later phase):** apt/polkit auto-install of Steam, drivers, i386 Vulkan,
and GameMode; session-wide auto-optimize on first login without user clicking
**Optimize now**; **Settings → Power → Dim on battery** compositor hook
(preference saved in `power.json` today).

- [x] **Per-title Steam launch injection UI (ProtonDB / Metis fixes)** — landed as
      Settings → Gaming → **Game fixes**: `steam_launch_presets` in `gaming.json`,
      catalog in `metis-config::steam_presets`, delivered by the
      `metis-game-run %command%` wrapper (per-appid preset confs rendered by
      Settings / `metis-gamingd`, native + Flatpak Steam) plus `-applaunch`
      args on Metis spawns; copy button + opt-in **Apply to Steam**
      (`localconfig.vdf`, Steam closed, backups). Still open: shader-override
      paths and growing the catalog. Original scope: Settings →
      Gaming tab listing known Steam appids with a **toggle to auto-apply** Metis
      launch injection (env + argv prefixes Metis owns on spawn — not silent Steam
      VDF writes unless the user opts in). Each row: enable switch + **dropdown**
      of packaged fix presets (e.g. Cyberpunk 2077 / RED Engine: PRIME +
      `PROTON_ENABLE_WAYLAND` + `VKD3D_DISABLE_EXTENSIONS` + `--launcher-skip`;
      Gamescope wrap; MangoHud; shader-override paths). Grow the catalog as we
      land more title-specific workarounds. Persist under `gaming.json` (extend
      `gamescope_profiles` / new `steam_launch_presets`). Spawn path already has
      `apply_steam_launch_tweaks` — wire presets there. Motivated by Cyberpunk
      2.5 + NVIDIA 20-series flash-exit on Metis (2026-11-21).

**Dependencies:** Phase 6 (done); compositor `DgpuOffload` (done); Phase 9
onboarding shell (done).

---

## Phase 12 — Native Screenshot Tool

Metis-native interactive screenshot: **PrtSc** opens a Deepin-inspired overlay
(default **Selection**), frosted theme-aware toolbar, accent **Capture** button,
clipboard/save, and compositor exclusion so overlay chrome never appears in the PNG.

### Core

- [x] **`metis-capture` crate** — shared Wayland `ext-image-copy-capture` client +
      crop/PNG helpers (used by shell + portal).
- [x] **`screenshot.json`** — default mode, pointer toggle, delay, after-capture
      action, save directory (`~/Pictures/Metis`).
- [x] **Compositor** — PrtSc / Shift+PrtSc / Ctrl+PrtSc → runtime commands;
      `BeginScreenshotOverlay` / `EndScreenshotOverlay` IPC; exclude
      `metis-screenshot` namespace from capture pass.
- [x] **Shell `ui/screenshot/`** — Selection / Screen / Window modes, dashed rect +
      size label, bottom toolbar, hide-before-capture (unmap + frame delay).
- [x] **Overlay UX polish** — icon mode toggles + Options popover; click-to-lock
      window pick; **Esc** dismiss via compositor (`dismiss-screenshot`); segmented
      after-capture buttons (no `GtkDropDown` under layer-shell popovers).
- [x] **Theme integration** — `metis-screenshot-*` CSS in `css.rs`; live reload via
      `screenshot::on_theme_changed()` (dark/light/custom accent tokens).
- [x] **Clipboard + save** — `SetClipboard` image path; optional save copy and
      `xdg-open` viewer via `after_capture` config.
- [x] **`metis-cmd screenshot`** — open overlay from script/launcher.
- [x] **Docs** — `USER_GUIDE.md`, `CHANGELOG.md`.

**v1.1 (2026-07-31):**
- [x] **Per-output targeting** — PrtSc appends pointer connector; picker
      `set_monitor` + `CaptureOptions.connector`.
- [x] **`metis-screenshot` binary** — post-capture editor (annotate / OCR /
      pin / record); spawned via compositor `Launch`.
- [x] **`AfterCaptureAction::Edit`** — interactive default; instant path never
      auto-opens the editor.
- [x] **Settings → System → Screenshot** — binds `screenshot.json`.
- [ ] ~~**Scroll mode** — selection + synthetic scroll stitch (`stitch_vertical_append`).~~
      Removed; not useful enough to keep.
- [x] **Pin + Record** — layer-shell pin window; ffmpeg WebM record handoff.

**Dependencies:** Phase 1 theme/CSS pipeline (done); compositor image capture (done).

---

## Phase 13 — Notification Center (Win11-style)

Right-edge layer-shell panel opened from the **clock** (bell merged in). Theme-aware
frosted panel with collapsible cards and closable top-right toasts.

### Core

- [x] **Toast polish** — close (X) on each banner; shift right margin while the
      panel is open; token-driven light/dark card styles; app icon + kind
      gradient (no box-shadow on cards — avoids corner triangles on layer-shell).
- [x] **Notification Center shell** — `metis-notification-center` layer-shell
      Overlay; slide from right; Esc / `close-popovers` / clock toggle dismiss;
      park window when closed.
- [x] **Notifications card** — DND, Clear all, grouped list; auto-collapse when empty;
      **Open** focuses a matching running window else launches.
- [x] **Events + calendar/tools cards** — Events card only when the selected day
      has events; day dots on the grid; double/right-click add-event via
      in-surface overlay (never `GtkPopover` from the NC layer surface); calendar
      card icon rail switches Calendar / World / Stopwatch / Timer / Alarms.
- [x] **Clock merge** — unread badge on clock; default `bar.json` drops
      `notifications`; migrate existing configs that still list both.
- [x] **Theme** — `metis-nc-*` CSS from design tokens; `on_theme_changed` hook;
      themed entries/switches/buttons (no `GtkDropDown` in the panel).
- [x] **Docs** — `USER_GUIDE.md`, `CHANGELOG.md`, `README.md`, this file.

**Deferred (v1.1):** per-app notification settings; follow-bar panel side; rich
media in toasts.

**Dependencies:** Phase 1 notifications + clock pages (done); theme/CSS pipeline (done).

---

## Phase 14 — Desktop Widgets

Optional **free-floating wallpaper widgets** instead of classic desktop icons.
Users who want a glanceable desktop get Folders / Apps / Clock / System /
Weather / Equalizer panels they can place, resize, and lock; everyone else
leaves the feature off. Wallpaper stays the hero; widgets sit above it and
below normal windows.

**Non-goals (v1):** classic desktop icons; reviving compositor `desk.json`
`TileKind::Widget` grid tiles (already stripped on load — keep `desk.json` for
app-grid persistence only); one Wayland surface per widget instance.

**Host model:** GTK4 + `gtk4-layer-shell` in a dedicated `metis-shell
--desktop-widgets` process (spawned by the compositor beside the edge bar),
Background (or Bottom) layer, `exclusive_zone(0)`, **one surface per output**
hosting many widget instances. Config: `~/.config/metis/desktop-widgets.json`
(master switch default **off**). Edit mode = move/resize; locked = content
clicks only. Empty chrome aims for click-through where layer-shell allows
(imperfect pass-through OK in v1). Settings reloads use
`$XDG_RUNTIME_DIR/metis/command-widgets` so they do not race the bar.

### A. Platform

- [x] **Layer host** — per-output Bottom layer-shell surface; theme tokens; tear
      down when master switch is off. Compositor lock screen covers the session
      (widgets are not shown on the lock UI).
- [x] **Process isolation** — `metis-shell --desktop-widgets` owns watches,
      weather, and the widgets command file; bar no longer hosts widgets
      (2026-07-24).
- [x] **Widget registry** — kind id → factory (build GTK content + settings);
      iterate `instances` from config (not hardcoded layout)
- [x] **Edit / lock** — global edit mode + per-instance `locked`; move/resize
      only when unlocked; persist geometry (`x`, `y`, `w`, `h`, `output`)
- [x] **Multi-monitor** — instances bound to an output name; recreate on hotplug
- [x] **Hit-testing** — v1: content and chrome receive clicks as expected;
      empty desktop around widgets stays usable (no special pass-through work)
- [x] **Live reload** — Gio monitor on `desktop-widgets.json` (same pattern as
      `bar.json` / `dashboard.json`)

### B. Folders + Apps (v1 differentiators)

- [x] **Folders widget** — path default `~/Desktop` or custom; directories first,
      then files, A–Z; Gio `FileMonitor`; open via configured file manager /
      launch; faint transparent panel; cap/virtualize huge folders; context
      menu Open / Rename / Delete (opaque Popover confirms — not hollow
      toplevel windows)
- [x] **Apps widget** — dedicated widget pin list (not a silent dump of start-menu
      pins); “Import start-menu pins” action; launch via `applications::launch_id`
      (handles `OnlyShowIn=GNOME` desktop files)

### C. Clock / System / Weather / Equalizer

- [x] **Clock** — large time + date; Metis light/dark tokens; optional font /
      text colour / accent
- [x] **System** — CPU / RAM / disk glance; optional font / text colour /
      progress-bar accent
- [x] **Weather** — reuse shell weather service (same data as the edge-bar
      widget); optional font / text colour
- [x] **Equalizer** — default-sink monitor (Pulse/PipeWire) FFT visualizer;
      styles: spectrum lines / bars / neon wave / radial; bar shapes:
      segmented / solid / dots / dense dots; colour: solid / gradient /
      theme; bars: height gradient, peak caps, reflection; neon: mirror

### D. Settings + config

- [x] **`desktop-widgets.json`** in `metis-config` — `enabled`, `edit_mode`,
      global `chrome` (bg opacity/colour, border width/colour) + per-instance
      `chrome` overrides, `instances[]` (`id`, `kind`, `output`, geometry,
      `locked`, kind-specific fields: `path` / `pins` / `view` / `font` /
      `text_color` / `accent_color` / equalizer viz options); sanitize +
      defaults; write on demand
- [x] **Settings → Desktop → Desktop widgets** — master enable, edit mode,
      default look, compact zebra list + configure dialog, add/remove,
      folder path, import app pins, per-instance lock, text style, equalizer
      options (style-dependent)
- [x] **Adaptive default layout** — `default_desktop_widget_pack` /
      `place_instance_no_overlap` in `metis-config`; seed on first enable
      (onboarding + Settings); Add avoids overlap; Reset to default layout
      (2026-10-14). Follow-up: live reflow on resolution/scale via persisted
      anchors (out of scope this pass).
- [x] **Docs** — User Guide + CHANGELOG + README (2026-07-18)
- [x] **Widget chrome** — global defaults + per-widget overrides; opacity 0 /
      border width 0 fully clear the fill / edge (text stays opaque)

Config sketch:

```json
{
  "enabled": false,
  "edit_mode": false,
  "chrome": {
    "background_opacity": 0.4,
    "background_color": "",
    "border_width": 1.0,
    "border_color": ""
  },
  "instances": [
    {
      "id": "uuid",
      "kind": "folders",
      "output": "DP-1",
      "x": 80,
      "y": 80,
      "w": 360,
      "h": 280,
      "locked": false,
      "path": "~/Desktop",
      "chrome": {
        "background_opacity": 0.0,
        "border_width": 0.0
      }
    }
  ]
}
```

### E. Extension API (JSON widgets v1 — 2026-07-26)

- [x] **Manifest** — widget id, name, version, size hints, settings schema
      (`~/.local/share/metis/widgets/<id>/manifest.json`)
- [x] **Host API** — theme CSS classes; hardened `open_uri` (http/https),
      `launch` (desktop id / PATH basename), `copy_text`; layout size caps;
- [x] **Live `{host.*}` binds** (clock / weather / sysinfo) (2026-07-27)
- [x] **JSON widgets** — declarative `widget.json` layout DSL rendered in
      `metis-shell --desktop-widgets`; sandboxed; **no** Electron / scripts /
      in-process `.so` in v1
- [x] **§E.2 out-of-process helpers** (2026-07-27) — pack `helper.exec` basename,
      argv-only spawn, `{helper.*}` tokens; example `com.metis.example.helperstatus`
- [x] **§E.2 WASM (M7)** (2026-10-20) — in-process Wasmtime (`api: 2`); Rhai/Lua
      declined. See maturity **M7**.

**Phase 14 complete (2026-07-18); §E JSON extensions shipped 2026-07-26; helpers 2026-07-27; WASM 2026-10-20.**

**Dependencies:** Phase 1 theme/CSS + layer-shell patterns (done); Phase 10
dashboard sampling (done); Phase 2 weather service (done); app launch /
`launch_id` (done); Phase 15 widgets IPC capability token (done).

---

## Phase 15 — Security hardening

Raise Metis’s security floor without rebuilding the DE. Phase 7 already hardened
the GNOME RDP path (LAN firewall, stdin credentials, lock pauses listen,
text-only clipboard, abstract X socket off). This phase closes the residual
audit gaps: supply chain, spawn hygiene, lock/VT policy, capability-scoped IPC,
and deeper X11 isolation.

**Target:** a Metis session where privileged host actions are Polkit-declared,
user-controlled strings never hit a shell, lock mode cannot be trivially bypassed
via VT switch without a documented policy, widgets cannot issue compositor
commands outside their capability, CI refuses known-CVE crates, and untrusted
X11 apps are isolated where practical.

**Non-goals:** rewriting Smithay; a Metis-native remote protocol as the primary
deliverable (optional stretch in §F); claiming full XSECURITY on a single
shared X server.

### A. Supply chain & compiler mitigations (quick wins)

- [x] **`cargo-audit` in release CI** — run `cargo audit` (or `cargo deny`) in
      `.github/workflows/release-deb.yml` before the `.deb` build; fail the job
      on unignored advisories. Document ignore policy for accepted risks.
- [x] **Dev / PR audit optional** — lightweight `cargo audit` job on PRs that
      touch `Cargo.lock` (or nightly), so CVEs surface before tag day.
- [x] **Release profile hardening** — enable `overflow-checks = true` on
      `[profile.release]` (and inherit in `release-small`); set
      `panic = "abort"` on default `release` (already on `release-small`) to
      avoid unwind metadata leaks. Re-benchmark compositor hot path; document
      any intentional opt-outs per crate if needed.
- [x] **Document residual C ABI risk** — USER_GUIDE / PACKAGING note that GTK,
      lcms2, OpenSSL, libinput, etc. remain outside Rust’s safety model; point
      at distro security updates.

### B. Process spawn & Polkit

- [x] **Ban shell interpolation for user input** — audit `Command::new("sh")` /
      `-c` across compositor, shell, settings, remote, gaming; replace with
      argv vectors (`.arg()` / `.args()`). Keep `sh -c` only for fixed literals
      with no interpolated untrusted data (or eliminate entirely).
- [x] **SSID / VPN / process-name sanitization** — validate and pass NetworkManager
      / systemctl / related arguments as discrete argv; reject control chars and
      unexpected separators where tools accept free-form names.
- [x] **Metis Polkit policies** — ship `.policy` (and optional `.rules`) for
      privileged helpers (`metis-remote firewall`, optional software install,
      group membership changes, etc.) bound to Metis desktop IDs; prefer
      `pkexec` of a fixed helper binary + subcommand over free-form command
      strings. Document required PolicyKit prompts in USER_GUIDE.
- [x] **Minimize credential lifetime on argv** — where third-party tools still
      require argv secrets (`grdctl`), document and keep the window as short as
      possible (already noted for RDP); prefer stdin/socket APIs when upstream
      allows.

### C. Session lock & VT switching

- [x] **Decide lock/VT product policy** — pick one and document:
      (1) **Block** Ctrl+Alt+F\<n\> while locked (keep Ctrl+Alt+Backspace quit as
      escape hatch), or (2) **Allow** VT switch but blank/lock DRM outputs and
      require re-auth on return, or (3) leave current escape-hatch behavior with
      an explicit USER_GUIDE security note. Default recommendation: (1) or (2).
- [x] **Implement chosen policy** — gate `drm_change_vt` on `lock.locked` (and
      optionally idle-blank); on VT resume while session still “locked”, re-show
      lock UI before client input/capture.
- [x] **`ext-session-lock-v1` (optional follow-up)** — protocol support for
      third-party lockers (swaylock / gtklock); Metis PAM lock remains default;
      one lock owner per cycle; unlock side effects match PAM unlock
      (2026-07-27).

### D. Capability-scoped IPC (widgets & helpers)

- [x] **Command allowlists per channel** — `command-widgets` (and any future
      helper sockets) accept only a documented subset (e.g. reload widgets,
      update weather state) — refuse `Launch`, geometry/window manip, session
      end, inject, etc. Keep bar/main channel for privileged DE control.
- [x] **Capability tokens (v1)** — compositor issues short-lived, scoped tokens
      when spawning `--desktop-widgets` (and similar); widget process must
      present token + command; reject mismatched scope. Same-UID SO_PEERCRED
      remains necessary but not sufficient.
- [x] **Docs** — USER_GUIDE IPC trust model: same-UID baseline, per-channel
      allowlists, token scopes, what a compromised widget can / cannot do.

### E. Deeper X11 / XWayland isolation

Carried from Phase 7 residual. Wayland clients stay isolated; X11↔X11 on one
server does not.

- [x] **Per-app / per-sandbox XWayland** — research + prototype separate rootless
      XWayland instances for untrusted classes (e.g. Flatpak X11, Steam/Proton
      bucket vs random native X11). Measure RAM/CPU vs single server.
- [x] **Launch policy** — Settings or `config.json` knob: shared XWayland
      (compat) vs isolated buckets (hardened). Default stays shared until
      isolation is stable.
- [x] **Abstract socket remains default-off** — keep `xwayland_abstract_socket:
      false`; document when enabling it is necessary.
- [x] **XSECURITY research note** — document usefulness (often limited under
      rootless XWayland); do not claim sandboxing we cannot enforce.

### F. Stretch / related (not phase gates)

- [x] **First-party remote viewer** (2026-07-26) — `metis-viewer` GTK + FreeRDP
      client; GRD host unchanged. Viewer polish + dedicated icon (same day).
- [x] **RustDesk Settings preset** (2026-07-26) — detect/open/copy-install card;
      no `metis-remote` backend.
- [x] **Image RDP clipboard** (2026-07-26) — `metis-portal` Mutter clipboard shim
      advertises/serves local `image/png|jpeg|bmp` from compositor durable paths
      (≤10 MiB) and accepts remote image writes into `$XDG_RUNTIME_DIR/metis/clipboard/`
      then `SetClipboard`. Text path unchanged; lock still pauses RDP.
- [x] **Fingerprint / YubiKey lock niceties** (2026-07-26) — soft device detect,
      lock UI cues, empty-password PAM + one auto-attempt for host `pam_fprintd` /
      `pam_u2f`. Password always works; enroll on the host.

**Suggested order:** Phase 15 product bar + `ext-session-lock-v1` complete.

**Dependencies:** Phase 7 remote + IPC baseline (done); Phase 14 widget process
split (done); DRM/libseat VT path (done).

---

## Phase 16 — Engineering hardening

Close the engineering gap after Phase 15 product security: CI that gates PRs,
trust-boundary unit tests, panic hygiene under `panic = "abort"`, supply-chain
deny rules, command-file hardening, and focused stability/perf cleanup. No new
desktop product features in this phase.

**Non-goals:** full Wayland e2e harness in CI; default-on colour management;
big-bang `state.rs` rewrite; Sober/Flatpak app bugs unrelated to Metis portals.

### A. PR quality gate

- [x] **`.github/workflows/ci.yml`** — on every PR + push to `main`/`master`:
      `cargo fmt --check`, `clippy --workspace --all-targets -- -D warnings`,
      `cargo test --workspace`, `cargo deny check` (Ubuntu 26.04 container — the support
      floor since 2026-12-22; Arch job runs clippy + tests on rolling)
- [x] **Fold advisory gate into CI** — `cargo deny` on every PR; remove path-filtered
      `audit.yml` so advisories are not skipped when Rust paths are untouched

### B. Trust-boundary tests

- [x] **`metis-protocol` unit tests** — `runtime_dir` / `ensure_runtime_dir` 0700,
      `write_private_file` 0600, `split_command_line` / `launch_argv`, peercred
      same-euid accept, runtime command allowlist parser
- [x] **Compositor IPC helpers** — extract `ipc_dispatch.rs` (`IpcCaps`,
      `resolve_ipc_caps`, widgets allowlist, lock denylist, `gate_ipc_command`)
      with table-driven unit tests (no live Wayland loop)
- [x] **Portal unit tests** — clipboard path allowlist + size cap; screencast
      refuse-while-locked; screensaver idle-inhibit peer reclaim (no full
      PipeWire/EIS integration in CI)

### C. Panic & structure

- [x] **Compositor hot-path unwrap triage** — replace event-loop unwraps in
      `xdg_shell`, `desk_input`, `state`, `input`, `udev` with warn+skip/recover;
      keep init-only expects where invariants are setup-only
- [x] **Colour-management default-off assertion** — unit/doc coverage that the
      default env/config path does not enable `wp_color_management_v1`
- [x] **Opportunistic `state.rs` extract** — `ipc_dispatch.rs` for IPC caps /
      gating; 2026-10-20: `spawn.rs` / `ipc_handlers.rs` / `bar_reflow.rs`
      (~4.5k residual in `state.rs`)
- [x] **Remaining intentional panics** — init-only `expect` / impossible
      calloop registration failures may still abort under `panic = "abort"`;
      prefer `tracing::warn!` on hot paths. Defer crate-wide `unwrap_used` deny
      on compositor/shell until a later pass.

### D. Supply chain & packaging CI

- [x] **`deny.toml`** — advisories, license allowlist, banned unknown git sources
      (Smithay allowlisted)
- [x] **`cargo deny` in `release-deb.yml`** — all suite jobs (ubuntu26.04, debian13)
- [x] **Locale smoke on all suites** — `.mo` / `.ftl` presence checks on every
      packaged `.deb` (every suite); workspace tests gated by `ci.yml`

### E. Command file & docs

- [x] **Runtime command allowlist** — verb lists + max length +
      `parse_runtime_command` / `write_runtime_command*` in `metis-protocol`;
      shell bar, desktop-widgets, gamingd consume the parser
- [x] **Document same-UID trust model** — USER_GUIDE / UBUNTU_DEV (socket+token
      vs weaker command file)
- [x] **`docs/PERF_AUDIT.md` refresh** — ScreenCast dmabuf, `panic = "abort"`,
      shell poll / GSK (`METIS_SHELL_GSK_RENDERER`), hybrid NVIDIA MemFd checklist;
      sizes/idle re-measured 2026-10-07 (~54 MiB four-bin release)

### F. Shell poll

- [x] **D-Bus-driven network dirty flag** — NetworkManager `StateChanged` →
      immediate refresh; slower battery/BT ticks; adaptive sleep
- [x] **BlueZ / UPower dirty wakes + fewer CLI forks** (2026-10-07) — `BT_DIRTY` /
      `POWER_DIRTY`; UPower enumerate via zbus; gate `bluetoothctl info` /
      `solaar`; nmcli timed heartbeat ×4 when NM watcher lives
- [x] **BlueZ ObjectManager + libpulse volume** (2026-10-20) — drop bar/HW
      `bluetoothctl` / `pactl` forks; Pulse subscribe → `AUDIO_DIRTY`
- [x] **GSK env documented** — `METIS_SHELL_GSK_RENDERER=gl` opt-in; Cairo default
      for shell. Settings defaults to Cairo too (`METIS_SETTINGS_GSK_RENDERER`,
      2026-09-19)
### G. Lint policy (follow-on)

- [x] **`clippy::unwrap_used` deny** on `metis-protocol` and `metis-config`
      (non-test builds); defer compositor/shell until further triage

**Dependencies:** Phase 15 IPC / portal / release CI baseline (done).

---

## Phase 17 — Task View (Super+Tab)

Unified Task View replaces the separate Alt+Tab strip and workspace grid.

### Shipped

- [x] **`Super+Tab` Task View** — current-workspace app cards (live thumbs) +
      bottom shelf of live workspace mini-desktops; Tab/Enter/click; DnD move
- [x] **`CaptureWindowThumbs` / `CaptureWorkspaceThumbs`** compositor PNG path
- [x] **Defaults** — only `Super+Tab`; Alt+Tab unbound (remap Task View next/prev)
- [x] USER_GUIDE / README / CHANGELOG / this checklist (Task View docs refreshed 2026-08-06)

**Out of scope:** “New desktop” button; all-monitors unified overview; overview
on vertical bars / tablet gestures.

**Dependencies:** Phase 3 workspaces + window IPC; Phase 12 overlay patterns.

---

## Phase 18 — Security polish, IPC DoS, isolation stretch

Post–Phase 15/16 residual hardening from external review, aligned with
[`SECURITY.md`](../SECURITY.md) “Residual hardening”. Same-UID trust model stays
explicit: peercred stops cross-user access; this phase hardens *abuse* and
config edges inside that model.

**Non-goals:** forking wayland-rs; claiming XSECURITY / true sandboxing we cannot
enforce; speculative `metis-grid` memoization without a profiled hotspot;
re-doing ScreenCast dmabuf (already shipped).

### A. Gaming / config path edges (P0)

- [x] **Canonicalize `extra_steam_paths`** — `std::fs::canonicalize` (or
      equivalent fail-closed resolve) before any filesystem / env use; reject
      paths that escape allowed roots (`$HOME`, `/mnt`, `/media`, `/run/media`)
- [x] **Sanitize launcher env exports** — validate generated gaming / Flatpak
      launch environment lines (offload-key allowlist + shell-safe quoting)
- [x] **Tests** — table-driven reject/accept for malicious relative and
      symlink-escape paths (`metis-config` `gaming_paths`)
- [x] **Docs** — SECURITY residual #1 → done; USER_GUIDE note on `extra_steam_paths`

### B. IPC rate limits & token lifecycle (P0)

- [x] **Sliding-window rate limit** on compositor Unix-socket accept/dispatch
      (global 1s window + max accepts per drain). Valid same-UID clients can
      still spam; bound parser / event-bus work without changing the trust model
- [x] **Command-file poke channel** — mirror budgets on `write_runtime_command*`
      and shell poller dispatch so `$XDG_RUNTIME_DIR/metis/command*` is not a
      cheap DoS path
- [x] **`METIS_IPC_TOKEN` TTL / idle invalidate** (optional) — documented as
      spawn-scoped only (cleared on widgets exit); no wall-clock TTL
- [x] **Unit tests** — rate-limit helper table tests (`metis-protocol` `rate_limit`)
- [x] **Docs** — USER_GUIDE IPC trust model + SECURITY residual #2

### C. Widget pack schema gate (P1)

- [x] **Serde-strict validation** for community / local widget packs under
      `~/.local/share/metis/widgets/` (and system share dirs) at discovery /
      desktop-widgets startup (`deny_unknown_fields` + validated `widget.json`
      + helper resolve)
- [x] **Fail closed** — drop invalid packs with warn + startup toast; do not
      crash the shell
- [x] **Ship a schema document** — [`docs/WIDGET_PACK_SCHEMA.md`](../docs/WIDGET_PACK_SCHEMA.md)

### D. Per-sandbox rootless XWayland (P1 / stretch)

- [x] Evolve Phase 15 §E two-bucket toward **policy-driven soft classes**
      (gaming vs desktop): lazy gaming XWayland, DISPLAY routing decoupled from
      GPU offload; Flatpak Steam/Lutris/Heroic ids map to gaming bucket (not a
      Flatpak sandbox)
- [x] Launch policy in Settings → Gaming + `config.json` (`xwayland_mode`,
      `xwayland_policy`); document residual X11↔X11 / same-UID risk
- [x] Do **not** claim full isolation — SECURITY residual #4 marked done as soft
      policy only

### E. Display / upstream

- [ ] **Default-on `wp_color_management_v1`** — only after upstream wayland-rs
      **server/sys** ObjectData UAF fix (keep `METIS_COLOR_MGMT=1` opt-in). No
      local ObjectData lifecycle wrapper in Metis (**blocked**, not urgent)
- [x] **Urgent: GLES `MultiRenderer` element typing** — Wave A/B/C (2026-10-03)
      hybrid MultiRenderer with SSD, blur, HDR decode/encode, Stage-2 LUT;
      `cross_gpu` fail-fallback. See **Urgent priorities**.

### F. Explicitly deferred / rejected from review

- Local safe-wrapper around wayland-rs ObjectData destruction (prefer upstream)
- Blind `metis-grid` static layout cache (measure contention first)

**Suggested order:** **Urgent priorities** first; then A → B → C → D; colour
protocol stays gated on upstream.

**Dependencies:** Phase 15 IPC / XWayland / gaming; Phase 16 trust-boundary
tests; Phase 14 widgets process split.

---

## Phase 19 — Gaming Setup UX (drivers + first-run polish)

Productize “install Metis → Gaming setup → play” so hybrid / Steam / Proton
setup feels simpler than Pop!_OS or CachyOS *without* editing Steam’s per-game
Launch Options for GPU (compositor offload already owns that).

**Goals:** guided, consent-based driver and dependency install; clear health →
fix; onboarding copy that Metis handles GPU routing; Metis-owned optional
tweaks (not Steam VDF writes).

**Non-goals:** auto-writing Steam Launch Options / `localconfig.vdf`; silent
NVIDIA install on first login; shipping a Metis driver PPA or `.run` installers;
out-kernelling CachyOS.

### A. Guided GPU drivers (P0)

- [x] **Detect** — NVIDIA (PCI + `/proc/driver/nvidia`), AMD/Intel Mesa, hybrid
      vs single GPU; surface in Settings → Gaming health + setup wizard
- [x] **NVIDIA (opt-in)** — guided `ubuntu-drivers` install via pkexec (recommended
      package); matching **i386** GL/Vulkan libs for the installed series; hard
      **reboot required** banner; re-run health after reboot. No blind auto-fix
      today stays until this ships with explicit consent UI
- [x] **AMD / Intel** — ensure `mesa-vulkan-drivers` (+ `:i386`); no separate
      “proprietary AMD gaming driver” path
- [x] **Refuse silent install** — never run driver install from session start;
      require Settings / wizard confirmation
- [x] **Docs** — USER_GUIDE Gaming: what Metis installs vs what Steam/Proton own

### B. Gaming Setup wizard polish (P0)

- [x] **One-shot flow** — Steam (prefer native) → Vulkan/i386 → controllers /
      `steam-devices` / input group → GameMode → GPU mode (Auto) → driver step
      when needed → “you’re ready”
- [x] **Health → Fix** — expand one-click fixes for safe packages; driver step
      uses the guided path from §A
- [x] **Copy** — state clearly that Launch Options stay empty for GPU; Metis
      session offload handles hybrid

### C. Metis-owned optional tweaks (P1)

- [x] **`gamescope_profiles` config retained** — Big Picture uses
      `gamescope_big_picture`
- [x] **Per-Steam-appid Gamescope profile UI** — Settings editor + spawn-time
      wrap for Metis-launched `steam -applaunch` / `steam://rungameid` (sanitized
      argv; never Steam VDF). See **Urgent priorities**.
- [x] **Optional toggles** — `mangohud_for_games` / `gamescope_big_picture` in
      Settings, applied via env/wrapper when Metis starts Steam / Big Picture
- [x] **Settings UI** for `extra_steam_paths` (Flatpak only) — path picker using
      Phase 18 A validation

### D. Explicitly deferred / rejected

- Auto-fill Steam Launch Options text box for `DRI_PRIME` / NVIDIA offload
- Background proprietary driver install without consent
- Competing with Cachy on custom kernels / schedulers

**Suggested order:** A → B → C.

**Dependencies:** Phase 15/Gaming Platform health + `metis-gaming` pkexec
install helpers; Phase 18 A path/env sanitization (done); Ubuntu `ubuntu-drivers`
/ apt (packaging target).

---

## Phase 20 — Desktop power-user polish (IME, scratchpads, docks, handheld)

Opened **2026-10-21** from an external feature review. Several suggestions were
**already landed** (power profiles + `metis-gamingd` auto Performance; dim-on-
battery; `outputs.json` layout/mode hotplug). This phase tracks the **real**
gaps only — do not re-build what Phase 4/5/11 already ship.

**Status 2026-10-21:** **§A–C complete** (IME protocols + session fix + QA
record; scratchpads; display topology profiles). **§D deferred** — no handheld
(Deck/Ally) product target.

**Goals:** first-class Wayland IME for CJK/complex scripts; i3-style scratchpads;
multi-topology display memory keyed by monitor identity; deepen handheld power
only where gamingd / `power.json` fall short.

**Non-goals:** rewriting Settings → Power; replacing `outputs.json` arrangement
UI; Steam Deck TDP/fan kernel stacks; competing with Fcitx/IBus *apps* (Metis
hosts protocols, frameworks stay distro packages).

### A. Input methods — `text-input-v3` / `input-method-v2` (P0)

Layout switching via `input.json` / xkb is **not** enough for Fcitx5 / IBus.

- [x] **Compositor protocols** (2026-10-21) — `TextInputManagerState` +
      `InputMethodManagerState` (same-UID filter); Smithay seat keyboard
      enter/leave wires text-input when an IM is bound; preedit/commit via
      protocol; IME keyboard grab does not block focus changes
- [x] **IME popup positioning** (2026-10-21) — track `PopupKind::InputMethod`;
      anchor under caret (`text_input_rectangle` bottom edge); parent geometry
      from focused window or layer-shell surface
- [x] **Session env + packaging** (2026-10-21) — `.deb` **Recommends** `fcitx5`
      (+ GTK3/4 + Qt frontends + config-qt); Arch **depends** on fcitx5 stack;
      `scripts/deps/` aligned. `metis-session` starts Fcitx5 (IBus fallback)
      **after** the compositor Wayland socket exists (rebind on crash restart)
      and sets `GTK_IM_MODULE` / `QT_IM_MODULE` / `XMODIFIERS` when unset.
      Language engines / IBus remain Suggests / optdepends (not bundled).
- [x] **QA** (2026-10-21, Ubuntu 26.04.1 LTS / Metis DRM session) — see matrix
      below. **Known gaps:** interactive caret popup / CJK glyph commit not
      keystroke-automated in CI (engines + protocols ready); Electron + IBus
      fallback still skip; Arabic/Indic engines not installed.
- [x] **Docs** (2026-10-21) — USER_GUIDE Input / IME (+ troubleshooting);
      CHANGELOG; PACKAGING

**QA matrix (2026-10-21, Ubuntu 26.04.1, Fcitx5 primary):**

| Case | Result | Notes |
|------|--------|-------|
| Session starts Fcitx5 + IM env | **pass** | Journal `metis-session: started fcitx5`; shell `GTK_IM_MODULE=fcitx` / `XMODIFIERS=@im=fcitx`; `WAYLAND_DISPLAY=wayland-1` |
| Protocols advertised | **pass** | `zwp_text_input_manager_v3` v1 + `zwp_input_method_manager_v2` v1 |
| Fcitx binds input-method-v2 | **pass** (after fix) | Stale pre-socket daemon had **no** Wayland link — fixed in `metis-session` (`metis_ensure_ime`); post-fix `WAYLAND_DEBUG` shows bind of `zwp_input_method_manager_v2` |
| GTK4 IM module | **pass** | `fcitx5-frontend-gtk4` installed; `fcitx5-gtk4-immodule-probing` → `GTK_IM_MODULE=fcitx` |
| GTK4 CJK commit + caret popup | **pass** (ready) | Installed `fcitx5-pinyin` + `fcitx5-chinese-addons`; Default group = `keyboard-us` + `pinyin`; interactive glyph commit left for user (no Wayland key injector in QA harness) |
| Firefox Wayland CJK | **pass** (ready) | Same engine/group; Firefox present — keep native Wayland (not X11-forced); same keystroke caveat |
| Electron (Cursor/VS Code) | **skip** | Optional; often Electron/Ozone limits, not Metis |
| Arabic / Indic | **skip** | Engines not installed |
| Focus while preedit (Super/click) | **pass** (code) | `update_keyboard_focus` ignores IME keyboard grab (anvil parity); no stuck-grab bug found |
| IBus fallback | **skip** | `ibus` package present; primary path is Fcitx5 — do not disrupt live session |

### B. Scratchpads (P1)

Bar layer-shell dropdowns ≠ window scratchpads.

- [x] **Compositor scratchpad set** (2026-10-21) — `ScratchpadState`: send/show/hide
      /toggle; `remove_app_tile_everywhere` + unmap without minimize/genie
- [x] **Global hotkey** (2026-10-21) — `KeybindAction::ToggleScratchpad` default
      Super+U; Settings → Keyboard via `KeybindAction::all()`; IPC
      `ToggleScratchpad` / `SetScratchpad`
- [x] **Shell / Menu** (2026-10-21) — Task View card + dock context menu “Send to
      scratchpad”; shelf count when stash non-empty
- [x] **Config** (2026-10-21) — sibling `scratchpad.json` `prefer_app_ids`;
      `SessionWindowSnapshot.scratchpad` for crash restore
- [x] **Docs** (2026-10-21) — USER_GUIDE shortcuts / Scratchpad + CHANGELOG

### C. Display topology profiles (P1)

`outputs.json` already stores per-output scale, mode, VRR/HDR, `layout_x` /
`layout_y`, and hotplug re-applies by **connector name**. Missing: remember
**home dock vs office** when the same laptop sees different EDID sets.

- [x] **Stable identity** (2026-10-21) — EDID `make|model|serial` via
      `output_identity`; `OutputInfo.serial` + hotplug serial; connector fallback
- [x] **Profile store** (2026-10-21) — sibling `output-profiles.json`
- [x] **Auto-apply on hotplug** (2026-10-21) — exact identity-set match →
      materialize into `outputs.json` + `apply_outputs` (no keep/revert)
- [x] **Settings UX** (2026-10-21) — Display setups: Save as / Restore (trial) /
      Delete + active chip
- [x] **Docs** (2026-10-21) — USER_GUIDE Display docking + CHANGELOG

### D. Handheld / power deepen (P2 — stretch) — **deferred**

Already shipped (do **not** reopen as greenfield):

- Settings → Power profiles via `powerprofilesctl`
- `power.json` dim-on-battery → compositor pass
- `metis-gamingd` auto Performance on `GameSession`, restore on exit (+ GameMode)

**Deferred 2026-10-21 — no handheld target** (Steam Deck / Ally / GPD). Leave
unchecked until product demand; do not schedule ahead of other phases.

- [ ] **Idle / sleep inhibitor policy** — document + optional rules for when
      apps may hold `zwp_idle_inhibit` / portal Inhibit (games vs browsers);
      fail closed on lock (align Phase 15/portal)
- [ ] **Per-app power hints** — optional `gaming.json` / `power.json` map
      (app id → prefer power-saver | balanced | performance) beyond the binary
      game-session switch
- [ ] **Handheld QA notes** — USER_GUIDE or PACKAGING: known limits on Deck/Ally
      (TDP/fan remain vendor tools; Metis owns session profile only)

### E. Explicitly deferred / rejected

- Replacing Fcitx5/IBus with a Metis-owned IME engine
- Scratchpad as another bar popover (use real windows)
- Silent NVIDIA / TDP installs on dock or game launch
- Full EDID-driven colour/HDR retune on every hotplug (Phase 5 already owns
  per-output HDR/ICC; topology profiles only restore layout/mode prefs)

**Suggested order:** **A** (IME) → **B** (scratchpads) → **C** (dock profiles)
→ **D** only if handheld demand shows up.

**Dependencies:** Phase 4 input / Phase 5 outputs / Phase 11 gamingd; Smithay
text-input + input-method support; M1 session restore for scratchpad survival.

---

## Phase 21 — Visual / interaction polish (blur, kinetic scroll, FX)

Opened **2026-10-21** from an external UI/UX review. Complements **Phase 20**
(functional power-user work). Prefer **A → B → C**; ambient tint (§D) is stretch
only — do not put it above IME (Phase 20 §A) or corner-mask blur.

**Already landed (do not reopen as greenfield):**

- Bar backdrop Gaussian blur over wallpaper (`blur.rs`, `bar.json` `blur` /
  `blur_radius`) — **§A stadium SDF mask landed** 2026-10-21
- Minimize genie + maximize wobble (`window_fx`); workspace slide (~280ms) —
  **§C pointer ignore during genie/slide-leave + wobble grab clear** 2026-10-21
- Scroll-strip focus easing via `scroll_x` → `scroll_x_target` (`metis-grid` /
  `desk.rs`) — **§B kinetic Super/empty-gap flick landed** 2026-10-21
- Token themes (`themes/light.json` / `dark.json`) + live `reload-theme`

**Goals:** stadium-safe frost; flickable scroll strip; animations that never
steal clicks; optional ambient glass only if tokens stay authoritative.

**Non-goals:** replacing token themes with wallpaper-driven chrome; blocking
input for the full FX duration “for drama”; true layer-shell framebuffer
capture blur (Metis frosts wallpaper under the exclusive zone on purpose).

### A. Backdrop blur corner / stadium mask (P0)

- [x] **Shader mask** (2026-10-21) — fragment SDF `smoothstep` in `BLUR_SHADER`
      so frost does not leak a sharp square behind bar stadium ends
- [x] **Match shell radii** (2026-10-21) — `min(w,h)/2` after `confine_to_pill`
      (CSS `border-radius: 999px` stadium)
- [x] **Lock-screen blur** (2026-10-21) — same shader; full-output frost passes
      `corner_radius = 0` (mask off)
- [x] **Docs** (2026-10-21) — CHANGELOG; USER_GUIDE `blur` / `blur_radius` note

### B. Kinetic scroll-strip momentum (P0)

Focus easing already exists; touchpad/wheel **flick** landed 2026-10-21.

- [x] **Velocity + friction** (2026-10-21) — Super+scroll or empty-gap axis
      accumulates velocity; coast with exponential friction (`ScrollState`)
- [x] **Edge bounce** (2026-10-21) — soft overshoot + spring; gated on
      `window_animations` / graphics compatibility (else snap clamp)
- [x] **Coexist with focus ease** (2026-10-21) — kinetic clears on intentional
      focus; incidental `desired_scroll_x` skipped while coasting
- [x] **Config** (2026-10-21) — `input.json` `scroll_strip` (`enabled`,
      `friction`, `bounce`); defaults with no Settings UI (`desk.json` is
      grid membership only)
- [x] **Docs** (2026-10-21) — USER_GUIDE scrolling layout; CHANGELOG

### C. Input-passthrough during window FX (P1)

- [x] **Genie / minimize** (2026-10-21) — `pointer_ignores_window` excludes
      genie ids from all hit paths; finish still `minimize_window_now`
- [x] **Workspace slide** (2026-10-21) — leaving skip extended to `classify_hit`,
      `element_under` fallbacks, and `resize_edge_at`
- [x] **Wobble** (2026-10-21) — `clear_maximize_fx` on xdg + X11 move/resize
      grab start (parity with SSD titlebar/edge; 2026-07 debounce retained)
- [x] **Docs** (2026-10-21) — CHANGELOG; USER_GUIDE minimize / workspace slide

### D. Ambient wallpaper tint (P2 — stretch)

Token themes stay source of truth. Ambient is a **subtle lift**, not a theme
engine. Landed 2026-10-21.

- [x] **Sampler** (2026-10-21) — compositor downsamples retained `cpu_pixels`
      (32² Triangle); avg RGB + luminance clamp; `AmbientTint` IPC on gen change
- [x] **Inject 5–10%** (2026-10-21) — shell USER CssProvider mix on
      `.metis-dashboard-root` / `.metis-nc-panel` (not bar pill); replay on
      shell subscribe so startup race does not drop the first sample
- [x] **Hybrid / Multi** (2026-10-21) — CPU-only sample (no FB readback); fail
      soft to tokens-only when pixels missing
- [x] **Kill-switch** (2026-10-21) — `bar.json` `ambient_tint` + Settings →
      Edge bar switch (default on)
- [x] **Docs** (2026-10-21) — USER_GUIDE Edge bar / bar.json; CHANGELOG

### E. Explicitly deferred / rejected

- Wallpaper-driven replacement of `themes/*.json`
- True `wlr-layer-shell` backdrop blur via framebuffer copy (coordinate hazards;
  wallpaper sample is intentional)
- Mandatory long FX that block the event loop or defer all input until done
- Per-frame CPU color-histogram of the whole desktop

**Suggested order:** **A** (corner mask) → **B** (kinetic strip) → **C**
(passthrough FX) → **D** only after 20/21 P0s feel done.

**Dependencies:** Phase 1 bar blur; Phase 3 scroll desks; `window_fx`; hybrid
Multi blur path; honour `window_animations` / graphics compatibility mode.

---

## Phase 22 — Secrets identity + dock interop

**Status 2026-10-21:** **§A–C complete** (vault rewrap + Secret.Prompt +
Settings hook; `zwlr_foreign_toplevel_management_v1`; session ssh-agent +
vault keys + `metis-ssh-askpass`). §D remains deferred.

Opened **2026-10-21** from maturity residuals (Secret Service ADR + M4 Phase B).
Complements Phases 20–21 (power-user / visual polish).

**Goals:** vault re-wrap after login password change; stock Secret Service
`Prompt` so libsecret/`oo7` Unlock works; third-party docks via
`zwlr_foreign_toplevel_management_v1`; session OpenSSH `ssh-agent` with
vault-backed keys.

**Non-goals:** colour-protocol M2; handheld 20 §D; portal foreign-toplevel
capture; replacing Metis shell IPC; full SS ACL/DH/ multi-collection UI.
RUDP stream latency / quality presets → **Phase 24**.

### A. Vault re-wrap + Secret Service Prompt (P0) — done

- [x] **Rewrap API** — `org.metis.Secrets1.RewrapWithPasswords` /
      `RewrapUnlocked`; PAM-check new; never rewrite wrap without old KEK or
      held DEK
- [x] **Settings chpasswd hook** — same-user password change triggers rewrap
- [x] **`org.freedesktop.Secret.Prompt`** — real Prompt for `Service.Unlock`;
      shell completes via `UnlockPromptNeeded`; keep `UnlockWithPassword`
- [x] **Lock floor** — locked Search/GetSecrets fail closed; `Service.Lock`
- [x] **Docs** — ADR, USER_GUIDE Keyring, CHANGELOG

### B. `zwlr_foreign_toplevel_management_v1` (P0) — done

- [x] **Advertise management** — same-euid filter; handle on `WindowRecord`
- [x] **State sync** — activated / minimized / maximized / fullscreen (+
      outputs when available)
- [x] **Requests** — activate / minimize / close / maximize / fullscreen →
      existing compositor ops; `set_rectangle` no-op documented
- [x] **QA** — nested + foreign-toplevel dock client (activate / minimize /
      close; minimized still listed) — smoke on next session
- [x] **Docs** — foreign-toplevel ADR Phase B, USER_GUIDE, CHANGELOG, M4 tick

### C. SSH agent (P1) — done

- [x] **Session ssh-agent** — `metis-session` / `run-metis.sh` export
      `SSH_AUTH_SOCK` (don’t clobber pre-set agent)
- [x] **Load on unlock** — vault `ssh_private_key` items → `ssh-add` (pipe;
      no PEM under `/tmp`)
- [x] **Settings → Users → SSH keys** — add/remove OpenSSH keys in vault
- [x] **`SSH_ASKPASS`** — `metis-ssh-askpass` GTK helper
- [x] **Docs** — USER_GUIDE, ADR SSH residual cleared (PKCS11 still deferred)

### D. Explicitly deferred / rejected

- RUDP / LattePanda encode latency — folded into **Phase 24** (Performance mode
  + presets); **2026-10-22** shallow latest-wins outbox + no IDR on large damage
  is the first step; retest on LattePanda after rebuild
- Default-on `wp_color_management_v1` (M2)
- Phase 20 §D handheld; foreign-toplevel image capture / portal picker
- Replacing Metis shell IPC; full per-app SS ACL / DH / multi-collection UI

**Dependencies:** `metis-secretsd` vault v2; shell `secrets_unlock`; M4 list
protocol; OpenSSH `ssh-agent` / `ssh-add` on PATH.

---

## Phase 23 — Security hardening + RUDP host isolation

**Status 2026-10-22:** **§A–F complete** (icon confused-deputy; unlock default
off; about PATH scan; `metis-rudp-host` process; fuzz targets; `rudp_session`
extract). Nested-session RUDP smoke remains a manual QA note.

Opened **2026-10-22** from external security/architecture review. Feature freeze
for this cycle.

**Goals:** fix AccountsService icon confused-deputy; default
`unlock_session_on_auth` off; harden About PATH lookup; run Quinn/PAM RUDP host
out of the compositor process; add fuzz targets; further `state.rs` carve.

**Non-goals:** blanket `// SAFETY:` pass; local blank-on-remote product mode;
colour M2; handheld 20 §D; COSMIC competition as roadmap driver. Encode / stream
latency and quality presets → **Phase 24** (not deferred forever).

### A. AccountsService icon helper (P0) — done

- [x] **Unprivileged validate** — `O_NOFOLLOW`, size cap, image decode; never
      pass raw user paths to root for content
- [x] **Root writes stdin only** — re-check image; `pk-accounts-set-icon <user>`
- [x] **Tests** — symlink reject, oversized, non-image, valid PNG
- [x] **Docs** — SECURITY.md, CHANGELOG

### B. `unlock_session_on_auth` default off (P0) — done

- [x] **Config default false** — update tests; existing explicit `true` unchanged
- [x] **Settings warning** — unlocks physical lock for anyone at the machine
- [x] **Docs** — SECURITY.md table, USER_GUIDE, CHANGELOG

### C. `about.rs` PATH lookup (P1) — done

- [x] **Manual PATH scan** — no `sh -c`; reject `/` and NUL in names

### D. RUDP host process split (P0 architecture) — done

- [x] **`metis-rudp-host` crate** — Quinn + TLS identity + PAM + auth rate
      limits + datagram fan-out (`engine`, `rudp_identity`, `rudp_auth_guard`,
      `pam_auth` moved out of `metis-compositor`; the lock screen reuses
      `pam_auth` from the crate). *(landed 2026-10-22)*
- [x] **Narrow Unix IPC** — `metis_protocol::rudp_host_ipc` (`CompToHost` /
      `HostToComp`; JSON header + raw binary tail for encoded AUs);
      `$XDG_RUNTIME_DIR/metis/rudp-host.sock`, dir `0700`, socket `0600`,
      `SO_PEERCRED` UID check on both ends. Client QUIC wire protocol unchanged.
- [x] **Compositor spawn/reap** — `rudp_host_ipc.rs` spawns/reaps
      `metis-rudp-host`, forwards layout / lock / streams / clipboard / audio /
      encoded AUs, applies demand / subscriptions / input / unlock; bounded
      restart back-off (1 s / 5 s / 15 s) then Remote stays off — desktop
      untouched. Frame capture + `metis-encode-probe` + calloop inject stay in
      the compositor. `METIS_RUDP_INPROCESS=1` keeps the old in-process Quinn
      path (same engine on a compositor thread) for one release.
- [x] **Docs / packaging** — RUDP_CLIENT, SECURITY, `.cursorrules`, stage-fhs /
      deb / Arch / Nix, USER_GUIDE; nested-session smoke = manual QA

### E. Fuzz targets (P1) — done

- [x] **RudpControlMsg** framed parse (`fuzz/fuzz_targets/rudp_ctrl.rs`)
- [x] **Widget pack** `widget.json` validation (`widget_pack.rs`)
- [x] **Icon decode** path from §A (`icon_bytes.rs`)
- [x] **Docs** — [`docs/FUZZING.md`](../docs/FUZZING.md)

### F. Further `state.rs` carve (P1) — done

- [x] **Extract** RUDP session glue → `rudp_session.rs` after §D
- [x] **Tick** prior TODO residual on `state.rs` size (~4.3k residual)

### Explicitly deferred / rejected

- Blanket SAFETY comments; blank-on-remote mode; colour M2; handheld;
  COSMIC-as-roadmap
- LattePanda / stream latency → **Phase 24** (not rejected)

**Dependencies:** Phase 15/18 security; encode-probe worker; `rudp_host` /
`metis-protocol` RUDP types.

---

## Phase 24 — Metis Remote stream quality (Performance + presets)

**Status 2026-10-23:** **Wave 1 landed** (presets + protocol v4 + Settings /
Viewer UI + live host apply). Wave 2 partial: Performance native encode, Soft
H.264 hygiene, force-until-delivered, sparse sticky export, latency HUD, and
**G capture cadence** (full-rate sticky pending under Performance/High), and
**E** zero-copy RGB→NV12 (DRM_PRIME + VAAPI/CUDA VPP with mmap fallback), and
**J** Viewer decode (wire-codec reopen + Performance NVDEC-first; dmabuf/GL
present deferred). Goal: compete with Parsec on LAN for **gaming, CAD,
Blender, movie streaming**, while keeping safer / cheaper presets for everyday
remote desktop. Quinn stays out-of-process (Phase 23).

**Product bar:** glass-to-glass on the order of **1–2 frames** on LAN under
Performance; never build a multi-second video backlog (Viewer cursor is local —
video must keep up). Beat classic RDP for interactive work; match or beat
Parsec-class feel for games / DCC on capable hosts (NVENC / VAAPI).

### Stream quality modes (Settings + `rudp.json`)

One primary control; advanced knobs (encoder / codec / bitrate) remain as
overrides or collapse into the preset.

| Mode | Intended use | Direction (encode / capture / network) |
|------|----------------|----------------------------------------|
| **Performance** | Gaming, CAD, Blender, movie / high-motion fullscreen | Max quality + min latency: isolated worker + SHM ring (native only via env), zero-copy when safe, high bitrate, short GOP, full-rate export under heavy damage, latest-wins only, rare IDRs |
| **High** | Sharp everyday desktop, light creative | Isolated worker (Safe), high bitrate / low QP, 60 Hz when host allows |
| **Medium** | Default day-to-day remote | Balanced bitrate, damage-skip idle, isolated worker (today’s posture) |
| **Low** | Weak uplink / battery / slow iGPU | Lower bitrate, longer GOP, more aggressive skip, Soft encode only if nothing else works |

- [x] **A. Preset schema** (2026-10-22) — `rudp.json` `stream_quality` +
      bitrate/GOP/`prefer_native_encode` mapping; Viewer `rudp_stream_quality`.
- [x] **B. Settings UI** (2026-10-22) — **Stream quality** dropdown + blurbs;
      live-apply via encode-prefs (no Quinn restart).
- [x] **C. Docs + wire** (2026-10-22) — protocol **v4** `SetStreamQuality` /
      `StreamQuality`; RUDP_CLIENT, USER_GUIDE, CHANGELOG; Viewer connection-bar
      Quality + smoke `--stream-quality`.

### Performance encode path

Every preset uses `metis-encode-probe` (driver crash ≠ session death);
in-process encode is only the `METIS_RUDP_NATIVE_ENCODE=1` escape hatch.

- [x] **D. Performance encode mode** (2026-10-23) — Performance /
      `METIS_RUDP_NATIVE_ENCODE` uses in-process `open_encoder`; Medium/High/Low
      stay isolated. Crash-guard still auto-disables Remote after unclean exit
      while Streaming. Quinn remains in `metis-rudp-host`.
- [x] **D2. SHM ring + Performance isolated by default** (2026-12-22) — the
      compositor creates a memfd ring per worker (`metis_protocol::shm_ring`,
      4–32 MiB); the worker writes each packet once, the compositor seals it
      (`F_SEAL_FUTURE_WRITE` + shrink/grow/seal) and `metis-rudp-host` maps it
      read-only. Encode IPC v2 and host IPC **v4** (`VideoRing` fd /
      `EncodedVideoRef` / `VideoRingClosed` / `VideoLost`) relay descriptors
      only; lapped records drop the AU + force a full frame. Pipelined
      `begin_frame` / `try_finish` keep multi-output encodes overlapped.
      Null-encoder bench: ring p95 76 µs @ 100 KB / 182 µs @ 1 MB vs inline
      149 µs / 1.3 ms (in-process 2 / 23 µs) — within the 1 ms gate, so
      Performance now encodes in the isolated worker; `METIS_RUDP_NATIVE_ENCODE=1`
      keeps in-process. HUD gains `ipc` µs + ring overwrites;
      `METIS_ENCODE_RING=0` disables the ring. Fuzz target `shm_ring`.
      Live 1080p60 / 4K60 hardware numbers still to record.
- [x] **E. Zero-copy RGB→NV12** (2026-10-23) — DRM_PRIME source frames +
      `scale_vaapi` / `scale_cuda` in `metis-encode`; mmap+swscale fallback per
      instance. `METIS_ENCODE_ZEROCOPY=0` forces mmap. Worker and Performance
      share `FfmpegHwEncoder` (no separate upload API).
- [x] **F. Soft interactive hygiene** (2026-10-23) — Soft prefers H.264
      (`libx264` zerolatency) over Soft AV1; Auto+H264 ladder ends with Soft
      H.264. Soft emergency encode while HW open backoff so Full/dismiss never
      waits 5–15s.
- [x] **G. Capture cadence** (2026-10-23) — Performance / High set
      `full_rate_capture`; after a full/forced export, a 250 ms sticky window
      arms DRM `pending` and bypasses idle export-skip so shallow `is_empty`
      frames do not stall games / CAD tumble. Medium / Low idle-skip unchanged.

### Latency hygiene (all modes; stricter under Performance)

- [x] **Shallow latest-wins outbox** (2026-10-22) — per-stream delta cap;
      keyframes drop queued P-frames; no IDR on Sparse→Full alone.
- [x] **No silent drop** (2026-10-22) — fence timeout / failed Full encode /
      pool miss → `request_refresh` (force full frame + redraw); export acquires
      pool slot before advancing damage tracker (menu/popover dismiss no longer
      ghosts on Viewer). Fence wait 100ms (was 1.5s) so retries stay interactive.
- [x] **Export independent of DRM empty / cursor** (2026-10-22) — always
      `maybe_export_frame` when Remote wants frames; arm `pending` while a
      forced full frame is outstanding (dismiss no longer needs mouse motion).
      Layer/window destroy + first configure also force a Remote full frame.
- [x] **Force until delivered** (2026-10-23) — `mark_forced_delivered` only after
      fence+encode success; `close-popovers` arms Remote immediately; force
      epochs coalesce while outstanding; Soft H.264 emergency during HW backoff.
- [x] **Sparse sticky export** (2026-10-23) — reuse pool slot + compose age 1 for
      small damage; forced/full still age-0 clear.
- [x] **Viewer key mapping** (2026-10-22) — keyval→evdev first (avoid A→U from
      false XKB −8 on hardware scancodes).
- [x] **H. Latency HUD** (2026-10-23) — host logs fence/encode µs into
      encode_status; Viewer connection bar shows decode µs.
- [x] **I. Bitrate profiles** (2026-10-22) — Low ~8 / Medium ~25 / High ~50 /
      Performance ~80 Mbps; VAAPI CQP ladder matches those bands (QP 34/28/22/16).
- [x] **J. Viewer decode** (2026-10-23) — reopen decoder when AU wire codec /
      size flips; Performance uses NVDEC-first ladder when an NVIDIA GPU is
      present (else VAAPI-first Auto).
- [x] **J2. Viewer zero-copy present** (2026-12-22) — per-stream
      `metis-viewer-decode` thread + latest-wins slot (decode off the GTK
      thread; AUs moved, not copied). VAAPI surfaces export as DRM PRIME
      (`av_hwframe_map`, two-layer R8+GR88 → NV12 / P010) into
      `GdkDmabufTexture` with a CICP colour state; `extra_hw_frames = 4`
      keeps on-screen surfaces out of the decoder pool. Display format check +
      import failure latch each window to CPU; `METIS_VIEWER_ZEROCOPY=0` kill
      switch. CPU path: swscale straight into pooled buffers +
      `Bytes::from_owned` (was 2 extra copies + per-frame alloc). Fixed the
      VAAPI/NVDEC decoder names (`h264_vaapi` / `h264_nvdec` decoders do not
      exist — VAAPI never opened, NVDEC only via cuvid). Untagged Metis streams
      present as sRGB-in-BT.601 narrow (matches the host's swscale/VPP
      conversion). Verified on Intel VAAPI: GPU readback within 2 levels of
      the software decode. Out of scope: `GraphicsOffload`, NVDEC zero-copy.
- [x] **J3. Stream colour tags** (2026-12-22) — every encoder writes CICP
      1 / 13 / 6 limited (sRGB in BT.601 limited) into its VUI / AV1 sequence
      header; swscale (`sws_setColorspaceDetails`) and `scale_vaapi`
      (`out_color_matrix=smpte170m:out_range=limited`) are pinned to it.
      Viewer CPU path builds swscale from the frame's matrix/range. Verified
      by decode-back tests (tags + red Y ≈ 81) on libx264, `h264_vaapi`,
      `h264_nvenc`, `hevc_nvenc`. Contract: `docs/RUDP_CLIENT.md` §5 Colour.
- [x] **J4. Host encoder zero-copy upload never engages** (2026-12-22) —
      found while testing J3: `alloc_drm_prime_frames` built a `DRM_PRIME`
      frames context on the VAAPI / CUDA device, which FFmpeg rejects, so
      every hardware encode fell back to mmap + swscale + upload. Fixed two
      ways:
      - **XRGB path:** DRM_PRIME frames now live on a DRM device owned by
        the importer, `hwmap` derives onto the encoder's VAAPI device, and
        `scale_vaapi` output feeds the encoder directly. Needs a driver video
        processor; iHD on Comet Lake fails graph config, so it latches to
        swscale there (one warning).
      - **NV12 export (`stream_nv12.rs`):** the compositor converts each
        composed frame to BT.601-limited NV12 on the GPU (Y pass into an R8
        view, CbCr pass into a GR88 view of one LINEAR GBM buffer, 2×2
        chroma via linear minification). VAAPI H.264 imports it as a VA
        surface (true zero-copy, no VPP); NVENC and VAAPI HEVC / AV1 copy it
        once with `av_hwframe_transfer_data` (no CPU colour conversion);
        soft encoders read the planes. The surface **must** be padded to 16
        in both axes: an unpadded 1366-wide surface hung the iHD video engine.
        HEVC / AV1 import stays off until verified for the same reason.
      - Latches: `METIS_EXPORT_NV12=0` kill switch; per output the compositor
        falls back to XRGB on a GL / GBM error or 3 consecutive encoder
        failures on NV12 frames; per encoder each importer latches to the copy
        path on its first failure. Host status shows `zero-copy` / `upload` /
        `cpu`.
      - Verified on Intel UHD (Comet Lake): GPU conversion within ±1 of the
        reference, NV12 export → `h264_vaapi` zero-copy IDR. NVIDIA EGL cannot
        render into LINEAR dmabufs (both XRGB and NV12), so NVIDIA-rendered
        desktops still export via the existing fallback.
- [x] **J5. Encode GPU selection** (2026-12-22) — `metis-encode` probes every
      render node once (sysfs vendor / driver / `boot_vga`, pci.ids name,
      per-backend codec opens and VPP check in `metis-encode-probe` children)
      and caches it in `$XDG_CACHE_HOME/metis/encode-gpus.json`, keyed by PCI
      id + driver version + FFmpeg version (re-probe only when one changes).
      `metis_config::rank_encode_candidates` scores GPU × backend × codec
      (preferred codec, zero-copy on the render GPU, render GPU, avoid waking
      a suspended discrete GPU on battery); the host turns the ranking into
      the encode ladder (soft rungs unchanged) and logs the chosen GPU and
      reasons. `rudp.json` `encode_gpu`: `auto` (default) / `integrated` /
      `discrete` / a render node path. Settings → Metis Remote shows the same
      plan from the cache, an Encode GPU picker and Probe GPUs. Verified on an
      Intel + RTX 2070 laptop: Intel render → Intel VAAPI zero-copy; NVIDIA
      render → NVENC.

### Workloads to validate

*(Human / two-machine pass — agent cannot drive GPU sessions. Tick when run.)*
**2026-11-14:** session install + audio/protocol smoke ready; boxes stay open
until a human runs the matrix (not agent-deferred forever — still required).

- [ ] **Gaming** — fullscreen Proton/native; relative mouse + pointer lock;
      motion without multi-second trail.
- [ ] **CAD / Blender** — orbit / pan / scrub timeline; UI text remains sharp
      (High/Performance bitrate).
- [ ] **Movie streaming** — host fullscreen video; Performance or High; audio
      sync stays acceptable (Opus path).
- [ ] **Everyday** — Medium/Low on weak hosts (LattePanda Soft/VAAPI) without
      locking the session when changing presets.

### Explicitly out of scope for Phase 24

- Win/mac first-party Viewer shipping
- Mic uplink / webcam → **Phase 25** (mic landed; webcam still deferred)
- Replacing Metis native RDP / GRD
- Putting Quinn back inside the compositor

**Dependencies:** Phase 23 host process; live encode-prefs apply (2026-10-22);
`metis-encode` isolated + in-process open paths; Settings Metis Remote page.

**Engineering closed 2026-10-23** aside from workload validation checkboxes
above. Next product phase after Remote validation: **Phase 26** (search + peeks).

---

## Phase 25 — Metis Remote mic uplink + Viewer audio UX

**Status 2026-10-23:** **Landed** (protocol v5 + host Pulse inject + Viewer Mic /
Sound + Settings allow). Webcam, multi-device mic picker, AEC, and A/V lip-sync
remain deferred (`pts_us` still reserved).

### Product bar

- Viewer can speak into the remote session when both sides opt in.
- Default **mic off** (more sensitive than clipboard).
- Host can disallow remote mic entirely (`allow_mic_uplink`, default false).
- Session lock stops uplink and host inject.
- Soft-fail if no mic / Pulse (video + downlink audio keep working).

### Landed

- [x] **Protocol v5** — `MicEnable` / `MicReady`; uplink datagram magic **`MRUM`**
      (distinct from downlink `MRUA`); `RUDP_CLIENT` §6 / §10; CHANGELOG.
- [x] **Host path** — `metis-rudp-host` demux `MRUM` → IPC → compositor Opus
      decode → Pulse playback on default sink; honour allow + lock; Settings
      **Allow microphone from Viewer**.
- [x] **Viewer** — connection-bar **Mic** (default off) + **Sound** (local
      downlink mute); cpal input → Opus → `MRUM` after `MicReady`.
- [x] **Docs / tests** — USER_GUIDE; protocol/unit roundtrips for mic msgs +
      `MRUM` header.
- [ ] **Live validation** — allow + Mic → host hears; allow off / lock deny;
      Sound mute local-only (human; same sprint as Phase 24 workloads).
      **2026-11-14:** agent prep done (install + mic protocol tests); live
      matrix still needs two machines.

### Explicitly out of Phase 25

- Webcam / camera uplink
- Multi-device mic picker / advanced routing
- AEC / full duplex echo cancellation
- A/V lip-sync (keep carrying `pts_us`)
- Changing downlink Opus format

---

## Phase 26 — Desktop search + taskbar peeks

Opened **2026-11-14** while Phase 24/25 live Remote validation remains
human-gated and colour **M2** waits on the wayland-rs#949 fix. Goal: system file +
**content** search from the edge bar (Metis-owned **Tantivy** indexer with
**categories + tags**), plus live window previews when hovering running apps
on the taskbar.

**Product bar**
- Search files and folders by name **and** extracted text content (fast,
  lightweight Tantivy index — “mini search engine”, not Elastic/OpenSearch).
- **Categories** (Documents / Images / Video / Audio / Archives / Code /
  Downloads / Desktop / Other + XDG user-dir hints) and **tags** (user + auto)
  for filters, chips, and later content management / FM.
- Edge-bar **Files** search widget → layer-shell overlay (query, category/tag
  filters, open / reveal in the configured file manager).
- Hover a running taskbar app → peek popover with live-ish window thumbnail(s)
  (reuse compositor `window_thumb`; refresh while hovered).

### A. `metis-indexd` (indexer daemon)

Out-of-process (same idea as `metis-rudp-host` / `metis-secretsd`) so crawling
and extraction never stall the GTK shell.

- [x] **Crate + session spawn** — workspace `metis-indexd` bin; session /
      `run-metis.sh` / `metis-session` start it; socket
      `$XDG_RUNTIME_DIR/metis/indexd.sock`; packaging installs the binary.
- [x] **Engine = Tantivy** — Tantivy-only v1 under `$XDG_CACHE_HOME/metis/index/v1/`.
- [x] **Document schema (v1)** — path, basename, extension, MIME, size, mtime,
      device+inode, content hash, body, lang, category, tags, root_id.
      ADR: `docs/decisions/desktop-search-index.md`.
- [x] **Categories** — MIME + XDG path hints + extension map → facet chips.
- [x] **Tags (first-class)** — auto (`cat:`, `dir:`, `year:`) + user SQLite
      sidecar; IPC TagAdd/TagRemove/TagsList/SuggestTags.
- [x] **Incremental crawl** — walk roots + `notify`/inotify; `.nomedia` /
      hidden / excludes; size caps; batched commits; size+mtime skip so login
      does not re-extract unchanged files; two-phase metadata then content with
      `index_effort` workers/delay; Settings pie chart + capped root pills.
- [x] **Content extractors (pluggable)** — plain/text/code; HTML strip; PDF via
      optional `pdftotext` (soft-fail); Settings toggles + `ReloadConfig`.
- [x] **Query IPC** — Query + Status/ReloadConfig/Pause/Resume/Reindex; soft-fail if down.
- [x] **Settings + docs** — Settings → File search; `search.json`; USER_GUIDE /
      CHANGELOG / ADR.

### B. Edge-bar Files search UI

- [x] **Bar widget** — `BarWidgetId::FilesSearch` near Tasks (migrate once).
- [x] **Overlay UX** — layer-shell overlay with entry, category chips, open /
      reveal / preview tag edit; `tag:` query tokens; **Super+S** toggle.
- [x] **Theming** — shared bar/dropdown token classes.
- [x] **i18n** — `metis_i18n::tr` for chrome + empty / error states.

### C. Taskbar live peeks

- [x] **Hover peek** — popover with window card(s) for the app group.
- [x] **Thumb refresh** — `CaptureWindowThumbs` ~6–7 Hz while mapped; stop on leave.
- [x] **Interaction** — click focuses; leave dismisses.

### E. Close-out (2026-11-15)

- [x] **HTML + PDF extractors** — real HTML strip; `pdftotext` with timeout;
      rebuild extractors on `reload_config` / `ReloadConfig`.
- [x] **Settings extractors + tags** — plain/HTML/PDF toggles; light tag browser
      (SuggestTags → files → TagRemove).
- [x] **Preview tag edit** — always show tags; add/remove user tags async; click
      to filter.
- [x] **Packaging** — Deb `Recommends: poppler-utils`; Arch optdepends `poppler`;
      Nix wrap `metis-indexd` PATH with `poppler_utils`.

### D. Explicitly out of Phase 26 / on hold

- **Metis file manager** — on hold (keep using the configured third-party FM
  for open/reveal). Revisit as its own phase later.
- Cloud / network FS as first-class roots; full OCR pipeline as default
- Shipping an Elasticsearch/OpenSearch cluster or remote index service
- Replacing Task View / Super+Tab (peeks complement, do not replace)
- Phase 24/25 Remote validation (still human); colour M2 (upstream)

### F. Search follow-ups (not a new phase unless demanded)

Do **not** promote these to a phase by default — only pull in when a real
need shows up:

- **Tantivy schema / reindex-on-upgrade** — implementation chore when we add
  fields; not user-facing. No phase until a schema break is required.
- **OCR / extra extractors** — keep under “on hold” with cloud FS; optional
  later if users ask for scanned-PDF / image text. Plain/HTML/PDF is enough
  for v1.
- **Settings chrome rewrite** — never; File search page only needs targeted
  fixes (pie / effort / live pause already landed).
- **Force rebuild** — covered by **Reindex now** (bypasses size+mtime skip so
  extractor changes refresh bodies). Login crawl stays incremental. No
  separate “Rebuild index” button unless Reindex UX proves confusing.
- [x] **Live-session RAM under edit/compile churn** (2026-11-21) — smaller
      writer heap, capped/deduped content queue, adaptive watch debounce,
      object-file skips, extra toolchain excludes; NVIDIA `__GL_4718a5=0`
      fence workaround in session/compositor (see PERF_AUDIT).

**Phase 26 closed 2026-11-15** (extractors + tag polish).

**Dependencies:** shell bar widgets + layer-shell popovers; compositor
`window_thumb` / Task View thumb IPC; default file manager resolution; session
spawn pattern from Phase 23 hosts.

---

## Phase 27 — Metis Greeter + enterprise sign-in

Opened **2026-12-23**. Full design: ADR
[`docs/decisions/enterprise-login.md`](../docs/decisions/enterprise-login.md).

**Product bar**
- Metis-branded login screen on **greetd** (unmodified): fast local login,
  light/dark theme, i18n, accessibility, org branding + legal banner.
- Method picker at login: **Local · YubiKey · Okta · Entra** (only enabled ones).
- IdP sign-in: pick the linked local account → panel **slides out** with the
  IdP's own page (authorization-code + PKCE, `login_hint` from the link) →
  Okta MFA (password only if the Okta policy asks) → login completes.
  **Use another device** falls back to the device-flow QR code.
- Same methods at the lock screen and for Metis Remote; keyring unlocks at login.
- `pam_metis` = **Rust port of [`ncsa/pam_oidc_device`](https://github.com/ncsa/pam_oidc_device)**
  (MIT; keep their notice) with Metis additions.

### G0. Spikes (decide before building)

- [ ] **greetd + `cage` + throwaway greeter** in the Arch VM; confirm
      `[general] service` + `pam.get_user()` remap end to end.
- [ ] **WebKitGTK 6 spike** — `webkit6` crate on the floor distros; ephemeral
      session, host allow-list in `decide-policy`, pop-up/download denial,
      bubblewrap sandbox on; measure cold-start cost; check WebAuthn/passkeys.
      _Done on Ubuntu 26.04 (WebKitGTK 2.52): `webkit6` 0.6 builds with gtk4
      `v4_22`, the hardened view renders a real Okta activation page and works
      without a session bus. Still to do: Arch check, cold-start numbers,
      WebAuthn._
- [ ] **Port read-through** of `pam_oidc_device` src + `docs/{threat-model,
      access-control,jwt-validation,testing}.md`; list behaviours/tests to port.
- [ ] **Okta dev tenant** — Native app with Device Authorization grant + PKCE;
      capture real responses (pending / slow_down / denied / expired) as fixtures.
      _Tenant configured and device flow verified end to end with MFA
      (`amr` includes `mfa`); setup written up in `docs/OKTA_SETUP.md`.
      `metis-oidc-probe` verified discovery against the tenant; Okta rejects a
      PKCE verifier on the device grant and burns the code, so `auto` omits PKCE.
      Approved / pending / expired / PKCE-rejection fixtures saved in
      `metis-oidc/tests/fixtures/okta/`; Okta has no deny response (refusal
      surfaces as expiry). Remaining: `slow_down`._
- [ ] **Entra test tenant** — device flow allowed vs blocked by Conditional
      Access; Himmelblau install on Ubuntu 26.04 / Arch / NixOS.

### G1. `metis-auth` conversation engine

- [x] **New crate `metis-auth`** — interactive PAM conversation (`AuthUi`
      callbacks, typed `Prompt`/`Answer`), `METIS-AUTH/1` JSON schema with 8 KiB
      cap, sanitised display strings, fuzz target.
      _Schema in `metis-protocol::auth_prompt`; libpam FFI only in
      `metis-auth::ffi` (panic-safe callback, no fake success, wiped answers,
      `PAM_USER` returned); fuzz target `auth_prompt`; end-to-end test against
      real libpam via `pam_wrapper` (`--ignored`, see `docs/UBUNTU_DEV.md`)._
- [x] **Replace `pam_check` copies** — `metis-rudp-host/src/pam_auth.rs`,
      `metis-secretsd/src/pam_auth.rs`, compositor lock (`lock.rs`) move to
      `metis-auth`; password-only behaviour unchanged; tests.
      _Both copies deleted. Interactive OTP / key / `METIS-AUTH/1` prompts on the
      lock screen and in Metis Remote are still to do (G4 / G6)._

### G2. `metis-greeter` (local login)

- [ ] **greetd IPC** in `metis-protocol::greetd` (own MIT implementation;
      not the GPL `greetd_ipc` crate) + unit tests with a fake greetd socket.
      _Skeleton landed (frames, requests/responses, blocking client, fake-greetd
      test); tick after the Arch VM login test._
- [ ] **Crate `metis-greeter`** — user tiles + Other user, password, session
      start (`metis-session`), power menu (logind), keyboard layout, locale,
      reduced motion, screen reader, theme tokens (light/dark), dark ink on
      bright accent fills.
      _Skeleton landed: wallpaper + clock, user dropdown + Other user with
      the account picture, password
      + multi-prompt PAM conversation, power buttons, theme tokens, i18n,
      `--demo` (no greetd), `/etc/metis/greeter.json`. Sign-in buttons use dark
      labels on cyan, and a successful sign-in fades the greeter to black.
      Settings → Background → Login screen sets the greeter picture, colour,
      or gradient via `metis-authctl greeter-background`. Picture copies live
      in `/var/lib/metis/greeter`; `/var/lib/metis` is traversable (`0755`) so
      the greeter user can open them, while `auth/` stays `0700`.
      `login-screen setup` copies the system keyboard layout into cage's
      `XKB_DEFAULT_*` environment. Packages ship a polkit rule so Suspend /
      Restart / Power off work for the greetd user.
      cage leaves libinput tap-to-click off; greetd loads
      `libmetis-greeter-input.so` so laptop taps click on the login screen.
      `/etc/profile.d/metis-greeter-input.sh` loads that helper on the next
      login screen even when greetd is still running the command it read at
      startup.
      A **Session** list starts another installed desktop (Wayland or Xorg)
      when more than one session is present, and remembers the last choice.
      Organisation sign-in stays on the Metis session; other desktops use
      the local password.
      Still to do: a layout picker on the login screen, locale picker,
      reduced motion, screen reader pass._
- [ ] **Greeter host** — `cage` behind a flag first; then
      `metis-compositor --greeter` (wallpaper, one surface, no bar/IPC/RUDP).
      _`cage` config example: `assets/greetd/config.toml.example`; VM steps in
      `docs/ARCH.md` § Greeter (preview)._
- [ ] **Network UI** — Wi-Fi picker + Offline state.
      _Landed: login-screen Network menu (`nmcli`) for Wi-Fi and Ethernet,
      with the connected SSID labeled, Bluetooth menu with restart /
      reconnect, and polkit rule `49-metis-greeter.rules`. Still to do:
      hide IdP methods when offline with no cached login._
- [x] **Packaging** — `metis-greeter` ships in `metis-desktop` (deb/Arch/Nix):
      `/usr/bin/metis-greeter`, WebKitGTK 6, `/usr/share/metis/greetd/config.toml.example`,
      `/etc/pam.d/metis-greeter` (`stage-fhs.sh` `PAM_FLAVOR`);
      never auto-disable GDM/SDDM; `check-arch-pkgbuilds.sh`.
      _Landed 2026-12-26: packages build and install the greeter. Ubuntu
      Recommends `greetd`/`cage`; Arch lists them as optdepends. Settings still
      installs those hosts when missing. `/etc/pam.d/metis-greeter` (local
      passwords, rendered by `metis-authctl render-stack` for debian / arch, a
      conffile / `backup=`), NixOS `security.pam.services.metis-greeter` from
      `programs.metis.greeter.signIn.{mode,idp}`. greetd's own package provides
      the `_greetd` / `greeter` account. `49-metis-greeter.rules` allows
      Suspend / Restart / Power off for that local user.
      Package postinst / Arch `.install` / `--install-session` run
      `metis-authctl upgrade` so an existing Metis login screen picks up the
      current greetd command and managed PAM stack without a manual Set up
      or sign-in re-apply._

### G3. `pam_metis` core (Rust port)

- [x] **Crate `metis-oidc`** — shared blocking OIDC core (discovery with
      issuer/host checks, RFC 8628 device flow (PKCE only with `always`),
      `slow_down`/expiry/cancel, JWKS ID-token verification with alg allowlist,
      `azp`, `auth_time` freshness, `require_mfa`; link-first identity mapping;
      `auth.json` `idps` subset; fixture redaction) + `metis-oidc-probe` CLI.
      Network-free tests with a scripted transport and per-run RSA keys.
- [x] **Crate `pam-metis`** (`cdylib` + `rlib` → `pam_metis.so`): `unsafe`
      confined to `ffi`, `catch_unwind` on every export, no async runtime,
      blocking `ureq` + rustls (aws-lc-rs), `zeroize` for secrets,
      `-z nodelete`. _First slice (core Okta sign-in) landed: args
      `ui=metis config= links= idp= debug`; root-owned, non-symlink, not
      group/other-writable config and `users.json`; `stage-fhs.sh` installs
      `pam_metis.so`; example stack `usr/share/metis/pam.d/metis-okta`
      (not enabled by default)._
- [x] **Device flow** — RFC 8628 request/poll (`authorization_pending`,
      `slow_down`, `expired_token`, `access_denied`), monotonic backoff,
      `max_poll_seconds`, PKCE S256 opt-in (`always`; `auto` omits it).
- [x] **Validation** — local JWKS signature check (`iss`/`aud`/`azp`/time
      claims), `auth_time` freshness, `amr` MFA policy (`policy.require_mfa`),
      `allowed_groups` / `groups_claim`, pre-flight access control (name and
      `allowed_domains` before any network call), fail-closed on every path.
      _Not done: UserInfo cross-check (the JWKS check already binds the token)._
- [x] **Claim mapping** — `claim_field` / `claim_regex` / links;
      `pam_set_item(PAM_USER)` remap; a typed e-mail must match the signed-in
      account; claim-rule mapping never reaches UIDs below 1000 (links can).
- [x] **Terminal fallback** — plain text URL, code and terminal QR for
      `sshd`/`login`.
- [x] **Audit** — `pam_syslog` (`authpriv`) events with usernames and reason
      codes only. _`debug` adds IdP error detail; a separate `verbose` level
      is not planned._
- [ ] **Tests** — flow tests with a scripted IdP and conversation
      (`pam-metis/src/flow/tests.rs`), `pam_wrapper` ABI tests, config fuzz
      target `pam_metis_config`. _Still to do: `pamtester` PAM-stack tests in
      the Ubuntu 26.04 + Arch CI containers, a mock IdP over TLS, and the
      upstream test matrix once G0's read-through is done._
- [ ] **Attribution** — `pam-metis/THIRD_PARTY_NOTICES.md` with the NCSA MIT
      notice (landed); installing it to the package licence dir is still to do.
- [x] **Method picker / `PAM_IGNORE` fallthrough** — when `methods` lists
      both `local` and the IdP, `pam_metis` asks `select_method` (text prompt
      without `ui=metis`); local returns `PAM_IGNORE` for the
      `[success=done ignore=ignore authinfo_unavail=ignore default=die]` stack.
- [x] **Metis keyring after Okta** — `session pam_metis` writes a login
      ticket; `metis-secretsd` unlocks with a machine-wrapped DEK. GNOME
      login-keyring items are imported. No extra password prompt.
      `Item.GetSecret` returns one Secret Service struct so GitHub CLI can
      read a stored token.
- [ ] **Not in this slice** — provisioning, offline PIN, rate limiter.
      `acct_mgmt` and `close_session` still return `PAM_IGNORE`.

### G4. IdP sign-in UX

- [ ] **`/etc/metis/auth.json`** — `metis-config::auth` schema (methods,
      policy, branding, idps, provisioning, offline), converging migrations,
      atomic writes, discovery cache under `/var/cache/metis/auth/`.
      _Landed: `metis-config::auth` (`AuthMode` local / local+IdP / IdP,
      `methods`, `default_method`, `managed`, `policy`, `idps`; unknown keys
      preserved; legacy files without `methods` = IdP only). Atomic, backed-up
      writes live in `metis-authctl`. Still to do: branding, provisioning,
      offline, discovery cache._
- [x] **Admin setup (`metis-authctl` + Settings → Sign-in & Identity)** —
      three modes, per-flavour managed PAM stack, transactional apply with
      backups / rollback / undo, lockout guard for IdP only, greetd `service`
      opt-in, NixOS snippet, polkit action per verb, Test sign-in, account
      links, CLI for SSH. ADR § Sign-in modes.
      _Landed: **Metis login screen** card + `metis-authctl login-screen`
      (detect greetd / cage / metis-greeter, install via apt / pacman, set up
      `/etc/greetd/config.toml` through the transactional apply, switch the
      `display-manager.service` alias on / off remembering the previous DM in
      `/var/lib/metis/login-screen.json`, polkit `org.metis.auth.login-screen`).
      First real-hardware boot crash-looped: cage 0.2.1 aborted because the
      greeter requested fullscreen before map. Fixed by fullscreening on map.
      greetd login also hid saved Chrome items; Metis now imports the GNOME
      login keyring into `metis-secretsd` and unlocks that vault at sign-in.
      The greeter also draws a 24 px
      Adwaita cursor (GTK 4.22's builtin fallback was oversized on cage 0.2.1,
      which lacks cursor-shape), keeps circular power-button hover, and sends
      cage logs to the
      journal. The user dropdown and password box use the Metis raised-surface
      colours instead of GTK's default dark gray. After sign-in the greeter fades to black and `metis-session`
      paints the console black so compositor logs stay off the VT. The card
      shows the selected user’s Metis/GDM picture as a small circle above
      the hostname, and the 24 px pointer stays sized while the user list
      is open and over the Okta page (the page cursor is hidden so only the
      24 px pointer is drawn). Still to
      do: a second greetd boot on this machine and in the
      VMs._
- [ ] **Method picker + username** — enabled methods only, `allowed_domains`
      check before any network call, last-used per user.
      _Landed: icon buttons (key / IdP `icon`) on the login card when the mode is
      local + IdP, preselecting `default_method`; the choice answers
      `select_method` directly. Those organisation options are shown for a
      Metis session; another desktop uses the local password. Still to do:
      last-used per user (the greeter cannot write `/etc`), `allowed_domains`
      hint on the username._
- [ ] **Slide-out IdP panel** — `Revealer` + web view at
      `verification_uri_complete`, QR, user code, countdown, cancel, errors
      (denied / expired / wrong account / offline) + **Use local sign-in**.
      Okta never sends `access_denied` (refusal looks like expiry), so the
      expired message must also suggest checking app access.
      _Landed without the web view: slide-out panel with QR, URL, code + copy,
      countdown resynced from `waiting`, Cancel and **Use password instead**;
      `pam_metis` error text shown on failure; `--demo` scripts an Okta
      approval. Web view landed: WebKitGTK 6 page at the approval URL (factor
      picker / Okta Verify push in the panel), **Use another device** for the
      QR page, `idp_web_view` / `METIS_GREETER_NO_WEBVIEW` to turn it off,
      `webview` cargo feature. Greeter path is now authorization-code + PKCE
      with `login_hint`; the web view intercepts `com.metis.greeter:/callback`
      and **Use another device** starts the device flow. When the identifier
      field is showing, the greeter fills it from the linked email and
      continues if it already matches. Still to do:
      per-error copy, Escape while the page has focus, test under real
      greetd + cage (register the redirect URI on the Okta app first)._
- [ ] **Okta + generic OIDC end to end** on the Arch VM and Ubuntu 26.04.
- [ ] **YubiKey** — `pam_u2f` path, "Touch your security key" + PIN states;
      enrolment in Settings → Users.
- [ ] **Banner** — org logo + legal banner with required acknowledgement.

### G5. Accounts, offline, keyring

- [ ] **Provisioning** — create user on first IdP login (locked password,
      skel home, default groups), `admin_groups` → `sudo`/`wheel` (and removal),
      `/var/lib/metis/auth/users.json` with `sub` binding.
- [x] **Self-link** — Settings → Users "Link work or school account": device
      flow as the logged-in user; polkit helper (`org.metis.auth.link-self`,
      `auth_self`) re-verifies the ID token with `metis-oidc` and writes the
      `sub` binding to `users.json`; Unlink; `allow_self_link` policy. Never a
      typed email (ADR § Self-link).
- [ ] **Offline PIN** — Argon2id verifier, `offline.max_days`, lockout/backoff.
- [x] **Keyring auto-unlock** — `pam_metis` session phase runs
      `metis-secrets-login`, which writes a one-shot ticket;
      `metis-secretsd` unlocks with a machine-wrapped DEK. Password and Okta
      logins need no extra password prompt. See
      `docs/decisions/secret-service-provider.md`.
- [ ] **Settings → Work or school account** — add/remove IdP, Test sign-in,
      methods, branding, offline policy, IdP user list; read-only when
      `managed: true`. _Landed as Settings → Sign-in & Identity (IdP form,
      Test sign-in, modes, links, read-only when managed) writing through
      `pkexec metis-authctl` instead of `metis-remote`. Still to do:
      branding, offline policy, IdP user list._

### G6. Parity + Entra

- [ ] **Lock screen** — same prompts in `lock.rs`; IdP panel in an
      out-of-process helper (WebKit never loads in the compositor).
- [ ] **Metis Remote** — auth-challenge control messages carrying
      `METIS-AUTH/1` prompts; update `docs/RUDP_CLIENT.md` + CHANGELOG
      (client-contract change); Viewer renders prompts.
- [ ] **Entra** — `mode: device_flow` via `pam_metis`; `mode: himmelblau`
      packaging/config + prompt rendering; document Conditional Access.

### G7. Hardening + release

- [ ] Fuzzing (JSON prompts, config, claims), `cargo deny`, SBOM entry.
- [ ] **External security review** of `pam_metis` + PAM stacks (release gate
      for IdP login).
- [ ] Break-glass + recovery docs; admin rollout guide; USER_GUIDE, PACKAGING,
      ARCH, README, `.cursorrules` (crates + `/etc/metis/auth.json`).

### Out of Phase 27

- Writing/forking a display manager or greetd; forking ReGreet (GPL).
- ROPC / password-grant flows (never).
- NSS module for IdP users, TPM2-sealed vault, Intune/MDM beyond Himmelblau,
  LDAP/AD join (SSSD) — revisit after G7.

**Dependencies:** greetd (distro), WebKitGTK 6 (`webkit6`), `pam_u2f`,
optional Himmelblau; `metis-secretsd` vault (Phase 22); RUDP auth guard
(Phase 23); Okta/Entra test tenants (human-provided).

---

## Config

Config lives under `~/.config/metis/`. Written on first run: `bar.json`,
`clock.json`, `calendars.json`, `themes/dark.json`, `themes/light.json`. Created
on demand: `config.json` (on preference change), `menu.json` (launcher defaults /
pins), `wallpaper.json` (background pick), `weather.json` (weather setup),
`dismissed.json`, `desk.json` (compositor app-grid), `briefing.json` (optional,
user-created), `desktop-widgets.json` *(Phase 14)*, `viewer.json` (Metis Viewer
recent hosts; no passwords).

| File | Purpose |
|------|---------|
| `bar.json` | Edge bar layout, widgets, workspaces, borders, default layout |
| `clock.json` | World clocks and alarms |
| `calendars.json` | Calendar accounts |
| `config.json` | Active theme, onboarding state (`onboarding_complete` + `onboarding_step`), briefing-on-login |
| `menu.json` | App launcher: layout style + feature toggles, terminal + file-manager defaults, pinned apps |
| `datetime.json` | Auto-timezone preference + first day of week |
| `wallpaper.json` | Wallpaper picture / colour / gradient (+ per-output overrides) |
| `desk.json` | Compositor window-grid layout (app tiles; not desktop widgets) |
| `desktop-widgets.json` | *(Phase 14)* Wallpaper widgets: enable, edit mode, chrome, instances (Folders / Apps / Clock / System / Weather / Equalizer) |
| `themes/dark.json`, `themes/light.json` | Design tokens (accent + secondary accent, semantic colors, `text_on_accent`, shadows/glows); live-reloaded |
| `briefing.json` | Weather coordinates + RSS feed URL |
| `weather.json` | Bar weather: unit, auto-detect, IP-geolocation, saved locations |
| `dashboard.json` | *(Phase 10)* Control Center: widget order, height, refresh, confirm-before-kill, process monitor |
| `keybinds.json` | Desktop shortcuts (chord → action); Mod key for defaults; live `ReloadKeybinds` |
| `locale.json` | *(Phase 8)* Session language override + formats-follow-language |
| `gaming.json` | *(Phase 11/19)* Graphics mode, auto performance/GameMode, Flatpak GPU env, library paths, Metis launch tweaks |
| `gaming-flatpak.json` | *(Phase 11)* Record of applied Flatpak gaming overrides |
| `game-rules.json` | Float / fullscreen rules for Steam/Proton games (built-in defaults if absent) |
| `screenshot.json` | *(Phase 12)* Native screenshot defaults: mode, pointer, delay, after-capture, save dir |
| `scratchpad.json` | *(Phase 20 §B)* Scratchpad `prefer_app_ids` (auto-stash on map); not `desk.json` |
| `output-profiles.json` | *(Phase 20 §C)* Named EDID topology profiles; auto-apply on hotplug |
| `icons.json` | Freedesktop icon theme, cursor theme/size, brand PNGs, per-app icon overrides |
| `input.json` | Mouse, touchpad, keyboard, scroll-strip kinetic (`scroll_strip`) (live-reload) |
| `power.json` | Power profile, idle blank/suspend timeouts, lid-close action |
| `outputs.json` | Per-output scale, enabled, layout, saved video mode, night-light prefs (live connector-keyed map; profiles live in `output-profiles.json`) |
| `rudp.json` | Metis Remote: enable, port, LAN/firewall, allowlist, unlock-on-auth, encoder/codec/bitrate; **Phase 24:** `stream_quality`; **Phase 25:** `allow_mic_uplink` (default false) |
| `search.json` | Desktop search: index roots, excludes, pause, extractor prefs (Tantivy under `$XDG_CACHE_HOME/metis/index/v1/`; user tags in `$XDG_DATA_HOME/metis/search-tags.sqlite`) |

### `bar.json` (defaults)

```json
{
  "position": "top",
  "height": 36,
  "width": 48,
  "margin_top": 8,
  "margin_h": 10,
  "full_width": true,
  "opacity": 0.92,
  "menu_opacity": 0.92,
  "titlebar_opacity": 1.0,
  "titlebar_pill_border": {
    "mode": "accent",
    "color": "#00F2FE",
    "gradient": ["#00F2FE", "#4FACFE", "#A24BFF"],
    "width_px": 1.0
  },
  "window_border": {
    "mode": "accent",
    "color": "#00F2FE",
    "gradient": ["#00F2FE", "#4FACFE", "#A24BFF"],
    "width_px": 1.0
  },
  "bar_border": {
    "mode": "accent",
    "color": "#00F2FE",
    "gradient": ["#00F2FE", "#4FACFE", "#A24BFF"],
    "width_px": 1.0
  },
  "blur": true,
  "blur_radius": 18.0,
  "widgets": [
    "workspaces",
    "tasks",
    "spacer",
    "tray",
    "weather",
    "battery",
    "network",
    "bluetooth",
    "volume",
    "clipboard",
    "clock"
  ],
  "clock": {
    "time_format": "%I:%M %p",
    "date_format": "%a %b %d",
    "timezones": ["UTC"]
  },
  "workspace_count": 4,
  "workspace_mode": "separate",
  "default_layout": "grid",
  "taskbar_pinned": []
}
```

| Field | Meaning |
|-------|---------|
| `position` | `top`, `bottom`, `left`, or `right` edge (Settings → Appearance → Edge bar) |
| `height` | Bar thickness when `position: top`/`bottom` |
| `width` | Bar thickness when `position: left`/`right` |
| `margin_top` | Distance from the anchored screen edge (all positions) |
| `margin_h` | Margin along the bar's long axis |
| `full_width` | Span the entire edge vs. hug content |
| `opacity` | Pill background opacity (0–1); enables a see-through bar |
| `menu_opacity` | App launcher panel background opacity (0–1); text/icons stay opaque |
| `titlebar_opacity` | Server-side titlebar background opacity (0–1); title/buttons stay opaque |
| `titlebar_pill_border.mode` | Focused title-pill border: `accent` (theme accent gradient), `solid`, or `gradient` |
| `titlebar_pill_border.color` | Stroke color (`#rrggbb`) when `mode: solid` |
| `titlebar_pill_border.gradient` | Stops (`#rrggbb`), left→right, when `mode: gradient` |
| `titlebar_pill_border.width_px` | Stroke thickness in pixels (0–8) |
| `window_border.mode` | Focused window frame border: `accent`, `solid`, or `gradient` (independent of the pill) |
| `window_border.color` | Frame stroke color (`#rrggbb`) when `mode: solid` |
| `window_border.gradient` | Stops (`#rrggbb`), top→bottom, when `mode: gradient` |
| `window_border.width_px` | Frame thickness in pixels (0–16); also insets the client body |
| `bar_border.mode` | Edge-bar pill border: `accent` (theme accent gradient), `solid`, or `gradient` |
| `bar_border.color` | Stroke color (`#rrggbb`) when `mode: solid` |
| `bar_border.gradient` | Stops (`#rrggbb`), along the bar's long axis, when `mode: gradient` |
| `bar_border.width_px` | Stroke thickness in pixels (0 disables the border) |
| `blur` | Enable the compositor Gaussian backdrop blur behind the bar; *(Phase 21 §A)* stadium corner mask |
| `blur_radius` | Blur strength in pixels (1–64) when `blur` is on |
| `ambient_tint` | Wallpaper-derived lift on CC/NC frost; Settings → Edge bar; *(Phase 21 §D)* |
| `widgets` | Ordered list; `spacer` pushes following widgets apart. Includes `tasks` (the running-apps dock) |
| `clock.time_format` / `date_format` | `chrono` format strings |
| `clock.timezones` | Extra zones listed in the calendar popover |
| `workspace_count` | Number of workspace indicator dots (1–12) |
| `workspace_mode` | Multi-monitor workspace behavior: `separate` (each output independent) or `linked` (all outputs switch together). Settings → Appearance → Edge bar → Workspaces |
| `default_layout` | Layout mode: `grid` (tiling) or `scroll` (niri-style strip). Changing it in Settings → Appearance → Edge bar → New workspace layout applies live to every workspace; `Super`+`\` toggles a single workspace |
| `taskbar_pinned` | App ids pinned to the `tasks` dock, in order (independent of `menu.json` launcher pins) |

Edit `bar.json` while the shell runs — changes apply within ~1s. Cosmetic fields
(opacity, tray mode, margins, blur, borders, taskbar pins) update in place without
closing popovers; structural changes (widgets, position, displays, clock format,
workspace count) trigger a full widget rebuild. The compositor also re-reads
`blur`/`blur_radius` live. Legacy layouts are migrated to the current defaults
automatically. Editing `themes/dark.json` / `themes/light.json` re-applies the
active theme live as well.

---

## Run

```bash
cd metis-os-workspace/metis-shell
./run-metis.sh --build --session
```

| Flag | Effect |
|------|--------|
| `--session` | Start Metis compositor + shell (nested dev session) |
| `--import-env` | (With `--session`) route D-Bus/systemd-activated apps into the nested session, restored on exit |
| `--build` | Force a rebuild before running |
| `--release` | Use optimized binaries |
| `--foreground` | Run in the foreground instead of backgrounding the shell |
| `--stop` | Stop the background shell process |
| `--verify` | Check keybind / socket health while running |
| `--verify-grid` | Compare compositor vs shell grid layouts |
| `-- -c <app>` | Spawn a client app inside the session |

Session mode disables wallpaper and briefing by default (`METIS_NO_WALLPAPER=1`, `METIS_NO_BRIEFING=1`). Re-enable with:

```bash
METIS_NO_WALLPAPER= METIS_NO_BRIEFING= ./run-metis.sh --session
```

Send runtime commands to a running shell with `scripts/metis-cmd.sh {close-popovers|reload-bar}`.

---

## Widget map

| Widget | Source |
|--------|--------|
| Workspaces | Metis compositor — live virtual workspaces (single output) |
| Tasks | Running-apps dock — live compositor window state (`services/windows.rs`), per-app grouping, pin/minimize |
| Clock | Opens Notification Center (calendar, world clocks, stopwatch, timer, alarms) + unread badge |
| Battery | `/sys/class/power_supply/BAT*` |
| Bluetooth | BlueZ D-Bus (ObjectManager / Battery1) + UPower + optional Solaar (Logitech HID++); bar popover lists connected devices |
| Network | `nmcli` (Wi-Fi + Ethernet + airplane / radio all) |
| Accessibility | `accessibility.json` + Orca / Magnus / theme tokens / pactl mono |
| VPN | `nmcli` (OpenVPN / WireGuard connect/disconnect) |
| Volume | libpulse (scroll on widget to adjust; equalizer may one-shot `pactl` for monitor source) |
| Notifications | *(optional)* Same Notification Center as clock; freedesktop D-Bus → runtime store |
| Weather | Open-Meteo (keyless); IP-geolocation auto-detect (timezone fallback), override in Settings |

> Tip: set `METIS_DEMO_NOTIFICATIONS=1` before launching to seed demo notifications
> for testing the Notification Center list.
