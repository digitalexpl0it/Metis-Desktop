# Metis User Guide

Welcome to **Metis** — a Wayland desktop environment built on a custom Smithay
compositor with a GTK4 layer-shell edge bar. This guide covers everyday use:
launching a session, the edge bar, managing windows, workspaces, **Task View**,
the scrolling layout, keyboard shortcuts, and the Settings app.

For installation and build prerequisites, see [`UBUNTU_DEV.md`](UBUNTU_DEV.md).

---

## 1. Launching Metis

**Start nested — it will not replace your current desktop.** Metis can run inside
your existing Wayland session (GNOME, KDE, Sway, …) via the **winit** backend:
you get a Metis window; closing it or running `./run-metis.sh --stop` leaves the
host session untouched. That is the safest way to try the compositor, edge bar,
server-side decorations, and Control Center before committing to a greeter entry
or a standalone **DRM** session on its own TTY/GPU.

| Mode | Backend | When to use |
|------|---------|-------------|
| **Nested** | winit | First try / daily development — window inside your current DE |
| **Standalone** | DRM/KMS + libseat | Installed “Metis” session at the greeter, or `--session --drm` on a free VT |

See also [`UBUNTU_DEV.md`](UBUNTU_DEV.md) and `./run-metis.sh --install-session`.

### Nested (safe try / development)

```bash
cd metis-os-workspace/metis-shell

./run-metis.sh --session            # start the compositor + shell (winit window)
./run-metis.sh --build --session    # rebuild first, then start
./run-metis.sh --stop               # stop nested Metis; host desktop unchanged
```

The compositor opens a window that *is* your Metis desktop. The shell (edge bar)
is spawned automatically. Nothing about your login manager or default session is
modified until you explicitly install a session entry.

**Wallpaper & briefing.** A nested dev session turns the wallpaper and login
briefing off by default. Turn them on for the run:

```bash
METIS_NO_WALLPAPER= METIS_NO_BRIEFING= ./run-metis.sh --session
```

**Multiple monitors (simulated).** Split the session window into N side-by-side
virtual outputs to test multi-monitor behaviour:

```bash
METIS_VIRTUAL_OUTPUTS=2 ./run-metis.sh --session
```

Each virtual output gets its own edge bar, wallpaper, and workspaces (subject to
your settings).

**First-run setup.** On a fresh install (when `onboarding_complete` is false in
`config.json`), the shell shows an onboarding wizard after the startup splash:
theme, wallpaper, clock format, edge bar, **network** (Wi-Fi / wired), weather,
**desktop widgets**, gaming, **optional software** (Remote desktop, Flatpak,
GameMode, Bluetooth, printers, and keyring if missing), and a finish screen with
keybind tips. Already-installed optionals are greyed out; use toggles and
**Install selected** to install the rest in one `pkexec apt-get` pass (or skip
and install later). Progress is saved as `onboarding_step` so a session restart
mid-wizard resumes where you left off. Skip or Finish marks setup complete so it
does not appear again. Reopen it anytime from **Settings → Appearance → Run setup
again**, or with `metis-cmd.sh show-onboarding`. Disable for dev with
`METIS_NO_ONBOARDING=1`.

**Install Metis.** Metis supports Ubuntu 26.04+, Arch Linux and NixOS
([`docs/PACKAGING.md`](PACKAGING.md)):

- **Ubuntu 26.04+:** `sudo apt install ./metis-desktop_*.ubuntu26.04.deb`
  (GitHub Releases).
- **Arch:** `sudo pacman -U ./metis-desktop-*-x86_64.pkg.tar.zst`
  (GitHub Releases), or `./install.sh --pkg` from a clone. If pacman asks
  for a provider, pick `tesseract-data-eng` (tessdata) and `pipewire-jack`
  (jack). Trying it in a VM first: [`ARCH.md`](ARCH.md).
- **NixOS:** import the flake's `nixosModules.default` and set
  `programs.metis.enable = true` ([`nix/README.md`](../nix/README.md)).

Developers can still use `./install.sh` (or `./run-metis.sh --install-session`)
for a `/usr/local` greeter entry.

---

## 2. The desktop at a glance

- **Edge bar** — a thin bar anchored to one screen edge (top by default). It
  holds the app launcher, a taskbar dock of running apps, workspace dots, and
  status widgets (weather, battery, Bluetooth, network, volume, clipboard, clock).
- **Desktop widgets** *(optional)* — free-floating panels over the wallpaper
  (Folders, Apps, Clock, System, Weather, Equalizer) in their own shell process.
  Off by default; first enable (onboarding or **Settings → Desktop widgets**)
  seeds a resolution-aware layout. Use **Edit mode** to fine-tune, **Add
  widget** for more (placed without overlap), or **Reset to default layout**.
- **Windows** — every app gets a compositor-drawn **titlebar** with close,
  minimize, and maximize buttons, plus a border. Windows tile into a grid by
  default — opening or closing an app re-splits the area below desk widgets among
  visible tiled windows. You can float, snap, maximize, or switch a workspace into a
  scrolling layout.
- **Popovers & panels** — clicking a bar widget opens an on-demand popover (Wi-Fi,
  volume, weather, app launcher). The **clock** opens the right-side **Notification
  Center** (notifications, calendar, world clocks, timer, alarms). Clicking
  elsewhere or pressing **Esc** dismisses it.
- **Task View** — `Super`+`Tab` opens a sticky overlay of current-workspace apps
  and desktop thumbnails (see §6). Click to focus, press-and-drag to another
  desktop, or Esc to dismiss.

---

## 3. The edge bar

Widgets appear in the order set by `bar.json#widgets`. The defaults:

| Widget | What it does |
|--------|--------------|
| **App launcher** | The brand icon at the start of the bar. Opens the launcher panel (see §4). |
| **Tasks (dock)** | Icons for running (and pinned) apps on this output's current workspace. Click to focus/minimize; right-click to pin/close. Hover a running app for a live window peek (thumbnail cards; click a card to focus). |
| **File search** | Magnifying-glass icon immediately after the workspace switcher (also **Super+S**). Opens a themed search panel that slides out from the edge bar: pill chips for Documents / Images / Video / Audio / Archives (source files count as Documents), results grouped by type with image/video thumbnails (type icons otherwise), and path / size / permissions under each name. Matching is prefix on names (so `idea` finds `idea_notes.txt`); content search kicks in from 3+ characters — not full fuzzy typo tolerance. Type `tag:work` (or click a tag chip in the preview) to filter by tags; auto-tags include `cat:…`, `dir:…`, and `year:YYYY`. Typing stays responsive (debounced background queries). **Open**, **Copy**, and **Open folder** act on a hit; click a row for a preview pane (live text when possible, PDF first-page image when `pdftoppm` is available, Office text Contents when LibreOffice is available, plus tag add/remove). Missing preview tools fall back to the type icon with no Contents. Esc closes preview first, then the overlay. Configure roots, Enable/Pause (apply immediately), **Index effort** (how hard content extraction works), content extractors (plain / HTML / PDF via `pdftotext`), and browse tags under Settings → System → File search (`search.json`). Login crawls only reindex files whose size or mtime changed; during the session an inotify watcher incrementally indexes creates/updates and removes deletes under your roots (build artifacts and toolchain caches are skipped; under heavy edit/compile churn content extract is capped so the indexer stays light). **Reindex now** forces a full refresh. Index status (under Indexing) shows totals plus a category pie with hover details. PDF index/preview needs poppler (`poppler-utils` / Arch `poppler`); Office text preview needs LibreOffice (`soffice`). |
| **Workspaces** | One dot per workspace; the active one is highlighted. Click a dot to switch (see §6). |
| **Weather** | Condition icon + temperature. Click for a forecast popover with hourly strip and saved locations. Open-Meteo is polled only while this status icon or a desktop Weather widget is enabled (no background fetches when both are off). |
| **Battery / Power** | Charge level when a battery is present (or a power icon when only brightness / power profiles apply). Click for **Power Saver / Balanced / High Performance**, a **brightness** slider when a backlight exists, and Power settings. |
| **Accessibility** | Quick toggles for screen reader, **2× magnifier zoom**, invert colors, and high contrast. Shake the pointer (when enabled in Settings) to enlarge it with a sonar pulse. Opens Accessibility settings for Vision / Hearing / Mobility. |
| **Bluetooth** | Shown when a Bluetooth adapter is present. Click for connected devices (with battery level and charging icon when reported), plus a shortcut to Bluetooth settings. |
| **Network** | Wired/Wi-Fi status (one icon). Shows a Wi-Fi signal when joined, or a wired glyph when ethernet is up; on Wi-Fi-less machines the popover hides the radio/scan UI and keeps Ethernet + Network Settings. Includes an **Airplane mode** switch (Wi-Fi + mobile broadband + Bluetooth). The signal icon stays stable during background rescans. |
| **VPN** | NetworkManager VPN / WireGuard. Click for connect/disconnect per profile (bar spinner while connecting; toast + notification on result). If a password is required, the popover (or Settings) prompts and can remember it on the profile. Tooltip shows active tunnel names. **VPN Settings…** opens Settings → Network → VPN. Profiles with **Auto-connect** are brought up after login once Wi‑Fi/Ethernet is ready (one profile at a time). |
| **Volume** | Current output volume. Click for a slider + mute. |
| **Updates** | *(ephemeral)* Appears when software updates are pending (PackageKit, Flatpak, and/or fwupd). Badge shows the count. Click opens the updater; right-click to snooze (1 hour / tonight / 1 day) or open the updater. Hidden while snoozed or when up to date. |
| **Notifications** | *(optional)* Legacy bell — opens the same Notification Center as the clock. Removed from the default bar layout in Phase 13. |
| **Clock** | Date/time with unread badge. Click opens the **Notification Center** (right panel): notifications, calendar events, and calendar/tools (world clocks, stopwatch, timer, alarms). **Esc** closes. |

**Software updates.** After you log in, the shell restores the last cached list
(if any), then runs a soft PackageKit/distro check about **90 seconds** later
(with a few follow-up retries if the package manager was still busy), then again
on the schedule under Settings → System → Updates (default **every 6 hours**).
Opening the updater also triggers a soft re-check (or a full check when the list
is empty) so you are not installing from a stale login cache. Soft checks are
unprivileged and time-bounded so a stuck `apt`/`pkcon` cannot block later
probes; they pause while **Update all** / per-item **Install** is running so they
cannot steal the package lock or reset the progress UI. **Settings → Check now**
runs a full check (PackageKit/distro + Flatpak + fwupd) and shares the result
with the edge-bar Updates icon and the updater window via
`~/.cache/metis/updates-snapshot.json`. When updates are found you get a
notification with **Install** / **Later**, and the Updates icon appears on the
edge bar (no repeat toast while the updater is already open). Authentication is
only required when you **Install**. The updater lists packages with select-all /
per-item **Install**, zebra rows, a count-based overall progress bar (and
current package name), per-row striped mini progress that becomes an
**Installed** pill when each package finishes (the list scrolls to follow the
active package), and a restart banner when `/var/run/reboot-required` (or
PackageKit) says so. Metis’s PolicyKit dialog slides down as a top-center
overlay above other windows. If a package hits a modified config file under
`/etc`, the updater asks **Keep my version** or **Use package version** instead
of failing silently. Flatpak and fwupd may still show their own prompts when
elevation is required.

**Per-output bars.** With multiple outputs you can show the bar on **all
displays** (each is independent and live) or **the primary display only** —
configured in Settings → Appearance → Edge bar → *Show bar on*.

**Live editing.** Edit `~/.config/metis/bar.json` while Metis runs; bar changes
apply within about a second. Theme edits (`themes/*.json`) re-apply live too.

### Notification Center

Click the **clock** to slide open a frosted panel from the right edge:

1. **Notifications** — solid header row (DND / Clear all); cards sit on the
   panel glass (border + shadow; kind colour on the icon only). Long title
   or body text is clamped; use **⋯** to expand and **✕** to dismiss one card.
   **Open** focuses a running window for that app when one exists; otherwise it
   launches the app.
2. **Events** — selected-day calendar events (card appears only when that day
   has events).
3. **Calendar / tools** — month grid (dots mark days with events) plus an icon
   rail for World clocks, Stopwatch, Timer, and Alarms. **Double-click** or
   **right-click** a day to add an event next to that cell.

Transient **toasts** appear top-right (same card style, with **⋯** expand and a
close button) and shift left while the panel is open. Press **Esc** or click the
clock again to dismiss.

---

## 4. Launching and managing apps

### App launcher

Click the brand icon (or the launcher widget) to open the launcher panel. It has:

- **Quick launchers + power actions** — a rail with your terminal, file manager,
  Settings, and power actions. The terminal and file manager are configurable in
  Settings → Metis Menu.
- **App list** — a Frequent/alphabetical list. Just start typing to search
  (no need to click the search box first).
- **Pinnable apps grid** — pin favourites for quick access.

Selecting an app launches it and dismisses the panel.

While an app is still starting (slow Electron/Flatpak cold starts), Metis
**suppresses duplicate launches** of the same desktop id so impatient clicks do
not open multiple windows. Pinned dock icons pulse while starting; after about a
second a short “Starting …” toast appears if the window has not mapped yet. Use
the dock’s **New window** action when you intentionally want another instance.
If the compositor cannot start the process at all (missing binary, bad
`.desktop` `Exec=`), a short error toast appears instead of failing silently.

**Browsers feeling slow on first open after login** is often the portal stack
warming up (file dialogs / settings), not Wi‑Fi — Metis pre-starts
`xdg-desktop-portal` in the background; later navigations are unrelated to the
shell network widget.

### Taskbar dock

The dock shows apps running on the **current output and workspace**, grouped by
app identity. A running window is matched to its launcher entry by desktop id,
`StartupWMClass`, Flatpak id, display name, and window title, so the dock uses
the same icon the Metis menu shows. Launchers that replace their first window
with a splash that reports no class keep the original identity, so the icon
stays and the app can still be pinned. A dot marks running apps; the focused
app is highlighted; minimized apps are dimmed. A pinned icon pulses while that
app’s launch is still pending.

- **Left-click** — focus the window (or minimize it if already focused). If an
  app has several windows, a picker popover appears. Pinned-but-not-running apps
  launch (duplicate clicks ignored until the first window appears).
- **Right-click** — pin/unpin the app, open **New window**, or close its window(s).
- The dock scrolls horizontally if it outgrows the bar.

### Screenshots

Metis ships a **native screenshot tool** (Phase 12) integrated into the shell.
Press **PrtSc** to open the interactive overlay (default **Selection** mode):

| Key | Action |
|-----|--------|
| **PrtSc** | Interactive overlay (Selection / Screen / Window) |
| **Shift+PrtSc** | Instant full-screen on the monitor under the pointer (no editor) |
| **Ctrl+PrtSc** | Interactive overlay starting in **Window** mode |
| **Esc** | Close the overlay without capturing (all modes) |

**PrtSc works over shell UI** — Metis Menu, Control Center, Notification Center,
and edge-bar widget popovers stay open when you open the picker (they are included
in the capture after the overlay hides). Screenshot shortcuts are not blocked by
those Exclusive keyboard layers.

**Multi-monitor** — picker and capture target the output under the pointer.
Toggle in Settings → Screenshot → *Capture monitor under pointer*.

**After capture** — interactive PrtSc defaults to **Edit**, opening
`metis-screenshot`. Shift+PrtSc never auto-opens the editor. Toolbar **Record**
starts a region recording as a player-compatible MP4 under `~/Videos/Metis`.
Metis uses H.264 when the installed FFmpeg supports it and falls back to MPEG-4.

### The screenshot editor

The editor's tool row holds **Pen**, **Highlighter**, **Arrow**, **Rectangle**,
**Ellipse**, and **Text**, then **Pixelate**, **Crop**, and **Extract text**
after the divider. Drag on the image to use the selected tool; the colour chip
beside the tools opens a palette and a stroke-size slider that both apply to the
next thing you draw. The image is scaled to fit the window and never upscaled,
so the pointer always lands on the pixel under it.

Pixelate and Crop rewrite the picture itself; every other tool stays an editable
overlay until you export. For text, drag out a dotted box and type directly on
the image. Drag the box to move it and drag its lower-right handle to resize it;
the text wraps live inside the new bounds. A blinking caret marks the current
typing position.

**Extract text** scans the full image immediately and opens a selectable results
view. Drag across any passage to highlight and copy it, use **Copy Selection**,
or choose **Copy All**. Official Metis packages and dependency installers include
Tesseract plus English language data automatically.

| Shortcut | Action |
| --- | --- |
| **Ctrl+Z** / **Ctrl+Shift+Z** | Undo / redo (covers crop and pixelate too) |
| **Ctrl+C** | Copy the annotated image to the clipboard |
| **Ctrl+S** | Overwrite the capture file |
| **Esc** | Close the editor |

**Copy**, **Save**, **Save As**, and **Pin** all export the same flattened image
the canvas shows.

The overlay uses your active Metis theme (dark/light/custom tokens): frosted
toolbar, accent **Capture** button, and dashed selection border all update live when
you change theme in Settings or edit `themes/*.json`.

**Modes** — **Selection**, **Full screen**, and **Window**. Press **Esc** at any
time to close without capturing.

**Options** (gear) and **Settings → System → Screenshot** share
`~/.config/metis/screenshot.json`. PNGs save under `~/Pictures/Metis` by default.

From a script: `metis-cmd screenshot` (same as PrtSc).

**Third-party apps** (Flameshot, browser pickers, OBS / Discord / browser
screen share, etc.) use the freedesktop portal stack through **`metis-portal`**:
**Screenshot** (`org.freedesktop.impl.portal.Screenshot`) and **ScreenCast**
(PipeWire, dmabuf when available):

- When an app (Zoom, a browser, OBS, Discord) can share a window, Metis opens
  **Choose what to share**. Pick a display under **Screens** or one window
  under **Applications**, then click **Share** (or double-click the item).
  **Esc** cancels. A shared window keeps streaming while it is on another
  workspace or minimized, follows resizes, and stops when the window closes.
- Apps that only share the whole screen, and portal screenshots, show a
  permission dialog the **first** time; grant it once and later requests
  proceed silently.
- Portal screenshots are saved as PNGs under `$XDG_RUNTIME_DIR/metis/metis-screenshot-*.png`
  (fails closed if `XDG_RUNTIME_DIR` is unset — no `/tmp` fallback)
  and returned to the requesting app as a `file://` URI.

If screenshots fail after an upgrade, log out and back into Metis so the updated
compositor and portal binaries are running (`./run-metis.sh --install-session`
installs both). To verify portal capture directly:

```bash
metis-portal --capture-test /tmp/test.png
ls -la /tmp/test.png
```

### Flatpak apps and games

Metis is built as a **daily-driver Wayland desktop**: Flatpak, Electron, and
browser apps use the same **xdg-desktop-portal** stack as on GNOME or KDE.
**`metis-portal`** is Metis’s first-party backend (Settings, Screenshot,
ScreenCast, Background, PowerProfileMonitor); file dialogs and notifications
prefer **`xdg-desktop-portal-gtk`**. Flatpak apps are ordinary Wayland clients —
Metis does not ship a separate Flatpak runner.

**Host prerequisites** (Ubuntu shown; on Arch: `sudo pacman -S flatpak
xdg-desktop-portal xdg-desktop-portal-gtk`; on NixOS: `services.flatpak.enable = true`):

```bash
# Flatpak + the portal stack Metis relies on for file dialogs, notifications,
# screenshots, and screencast (metis-portal ships with the Metis session).
sudo apt install flatpak xdg-desktop-portal xdg-desktop-portal-gtk
flatpak remote-add --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo

# DRM / evdev access for the standalone session and for games that read input
# devices directly. Log out and back in after changing groups.
sudo usermod -aG input,video,render "$USER"
```

**Apps appear in the launcher automatically.** Flatpak installs export their
`.desktop` entries and icons under `exports/share` trees
(`~/.local/share/flatpak/exports/share` for `--user` installs,
`/var/lib/flatpak/exports/share` for system installs) rather than the normal
applications dir. Metis adds both to `XDG_DATA_DIRS` at session start
(`metis-session`, and `run-metis.sh --session` for dev), so Flatpak apps show up
in the app launcher and running-apps dock — with their proper names and icons —
right alongside native apps, and new installs appear live without a restart.

> If you installed a Metis login session before 2026-07-03, re-run
> `./run-metis.sh --install-session` and log out/in so the updated
> `metis-session` (with the Flatpak export dirs) takes effect.

**Permissions** come from three places:

1. **Flatpak manifest / overrides** — e.g. `socket=wayland`, `device=dri`, and
   often `--device=all` for gamepads (`flatpak override --user --device=all …`).
2. **Portal prompts** — screenshot/screencast/file access; stored by system
   `xdg-permission-store` (the first-time Flameshot dialog).
3. **Metis portal backends (`metis-portal`)** — first-party
   `org.freedesktop.impl.portal.*` for **Settings**, **Screenshot**, **ScreenCast**,
   **Background**, and **PowerProfileMonitor** (registered in `metis.portal` /
   `metis-portals.conf`, started with the DRM session before `xdg-desktop-portal`).
   Idle-inhibit uses legacy ScreenSaver / PowerManagement D-Bus names; file
   dialogs and notifications use the GTK portal backend.

#### Portal permission management

First-time portal prompts (screenshot, screencast, etc.) are stored by the system
**permission store**, not by Metis:

```bash
# List persisted portal permissions for an app
flatpak permission-show com.example.App

# Reset all portal permissions for an app
flatpak permission-reset com.example.App

# Show Flatpak sandbox overrides (devices, filesystems, sockets)
flatpak override --show com.example.App
flatpak info --show-permissions com.example.App
```

On-disk state lives under `~/.local/share/xdg-desktop-portal/` (portal runtime
data) and the system `xdg-permission-store` service. If a sandboxed app keeps
failing capture or file access after you denied a prompt once, reset its
permissions and try again.

#### Flatpak override cookbook

| Goal | Command |
|------|---------|
| Gamepads / all input devices | `flatpak override --user --device=all com.example.Game` |
| GPU / render node | `flatpak override --user --device=dri com.example.Game` |
| Extra game library on another disk | `flatpak override --user --filesystem=/mnt/games com.example.Game` |
| Wayland socket (usually in manifest) | `flatpak override --user --socket=wayland com.example.Game` |
| Steam (Flatpak) — typical gaming setup | `flatpak override --user --device=all com.valvesoftware.Steam` |

**Controllers:** games read `/dev/input/event*` directly (SDL, Proton), not through
the compositor. Metis opens libinput devices in **shared** mode and does **not**
EVIOCGRAB gamepad nodes — native and Proton titles keep full evdev access while
Metis runs. Touchscreens are forwarded to Wayland clients via `wl_touch`. Check
*Settings → Gaming* for a live list of detected gamepads and touchscreens. If a
Flatpak game has no gamepad, try:

```bash
flatpak override --user --device=all com.example.Game
```

Your user should also be in the `input`, `video`, and `render` groups for DRM
and evdev access.

### Steam, Proton & SteamOS-class gaming

Metis is intended to work as a **gaming desktop** with the same stack SteamOS
Desktop Mode uses (Steam + Proton), without requiring KDE or GNOME.

**Install Steam (pick one):**

```bash
# Native .deb (Valve repo — Ubuntu/Debian)
sudo dpkg --add-architecture i386
sudo apt update
sudo apt install -y steam-installer mesa-vulkan-drivers mesa-vulkan-drivers:i386

# Or Flatpak
flatpak install flathub com.valvesoftware.Steam
```

For **native** Steam, also install the controller udev rules so gamepads and the
Steam Controller are accessible without root, and make sure a PipeWire/Pulse
sound server is running (Steam and most games expect one):

```bash
sudo apt install -y steam-devices        # /usr/lib/udev/rules.d for controllers
# PipeWire is standard on modern Ubuntu; Pulse works too. No compositor config needed.
```

For **Flatpak** Steam, the runtime is sandboxed (pressure-vessel). Games and the
Proton prefix live under `~/.var/app/com.valvesoftware.Steam/` (not `~/.steam`).
If controllers, extra drives, or specific devices are missing, widen its device
access and confirm portal permissions:

```bash
flatpak override --user --device=all com.valvesoftware.Steam
# Extra library on another disk:
flatpak override --user --filesystem=/mnt/games com.valvesoftware.Steam
```

**Launch:** open Steam from the app launcher or run `steam`. When Steam is
detected (native on `PATH` or the Flatpak package), Metis also shows a
controller-friendly **Big Picture** button in the app-menu rail, which runs
`steam -gamepadui` (or `flatpak run com.valvesoftware.Steam -gamepadui`). The
button is hidden entirely on machines without Steam.

**Proton** runs Windows games as child processes of Steam over Wayland/XWayland.
Enable it in *Steam → Settings → Compatibility → Run other titles with…* and pick
**Proton Experimental** or a **GE-Proton** build (install GE-Proton via
[ProtonUp-Qt](https://github.com/DavidoTek/ProtonUp-Qt) or by dropping it in
`compatibilitytools.d`). Common failure modes:

- **Black screen / no Vulkan** — missing 32-bit Vulkan. Install `i386` +
  `mesa-vulkan-drivers:i386` (native) or update the Flatpak runtime.
- **Wrong GPU picked** — see hybrid-GPU below.
- **Anti-cheat** — enable *Steam Play* for the title and check
  [ProtonDB](https://www.protondb.com) for per-game tweaks.

**Hybrid GPU (laptops).** When a monitor is driven by a different GPU than the
session’s primary render GPU, the compositor presents via Smithay
`MultiRenderer` (including blur and HDR). If that fails it falls back to a
full-frame primary→secondary transfer, then to the local GPU with blur off.
Dragging heavy windows across those monitors can briefly rebuild wallpaper /
decoration GL caches; that is expected. Client GPU routing (below) is separate
from this present path.

Metis exports the compositor's own render GPU to
every spawned client, so Steam, Proton, XWayland, and Vulkan apps default to the
**same** card the session renders on instead of silently picking the wrong one.
The card is chosen by the compositor (override with `METIS_DRM_DEVICE`, see dev
docs) and forwarded as `DRI_PRIME` (Mesa GL) and `MESA_VK_DEVICE_SELECT` (Mesa
Vulkan). On hybrid laptops where the panel is driven by the integrated GPU but a
discrete GPU is present, Metis also **auto-offloads game and Steam launches** onto
the dGPU (NVIDIA PRIME offload or Mesa `DRI_PRIME` for the dGPU render node).
**Chromium / Electron apps** (Chrome, GitHub Desktop, VS Code, Cursor, …) are
**not** steered with `DRI_PRIME` or NVIDIA offload — they pick the GPU from
Wayland dmabuf feedback so they share the compositor’s card (cross-GPU Ozone
launches crash the GPU process on hybrid Intel). Metis also passes
`--render-node-override` for the compositor render node. **GitHub Desktop**
(Electron 32) is started on XWayland — its native Wayland GPU path still
crash-loops under Metis; Cursor and other modern Electron apps stay on Wayland.
Other lightweight desktop apps stay on the power-efficient iGPU. Override
session-wide with `METIS_GAME_GPU=igpu|dgpu|off` (Ozone clients still ignore
dGPU steering).
To run a *specific* title on the discrete GPU
instead, set a per-game launch option in Steam (*Properties → Launch Options*) —
these still win because Metis only sets the vars when they are unset:

```text
DRI_PRIME=1 %command%
prime-run %command%
__NV_PRIME_RENDER_OFFLOAD=1 __GLX_VENDOR_LIBRARY_NAME=nvidia %command%   # NVIDIA
```

Set `METIS_NO_CLIENT_GPU=1` in the session environment to disable the automatic
forwarding entirely.

**Gaming setup (Settings → Gaming → Run gaming setup).** A live checklist
dashboard for Steam, Vulkan, controllers, GameMode, GPU mode, NVIDIA drivers
(when needed), and Flatpak overrides. Metis auto-detects on open and after each
Fix; cards show **Ready** or **Needs attention**. Fix individual items, change
GPU mode anytime, or use **Fix all**. Leave Steam Launch Options empty for GPU —
Metis session offload handles hybrid routing.

**Gaming Platform 2.0 (Settings → Gaming).** Metis productizes GPU routing and
Flatpak setup in `~/.config/metis/gaming.json` instead of env-var recipes:

- **Graphics mode** — `auto`, desktop iGPU / games dGPU, always dGPU/iGPU, or off.
- **On battery** — prefer iGPU unless you override per session.
- **Auto performance profile** — `metis-gamingd` switches to Performance while a
  game session is active and restores on exit.
- **Auto GameMode** — registers detected game PIDs with `gamemoded` when installed.
- **Flatpak GPU env** — applies NVIDIA/Mesa offload vars to Steam, Lutris, and Heroic
  via idempotent `flatpak override` (state in `gaming-flatpak.json`).
- **Extra Steam library mounts** — Settings → Gaming → **Steam library paths**
  (or `extra_steam_paths` in `gaming.json`). Each path must exist as a directory
  and resolve under `$HOME`, `/mnt`, `/media`, or `/run/media` (`~` expands via
  `$HOME` only). Invalid entries are dropped on load; survivors are passed to
  Flatpak Steam as `--filesystem`. After adding paths, run **Optimize Flatpak
  Steam** (or **Optimize now**).
- **MangoHud / Gamescope (Metis launches only)** — optional toggles in
  `gaming.json` / Settings → Gaming. When Metis starts Steam or Big Picture and
  the binary is on `PATH`, Metis sets `MANGOHUD=1` or prefixes `gamescope --`.
  **Per-app Gamescope profiles** (Settings → Gaming → Gamescope profiles, or
  `gamescope_profiles` in `gaming.json`) wrap Metis-spawned
  `steam -applaunch <id>` / `steam://rungameid/<id>` with `gamescope [flags] --`,
  and also apply to launches from Steam itself when the game uses the Metis
  launch option (see **Game fixes** below).
- **Game fixes** (Settings → Gaming → Game fixes, or `steam_launch_presets` in
  `gaming.json`) — packaged per-game fixes keyed by Steam app id. Each entry
  has an on/off switch and a fix preset:
  - **Cyberpunk 2077 / RED Engine** — dGPU offload on hybrid laptops,
    `PROTON_ENABLE_WAYLAND=1`,
    `VKD3D_DISABLE_EXTENSIONS=VK_KHR_opacity_micromap,VK_KHR_present_wait`, and
    `--launcher-skip`. Suggested automatically when Cyberpunk (1091500) is
    installed.
  - **Discrete GPU (PRIME)**, **Proton native Wayland**, and **MangoHud
    overlay**.

  Steam does not pass environment variables from Metis to games when Steam is
  already running, so fixes are delivered by a small wrapper,
  `metis-game-run`. Metis installs it in `~/.local/share/metis/steam/` (and in
  `~/.var/app/com.valvesoftware.Steam/data/metis/steam/` for Flatpak Steam),
  with one preset file per configured game. Add it to a game once:
  - **Copy** the launch option shown on the card (for example
    `"/home/you/.local/share/metis/steam/metis-game-run" %command%`) into Steam →
    game → Properties → Launch Options. Any options you already have stay; put
    the wrapper before `%command%`.
  - Or quit Steam and press **Apply to Steam**. Metis edits that game's Launch
    Options in every `localconfig.vdf` it finds, keeps your existing options,
    and saves a backup next to the file (`localconfig.vdf.metis-bak-<time>`,
    newest three kept). **Remove from Steam** takes the wrapper out again. Both
    buttons are disabled while Steam runs, because Steam rewrites the file on
    exit.

  The card shows **Launch option set** or **Launch option missing** for each
  game. Without the launch option, only games Metis starts itself
  (`steam -applaunch <id>`) get the extra arguments. Changing a fix or turning
  it off takes effect at the next launch, with no Steam edit needed. Set
  `METIS_GAME_RUN_DEBUG=1` in the launch options to log what the wrapper does.
- **Optimize for gaming** — Flatpak overrides + input-group Fix.
- **Run gaming setup** — live checklist dashboard (Steam, Vulkan, controllers,
  GameMode, GPU mode, NVIDIA when needed, Flatpak). Ready / Needs attention
  cards with Fix / Install / Recheck; GPU DropDown to reconfigure; Fix all / Done.
- **First-run wizard** — optional Gaming step in onboarding; same messaging;
  use Settings → Gaming Fix / setup for missing pieces (no silent driver install).

Flatpak Steam launches through `~/.local/share/metis/bin/launch-steam` when the
Flatpak is installed (Big Picture and menu entries use it automatically). Runtime
reload: `metis-cmd reload-gaming`; optimize: `metis-cmd optimize-gaming`.

**What Metis installs (with your consent):** allowlisted apt packages via health
**Fix** (Steam, Mesa Vulkan amd64/`i386`, `steam-devices`, GameMode, PipeWire,
input group) and an explicit NVIDIA path (`ubuntu-drivers install` after a
confirm dialog + admin password). A reboot banner appears until the NVIDIA
module loads. Drivers are never installed at session start.

**What Steam / Proton own:** game installs, Proton versions, Steam Input, and
per-title Launch Options. Leave GPU Launch Options empty on hybrid laptops —
Metis session offload already sets PRIME / `DRI_PRIME` when unset.

**Game windows (X11 / borderless).** Metis keeps Steam’s splash and main window
as ordinary floats (they animate size while loading). Proton / `steam_app_*`
titles and other large undecorated game windows are placed flush or promoted to
true fullscreen once their buffer is near-monitor sized (including when they map
that large immediately), so borderless-windowed clients are not inset under the
edge bar and clipped. If a game is already up and still shows the bar, press
**Super+F** to toggle fullscreen. Defaults live in
`~/.config/metis/game-rules.json` (built-in list if the file is absent); edit
that file to float-only or fullscreen per app id.

**Controllers & Steam Input.** Games read `/dev/input/event*` directly (SDL,
Proton, Steam Input) — Metis does **not** grab evdev devices, so gamepads,
the Steam Controller, DualSense, and Switch Pro controllers work as they do
under any desktop. Configure mappings in *Steam → Settings → Controller*; there
is no compositor-side gamepad driver. Flatpak Steam may still need
`--device=all` (above). Ensure your user is in the `input` group.

**Steam overlay (Shift+Tab).** Works on Metis: focus follows clicks (no
focus-follows-mouse), so the overlay keeps input while it is up. It is most
reliable on XWayland/Proton titles; some native-Wayland games render their own
overlay differently. If it seems unresponsive, click the game window first so it
holds focus.

**Remote Play / Steam Link.** In-home streaming captures the game via the
PipeWire **ScreenCast** portal that Metis ships (`metis-portal`), so host
streaming works without extra setup. Encoding performance is hardware-dependent.

**Power while gaming.** Steam and games hold an idle inhibitor through the
Wayland idle-inhibit protocol and the `org.freedesktop.ScreenSaver` /
`PowerManagement` D-Bus interfaces, both wired end-to-end in Metis, so the
screen will not blank and the machine will not auto-suspend mid-game. For
sustained performance, pick a performance profile in *Settings → Power*.

**Gaming polish (optional).** Prefer Metis Settings toggles for MangoHud /
Gamescope on Metis-launched Steam / Big Picture, and **Gamescope profiles** for
per-Steam-appid wraps when Metis spawns the launch. For titles Steam starts
itself (library Play button), you can still add Steam launch-option prefixes:

```text
gamemoderun %command%                         # sudo apt install gamemode
mangohud %command%                            # FPS/frametime overlay
MANGOHUD=1 %command%                           # Flatpak Steam
```

[GameMode](https://github.com/FeralInteractive/gamemode) is a standalone D-Bus
service (`com.feralinteractive.GameMode`); games talk to it directly via
`gamemoderun`, so nothing needs configuring in Metis beyond installing the
package. MangoHud/vkBasalt likewise attach per game.

**Mouse-look & in-game menus (pointer lock).** Metis implements the standard
Wayland pointer-constraints and relative-pointer protocols (same model as
Mutter/KWin). While locked, only relative motion is delivered and the system
cursor stays put; locked clicks are not remapped through
`set_cursor_position_hint` (Proton streams hints during mouse-look — remapping
them warps the camera). Hints are used only to restore the desktop cursor when
the lock ends. If a lock briefly drops, Metis re-arms it while the pointer
stays over the game surface. During pointer lock the compositor does not
repaint on mouse motion — only the game's commits drive frames. Fullscreen
games skip wallpaper, night light, and the compositor cursor so the display
path can promote the game buffer to direct scanout when formats match. Enable
**Adaptive sync** in Settings → Display for VRR on supported panels. Pause
menus typically destroy the lock so absolute clicks work; keyboard navigation
is always a fallback.

**Gamescope (optional):** SteamOS Gaming Mode uses [Gamescope](https://github.com/ValveSoftware/gamescope)
as its compositor. On Metis, Gamescope is optional. Prefer
**Settings → Gaming → Gamescope profiles** (Steam app id + flags such as
`-W 1920 -H 1080 -f`) for Metis-spawned launches, or add Steam launch options
when Steam starts the title itself:

```text
gamescope -W 1920 -H 1080 -f -- %command%
```

Metis stays the session compositor; Gamescope nests inside it for that game
(frame limit, scaling, FSR). Install it with `sudo apt install gamescope`
(Ubuntu 26.04) or `sudo pacman -S gamescope` (Arch).

**SteamOS / handheld (experimental).** Valve's SteamOS 3.x uses Gamescope for
handheld Gaming Mode and KDE for Desktop Mode. Running Metis *on* SteamOS
(replacing Desktop Mode) is experimental and unsupported: SteamOS mounts its
root filesystem read-only (use `steamos-readonly disable` at your own risk to
install packages), and Gamescope Gaming Mode and Metis are alternative session
compositors — you run one *or* the other, not as the outer session. The
supported target is **Steam + Proton working on a Metis session** on Ubuntu and
similar distros.

On Deck-class hardware running Metis on a normal distro, SD-card readers, volume
buttons, and gyro (where exposed as evdev) should pass through to Steam Input
like on any other desktop — this has **not** been verified on Metis hardware yet.
Use *Settings → Gaming* to confirm controllers and touchscreens are visible to the
session.

---

## 5. Window management

Metis draws **server-side decorations**, so every window (Wayland or XWayland)
gets a consistent titlebar and border that follow your theme. Electron/Chromium
apps (Cursor, Claude Desktop, …) are steered onto native Wayland when launched
from Metis, which is more stable than their default XWayland path and still gets
the Metis titlebar.

**X11 vs Wayland isolation.** Native Wayland clients cannot be keylogged or
surface-sniffed by X11/XWayland apps — rootless XWayland does not see Wayland
input or buffers. By default all X11 clients share **one** XWayland server
(`config.json` → `"xwayland_mode": "shared"`), so a malicious X11 app can still
attack other X11 apps (classic X11↔X11). Metis does **not** claim XSECURITY
sandboxes.

**Isolated X11 (soft bucketing).** Settings → Gaming → **Isolated X11 (gaming
bucket)** (or `"xwayland_mode": "isolated"`) steers Metis-spawned gaming-class
launches (Steam, Proton, Lutris, Heroic, Wine, Flatpak Steam ids, …) onto a
**second** XWayland `DISPLAY`. That server is **lazy-started** on the first such
launch (not at login). Gaming X11 class is independent of GPU/battery offload, so
Steam still gets the gaming bucket on battery. Optional
`config.json` → `xwayland_policy.extra_gaming_patterns` appends match substrings.
This only applies to compositor `Launch` / Metis-spawned clients; it is **not** a
sandbox — same-UID processes can open either X socket, and residual X11↔X11 risk
remains **inside** each bucket. Restart the Metis session after changing the
toggle. By default Metis also starts XWayland **without** the abstract Unix
socket (`"xwayland_abstract_socket": false`); set it to `true` if a legacy local
client needs `@/tmp/.X11-unix/...`.

- **Move** — drag the titlebar.
- **Close / minimize / maximize** — the three titlebar buttons (× / − / +).
  While the minimize genie animation runs, clicks pass through to windows below
  (the shrinking window no longer steals hits).
- **Resize** — drag a window border or corner; tiled windows float out of the
  grid when you resize them, and the new geometry is remembered.
- **Snap zones** — drag a window to a screen edge for a live translucent preview,
  then drop to snap into half / quarter / maximize regions. Snapping respects the
  bar, so the top zone clears it.
- **Maximize** — `Super`+`F` toggles maximize for the focused window (fills the
  area below the edge bar, same as the titlebar + button or top-edge snap);
  `Escape` exits maximize, fullscreen, or grid tile mode.
- **Close** — `Super`+`Q`.
- **Geometry memory** — on the default desktop layout, a window you've moved or
  resized reopens at the same position and size next time you launch it (saved per
  app in `~/.config/metis/windows.json`). Off-screen saved positions are pulled
  back on-screen; grid/scrolling workspaces tile instead.

**Auto-hiding titlebars.** Maximized and edge-snapped windows hide their titlebar
so the client fills the space; hover the top strip to reveal it as a translucent
overlay.

Titlebar translucency, the title "pill" border, and the window frame border are
all configurable in Settings → Appearance → Windows.

---

## 6. Workspaces

Each workspace is a separate set of app windows. Switch between them with the bar
dots or the keyboard. When window animations are enabled (default; Settings →
Appearance → Edge bar), the desktop **slides** horizontally in the direction of
the switch (wallpaper stays put). Outgoing windows do not steal clicks mid-slide.

- `Super`+`1` .. `Super`+`9` — switch to that workspace.
- `Super`+`Shift`+`1` .. `9` — move the focused window to that workspace.
- `Super`+`Alt`+`←` / `→` — cycle to the previous / next workspace (wraps at
  1..=count). Always uses **Super**+**Alt** — not remapped by `METIS_MOD` (see
  nested sessions below).
- Click a workspace dot in the bar to switch (same slide as the keybinds).
- `Super`+`Tab` — **Task View** (Windows-style sticky overlay) for the focused
  output: live thumbnails of apps on the current workspace, plus a bottom shelf
  of desktop mini-previews. Click an app card (or press Enter) to focus it and
  dismiss; press-and-drag a card onto a desktop tile to move it; click × on a
  card to close that window without leaving Task View; click a desktop tile to
  switch workspaces (same directional slide as the bar dots); Esc or empty
  backdrop dismisses. Further `Super`+`Tab`
  cycles apps; `Super`+`Shift`+`Tab` cycles backward. Releasing Super does **not**
  close Task View. `Alt`+`Tab` is unbound by default — remap **Task View (next) /
  (previous)** in Settings → Keyboard if you want Alt+Tab again.

### Task View

Task View replaces the older separate Alt+Tab strip and workspace-overview grid.
It is sticky (like Windows Task View): open with `Super`+`Tab`, release Super to
use the mouse, then click or press Enter to activate. Each card also has a
**Send to scratchpad** control; the shelf shows a light stash count when
non-empty.

Keybinds and clicks act on the monitor under the pointer.

### Scratchpad

The scratchpad is an i3-style stash for real windows — **not** minimize. Minimize
(`Super`+`M`) keeps a grid tile and a dock entry; the scratchpad **removes** the
window from the tiling/scroll layout and hides it until you toggle again.

- `Super`+`U` — send the focused desk window into the stash; if focus is already
  a shown scratchpad window (or nothing is focused), hide or show the
  most-recent stash entry as a floating window on the active workspace.
- Dock / Task View — **Send to scratchpad** on the window context menu or card.
- Optional auto-stash: list Wayland app ids under
  `~/.config/metis/scratchpad.json` → `prefer_app_ids` (empty by default).
- With crash recovery on, stash membership is stored in the session snapshot.

### Per-output behaviour

With multiple displays you choose how workspaces relate, in
Settings → Appearance → Edge bar → *Workspaces*:

- **Independent per display** (default) — each monitor keeps its own set of
  workspaces and its own active one. The dots on each bar reflect that monitor.
- **Linked across displays** — switching a workspace moves every monitor at once,
  so all displays stay on the same virtual desktop number.

The taskbar dock always follows its own bar's output and active workspace.
Third-party docks can list windows via `ext-foreign-toplevel-list-v1` and
activate / minimize / maximize / fullscreen / close via
`zwlr_foreign_toplevel_management_v1` (same-UID clients). The Metis dock still
uses the private compositor IPC.

### Moving windows between monitors

With multiple displays (or `METIS_VIRTUAL_OUTPUTS=2` in a dev session):

- **Drag** — titlebar-drag a window onto another monitor and release; Metis
  re-homes its desk tile to that output automatically (snapping on a secondary
  monitor does the same).
- **Keyboard** — on a **grid** workspace, `Super`+`Shift`+`←` / `→` moves the
  focused window to the adjacent monitor (left-to-right order). On a **scrolling**
  workspace those keys still move columns instead.

The window keeps its workspace number on the destination output (e.g. workspace 2
on monitor A becomes workspace 2 on monitor B). If that workspace is not active
on the destination, the window is stashed until you switch to it there.

**Move the whole workspace** — with independent per-output workspaces,
`Super`+`Ctrl`+`Shift`+`←` / `→` moves every window on the active workspace
(under the pointer) to the same workspace number on the adjacent monitor, including
scroll layout state.

---

## 7. Scrolling layout (niri / PaperWM style)

Any workspace can be a **grid** (the default tiling) or a **scrolling** layout —
an infinite horizontal strip of full-height columns (niri / PaperWM / paneru
style). Each column is one window (or a vertical stack), and the strip extends to
the right as you open more. The viewport scrolls to keep the focused column in
view; off-screen columns are clipped to the current display, so a column scrolled
past the edge never bleeds onto an adjacent monitor.

Opening a new window **never resizes the windows already on the strip** — it just
appends a column. New windows open at half-width.

### Resizing columns

- **Mouse** — drag a window's **right** border to set its width; everything to the
  right slides over to make room. Dragging the **left** border resizes the
  previous window. Columns are full-height, so there's no vertical resize.
- **Keyboard** — `Super`+`-` / `Super`+`=` snaps the focused column to full width,
  then back to half.

### Turning it on

- **Per workspace** — `Super`+`\` toggles the active workspace between grid and
  scrolling.
- **Everywhere** — Settings → Appearance → Edge bar → *New workspace layout*.
  Choosing Grid tiling or Scrolling applies to **every** workspace on **every**
  output immediately (it acts as a global on/off switch).

### Navigating a scrolling workspace

| Shortcut | Action |
|----------|--------|
| `Super`+`←` / `Super`+`→` | Move focus to the previous / next column |
| `Super`+`↑` / `Super`+`↓` | Move focus up / down within the focused column's stack |
| `Super`+`Shift`+`←` / `→` | Move the focused column left / right |
| `Super`+`Shift`+`↑` / `↓` | Move the focused window up / down in its stack |
| `Super`+`,` | Consume: pull the next window into the focused column |
| `Super`+`.` | Expel: push the focused window out into its own column |
| `Super`+`-` / `Super`+`=` | Snap the focused column to full width / back to half (or drag a border to resize) |
| `Super`+`\` | Toggle this workspace back to grid |

These scrolling keybinds are only active while the focused workspace is in
scrolling mode; in grid mode they're inert.

**Flick the strip:** hold **Super** and scroll (wheel or two-finger), or flick
over empty gap / wallpaper between columns — the viewport coasts with friction
and a light edge bounce. Scrolling over a window without Super still goes to
the app. Turn off **Window animations** (or use graphics compatibility mode)
for instant pan with no coast. Optional knobs live in `input.json` under
`scroll_strip` (`enabled`, `friction`, `bounce`).

---

## 8. Keyboard shortcuts reference

Defaults are listed below. Browse them in **Settings → Shortcuts** (searchable
read-only guide), and change them in **Settings → Keyboard → Shortcuts** (saved
to `~/.config/metis/keybinds.json`, live-reloaded). Ctrl+Alt+F1–F12,
Ctrl+Alt+Backspace, and the multimedia / hardware keys (see below) are system-only
and cannot be rebound.

| Shortcut | Action |
|----------|--------|
| `Super`+`1`..`9` | Switch to workspace 1–9 (monitor under the pointer) |
| `Super`+`Shift`+`1`..`9` | Move the focused window to workspace 1–9 |
| `Super`+`Alt`+`←` / `→` | Cycle to previous / next workspace (wraps at 1..=count) |
| `Super`+`Shift`+`←` / `→` | (grid) Move the focused window to the adjacent monitor; (scroll) move column/window |
| `Super`+`Ctrl`+`Shift`+`←` / `→` | Move the active workspace to the adjacent monitor (independent mode) |
| `Super`+`F` | Toggle maximize for the focused window (fills the usable area, with Settings → Windows padding; with edge-bar auto-hide the bar overlays rather than shrinking the window) |
| `Super`+`Shift`+`F` | Toggle true fullscreen |
| `Super`+`Q` | Close the focused window |
| `Super`+`M` | Minimize the focused window |
| `Super`+`U` | Toggle scratchpad — stash the focused window off the desk, or show/hide the most recent stash entry |
| `Super`+`L` | Lock the session |
| `Super`+`S` | Toggle File search (edge-bar overlay) |
| `Super`+`T` | Open the default terminal (Settings → Metis Menu) |
| `Super`+`Esc` | Exit fullscreen / maximize / tile |
| `Super`+`/` | Enable grid tiling |
| `Super`+`\` | Disable tiling (free desktop) |
| `Print` / `Shift`+`Print` / `Ctrl`+`Print` | Screenshot interactive / full / window |
| `Super`+`Tab` | Task View — open / cycle next (sticky; Esc or click to dismiss) |
| `Super`+`Shift`+`Tab` | Task View — cycle previous |
| `Super`+`←` `→` `↑` `↓` | (scrolling) Move focus between/within columns |
| `Super`+`,` / `Super`+`.` | (scrolling) Consume into / expel from a column |
| `Super`+`-` / `Super`+`=` | (scrolling) Snap the focused column to full / half width |

### Session lock (password, fingerprint, YubiKey)

`Super+L` (or the shell menu **Lock**) shows the compositor lock screen. Unlock
is PAM against `/etc/pam.d/metis` (falls back to `login` if that file is missing).
Password unlock always works.

**Third-party lockers (`ext-session-lock-v1`).** Metis advertises the standard
session-lock protocol so tools like **swaylock** or **gtklock** can lock the
session when you launch them. While a protocol locker is active, outputs are
blanked to that locker’s surfaces only (Metis PAM chrome is not drawn for that
cycle). Unlocking the locker restores the desktop and runs the same side effects
as Metis unlock (RDP resume, etc.). Super+L / idle lock keep using Metis PAM when
no protocol locker is active; only one lock owner is allowed at a time.

**Fingerprint / YubiKey (optional).** Metis does not enroll devices itself. When
a fingerprint reader or Yubico USB key is detected, the lock screen shows a
touch hint and may start one empty PAM attempt so `pam_fprintd` / `pam_u2f` can
succeed without typing. Empty password submit is refused when no biometric cue
is present, and PAM runs with `PAM_DISALLOW_NULL_AUTHTOK` so a host `nullok`
empty password cannot unlock on its own. Configure the host:

1. Install (Ubuntu): `sudo apt install fprintd libpam-fprintd` and/or
   `sudo apt install libpam-u2f pamu2fcfg`
2. Enroll: `fprintd-enroll` ; for YubiKey FIDO2/U2F:
   `mkdir -p ~/.config/Yubico && pamu2fcfg >> ~/.config/Yubico/u2f_keys`
3. Uncomment the optional `auth sufficient` lines in `/etc/pam.d/metis`
   (see comments in that file / the packaged `pam-metis` asset) **above**
   `@include common-auth`, then lock and try again.

YubiKey support is touch-based FIDO2/U2F via `pam_u2f` (not Yubico OTP).

### Multimedia & hardware keys

Laptop function-row and media-keyboard keys work system-wide and flash a
bottom-center overlay showing the new level. They are wired in firmware/xkb, so
they are fixed and cannot be rebound (they appear under **Settings → Keyboard →
Shortcuts → System** for reference).

| Key | Action |
|-----|--------|
| Volume Up / Down / Mute | Adjust or mute the default output (PipeWire/PulseAudio) |
| Mic Mute | Mute / unmute the default microphone |
| Brightness Up / Down | Display backlight (via logind) |
| Keyboard Backlight Up / Down / Toggle | Keyboard backlight (via logind) |
| Play/Pause · Stop · Next · Prev | Media transport for the active player (MPRIS) |
| Rewind / Fast-forward | Seek the active player ∓10 s |
| Display (monitor switch) | Toggle **mirror ⇄ extend** across displays (DRM sessions) |

Brightness and keyboard backlight use logind's `SetBrightness`, so no root
privileges, udev rule, or setuid helper is required. Media control targets the
first player reporting `Playing`; if none is playing, the first available player.

**Nested in GNOME?** `./run-metis.sh --session` may set `METIS_MOD=alt` for first-run
defaults — read **Super** as **Alt** in the table above **except** workspace cycle
(`Super`+`Alt`+`←`/`→`), which always uses the logo key plus **Alt**. Prefer changing
the Metis modifier and individual chords in Settings → Keyboard. Click the Metis
window first so it has keyboard focus. On a real Metis session, **Super** is the
logo / Windows key by default.

---

## 9. The Settings app

Settings **2.0** opens on a **Home** overview with category tiles (Displays,
Desktop, Connectivity, Input, System). A slim icon sidebar jumps to the same
categories. Choosing a category (or a search hit) slides that category’s pages
in from the **right** (GtkStack). Confirmations and pickers (colour / font,
display keep/revert, Wi‑Fi password, Known Wi‑Fi, VPN add forms, Calendars add
account, Remote password) drop in from the **top** as in-window sheets.

Closing the Settings **window** fully quits the process (unique-instance
`com.metis.Settings` does not linger for page timers). The sheet **X** on a
category returns to Home; use the window close control to exit.

Launch Settings from the app launcher's quick-launch rail, or from a terminal:

```bash
metis-cmd settings            # open Settings (Home)
metis-cmd settings appearance # open a specific page in its category sheet
```

Search on Home filters category tiles and lists matching pages. Deep-link with
`metis-cmd settings <page>` (e.g. `display`, `network`, `power`).

- **Display** — per-output scale (clients get standard `wp_fractional_scale_v1`
  / viewporter; the integer `wl_output` / preferred buffer scale is the floor of
  that factor so 125% does not force 2× on apps that ignore fractional scale;
  X11 apps follow the primary output’s scale), enable/disable,
  resolution & refresh (DRM mode list on real hardware), **Duplicate displays**
  (mirror clone with scale-to-fit
  letterboxing on DRM hardware), and multi-monitor arrangement (drag preview when
  two or more outputs are connected; hidden while duplicating; **Save display
  settings** with a keep/revert confirmation). Scale, **Active**, **Adaptive
  sync** (VRR), and **HDR** (when the monitor EDID advertises HDR10 / ST.2084
  or HLG — many laptop panels do not) apply live;
  duplicate mode, arrangement, and resolution changes are batched behind save.
  **Display setups** (dock vs laptop / office) save the current EDID monitor set
  under `output-profiles.json`. Plug the same set again and Metis restores that
  layout/modes automatically without the keep/revert dialog; **Restore** from the
  list still confirms like Save. Identity is `make|model|serial` (connector name
  when EDID is missing).
  Night-light preferences apply live in the compositor (warm overlay; also
  available on HDR encode and Mixed scene-linear desktops — skipped only for
  HDR-only / fullscreen pass-through, exclusive fullscreen games, and capture
  carve-outs). With **HDR** on, the compositor tone-maps the desktop through
  Rec.709→BT.2020 then **PQ** (preferred when EDID has ST.2084) or **HLG**
  (HLG-only panels); reference white ≈ 203 nits. Per-output **ICC colour
  profiles** apply a GLES 3D LUT when possible (otherwise the profile `vcgt`
  drives CRTC gamma), including on the Mixed float path via a linear
  Rec.709→display atlas. The Wayland `wp_color_management_v1` protocol is
  **experimental and off by default** — set `METIS_COLOR_MGMT=1` only for
  testing; advertising it to Chromium/Ozone can crash the session (upstream
  wayland-rs server ObjectData bug). Hardware ICC / LUT / HDR do **not** need
  that env var. When a client advertises PQ/HLG via colour management (opt-in
  protocol), the compositor **pass-through** skips SDR→HDR re-encode for
  HDR-only / fullscreen outputs so that content is not double-transformed.
  Mixed SDR+HDR on an HDR panel composites in scene-linear light (HDR windows,
  lifted SDR clients, wallpaper, titlebar chrome, layer-shell, and bar blur)
  when the GPU supports float/10-bit intermediates, then applies a BT.2390 EETF
  at encode (highlight knee plus a fixed dark-room black lift ≈ 0.005 nits; no
  Settings knob). Stage-1 CRTC gamma is already skipped while HDR is active.
  Without float/10-bit, Metis falls back to sRGB decode with a soft roll-off.
  HDR on an SDR panel always decodes to sRGB. Scroll-column and minimize clips
  still apply.
  Rotation is still upcoming.
- **Appearance** — Light/Dark style; accent, secondary, and semantic status
  colors; font. Edits write `themes/dark.json` / `themes/light.json` and survive
  logout (stock themes are only seeded when those files are missing). Wallpaper,
  edge bar, and window chrome live on their own pages below.
- **Icons** — pick a Freedesktop / GTK icon theme (Papirus, Breeze, Tela, …) from
  themes installed under `/usr/share/icons` or `~/.local/share/icons` (cursor-only
  packs like DMZ are listed under **Cursor theme** instead). The icon choice
  applies live to edge-bar status icons, Metis Menu apps, and pinned taskbar
  icons (the Metis brand mark stays until you set a custom launcher PNG).
  Incomplete packs fall back to Adwaita for missing status glyphs. Install a
  zip/tar pack into your user icons folder, or remove user-installed themes
  only. **Cursor theme** picks an XCursor pack and pointer size (16–64); Metis
  reloads the seat pointer live via compositor `ReloadCursors`, and new apps
  get `XCURSOR_*` / gsettings. Optional brand PNGs and per-app icon overrides
  live in `icons.json` (`cursor_theme` / `cursor_size`).
- **Default applications** (System) — browser, file manager, terminal, mail,
  images, audio, video, and PDF handlers via FreeDesktop (`xdg-mime` /
  `xdg-settings`). Terminal and file manager stay in sync with Metis Menu quick
  launchers.
- **Background** — picture / solid colour / gradient, applied live and remembered
  in `wallpaper.json`, with optional per-output picture overrides. Changes
  **crossfade** (~280 ms) from the previous background — the desktop never goes
  black while the next image decodes. The picture picker groups **Your
  pictures** (imports under `~/.config/metis/wallpapers`), **Metis** (bundled
  defaults), and **System** (e.g. Ubuntu/GNOME images under
  `/usr/share/backgrounds`). Large libraries are paginated (9 thumbs per page)
  with All / Metis / System filters; thumbnails load asynchronously and warm a
  decode cache (`~/.cache/metis/wallpaper-rgba/`) so clicks apply quickly.
  The same page has a **Login screen** card: Metis default, a snapshot of the
  current desktop background, a picture, a solid colour, or a gradient.
  **Apply…** asks for an administrator password, copies any picture to
  `/var/lib/metis/greeter` (the greeter cannot read your home folder) and
  writes `/etc/metis/greeter.json`. `/var/lib/metis` is traversable so the
  greeter user can open that copy; account links stay in
  `/var/lib/metis/auth`. Preview the result from **Sign-in & Identity**, or
  sign out. The **Lock screen** card below it still uses `lock.json` and does
  not change the login screen.
- **Edge bar** — position (top/bottom/left/right),
  distance from the edge, **bar length** (40–100%, centered), **bar background**
  (theme / solid / gradient + direction; custom gradient respects **Opacity** on
  every colour stop), **backdrop blur**, **ambient tint** (subtle wallpaper-derived
  lift on Control Center and Notification Center frost; themes stay the source of
  truth — turn off anytime), **auto-hide** (slides to a peek and
  **overlays** maximized windows — peek/reveal does not resize them; move to the
  thin edge strip to open again; with a top bar, use the titlebar band just below
  the peek for window controls; with auto-hide off, windows stay beside a
  left/right bar instead of sliding under it, and the vertical bar shows the
  clock time and battery percentage rotated to read top-to-bottom),
  the bar border, *Show bar on* (all displays / primary
  only), *Workspaces* (independent vs linked), and *New workspace layout* (grid
  vs scrolling). **Status icons** — toggle Weather, tray, network, volume, and
  other optional icons in Settings (workspaces, running apps, and the clock stay
  on); drag an icon on the bar past the drag threshold to reorder, or use the
  arrows under Status icons — both update the bar live and persist in `bar.json`
  across logout. Enabled icons still **auto-hide** when unused (no battery, no
  VPN profiles, no Bluetooth adapter, no Wi‑Fi/ethernet, weather unavailable,
  empty tray volumes / no updates).
- **Windows** — titlebar opacity, the title pill
  border, the window frame border, and **window padding** around maximized /
  snapped windows.
- **Desktop widgets** — optional wallpaper panels (Folders, Apps, Clock, System,
  Weather, Equalizer, plus **JSON extensions**; off by default) hosted by a
  separate `metis-shell --desktop-widgets` process so a hung widget cannot freeze
  the edge bar. First enable (empty layout) seeds a resolution-aware default
  pack for the primary display (Folders on the left; System / Clock / Weather
  stacked on the right; Equalizer bottom-right on larger desks — smaller
  outputs get a reduced non-overlapping set). **Add widget** places the new
  instance without overlapping existing ones. **Reset to default layout**
  replaces every instance with a fresh pack (keeps the feature enabled). Turn
  on **Edit mode** to move/resize, set **Default look** (fill / border), and
  manage instances in a compact zebra list (**Add** stays at the top; gear
  opens a configure dialog). Clock / Weather / System: font, text colour,
  accent. Equalizer: Spectrum / Bars / Neon wave / Radial, bar shapes, colour
  modes, peaks, reflection / mirror. Per-widget look overrides live in each
  dialog. Writes `desktop-widgets.json`; the widgets process live-reloads.

  **Extensions (Phase 14 §E / M7).** Install a pack under
  `~/.local/share/metis/widgets/<id>/` (or `/usr/share/metis/widgets/<id>/`) with
  `manifest.json` + `widget.json`. Settings → Desktop widgets lists discovered
  packs in the Add dropdown. **Author schema:** [`WIDGET_PACK_SCHEMA.md`](WIDGET_PACK_SCHEMA.md)
  (API **1** JSON, API **2** optional WASM). Discovery is fail-closed (Phase 18 C):
  unknown JSON fields, invalid layouts, or missing declared helpers/modules skip
  the pack (warn + startup toast) — they never crash the widgets host.
  Declarative layout (labels, icons, buttons, lists); button actions: `open_uri`
  (**http/https only**), `launch` (desktop id or a single PATH basename — no
  shell/argv/paths; interpreters denylisted), `copy_text`, and API 2
  `wasm_event`. Settings placeholders apply to labels/copy text only — **not** to
  URI/launch targets. Live host tokens in labels: `{host.time}`, `{host.date}`,
  `{host.weather.temp}`, `{host.weather.unit}`, `{host.weather.summary}`,
  `{host.sys.cpu}`, `{host.sys.mem}`, `{host.sys.disk}`. Optional
  **out-of-process helpers**: `helper.exec` + `poll_seconds`. Optional
  **sandboxed WASM** (`api: 2`, `wasm.module`): Wasmtime guest updates labels via
  host ABI — see [`WIDGET_WASM_ABI.md`](WIDGET_WASM_ABI.md) /
  [`WIDGET_AUTHORING_WASM.md`](WIDGET_AUTHORING_WASM.md). Kill-switch:
  `METIS_WIDGET_WASM=0`. Example packs: `com.metis.example.quicklinks`,
  `com.metis.example.helperstatus`, `com.metis.example.wasmstatus`.
- **Metis Menu** — pick a **layout** from paginated thumbnails (Metis, Whisker,
  ArcMenu, Mint, plus the layout pack: **Bracket**, **Ledger**, **Mosaic**,
  **Ramp**, **Ladder**, **Plaza**, **Crest**, **Chip**), toggle the user avatar/name header,
  places/power rail, and pinned column (some layouts hide pinned by design);
  choose your default **terminal** and **file manager** (auto-detected installs
  or a custom binary path); and set launcher panel opacity. Tap **Super** to
  toggle the menu; start typing while it is open to filter applications.
  **Bracket** / **Ladder** browse by Freedesktop categories; grid layouts
  (**Mosaic**, **Chip**, **Plaza**, **Crest**) show icon tiles; **Plaza** adds
  a profile/power footer; **Crest** centers a large avatar header. Selecting
  **Settings** restores and focuses the existing Settings window (including when
  minimized) instead of opening a duplicate. **Log Out**, **Restart**, and
  **Shut Down** open a centered confirm overlay (Cancel or confirm; Escape /
  click outside cancels) so an accidental click does not end the session.
  Saved to `menu.json` (layout changes reload the edge bar live).
- **Users** — profile picture and display name (synced with Metis Menu **and**
  AccountsService so GDM / other greeters update), password change, and local
  account management (add/remove, Administrator / `sudo` toggle). The **Other
  users** list shows each account with a circular avatar, display name,
  username, and role. Avatars resolve from `~/.face`, `~/.face.icon`, or the
  GNOME/KDE AccountsService icon (`/var/lib/AccountsService/icons/<username>`),
  then a default icon. Changing your picture also writes `~/.face.icon` and
  calls AccountsService `SetIconFile` (privileged copy fallback). Privileged
  actions show Metis’s PolicyKit password dialog (`metis-polkit-agent` +
  `metis-remote`) — a top-center layer-shell overlay above other apps.
  **Work or school account** shows the linked identity provider, local
  account, provider identity, and whether the login screen can use it.
  You can link your own login to Okta (or another identity provider) after
  you sign in with that provider. Linking asks for your password, not an
  administrator password, and binds only the account you are signed in as.
  **Unlink** sits on that account row.
- **Sign-in & Identity** (preview) — how people sign in on the Metis login
  screen (greetd + `metis-greeter`): **Local passwords**, **Local password or
  organisation account** (the login card shows icon buttons for Password and
  Okta when **Metis** is the selected session; choosing Okta opens Okta's
  own sign-in page in a panel beside the
  card, already filled with the linked account. Another desktop uses the
  local password. If Okta shows the username
  field, the login screen fills it from the linked account and continues
  when that field already holds the same email, so Okta can ask for MFA.
  Okta then asks for whatever its policy requires (a password and Okta
  Verify, or Okta Verify only).
  The login-card password field is only for local sign-in. After the first
  successful Okta login, Metis remembers the linked email and sends it on
  the next sign-in so Okta can skip asking you to type it. **Use another
  device** shows a QR code instead), or
  **Organisation account only** (asks you to confirm a break-glass path such as
  a local administrator over SSH). Fill in the identity provider (Okta or
  another OpenID Connect provider: issuer URL, client ID, allowed email domains
  and groups as removable chips, require MFA, and a username pattern under
  **Advanced**, plus an **Icon** for the login button); mistakes are flagged as you type. **Test sign-in…** runs the
  real sign-in (QR code, code, countdown, **Open in browser**) as you and shows
  who signed in and which local account they would get, without saving
  anything. If that person is not mapped yet, **Link to a local account…**
  opens the link sheet with the subject filled in. **Linked accounts** ties
  one person at the provider to one local account. Viewing or changing
  someone else's link asks for an administrator password. A person can link
  their own account from **Users → Work or school account** without
  administrator rights. After a successful admin link, Settings shows the
  new row without asking again. A later **Test sign-in…** uses the linked
  accounts already shown on the page. Enabling **Local password or
  organisation account** needs `pam_metis.so` in the system PAM directory;
  `run-metis.sh --install-session` installs it.
  Changes are not saved as you type: a bar at the bottom of the page shows
  **Unsaved changes** with what the login screen will do, **Discard** and
  **Apply…**, which summarises the change, asks for an administrator password
  and keeps a backup; **Undo** in the same bar restores it. At the top, the
  **Metis login screen** card switches this computer to the Metis login screen
  (greetd + `cage` + `metis-greeter`): it checks what is installed, offers
  **Install greetd and cage…** (apt / pacman, administrator password) and
  **Set up…** (writes `/etc/greetd/config.toml` with a backup and points greetd
  at the Metis sign-in settings), and **Preview** opens the login screen in
  demo mode. Setup also copies this computer's keyboard
  layout into the login command so typing at the greeter matches the desktop,
  and loads the touchpad helper so taps click.
  A package update, or `run-metis.sh --install-session`, refreshes that
  command and the managed sign-in stack on a machine that already uses the
  Metis login screen. **Set up…** is for the first setup.
  The switch turns it on (the current login screen, e.g. GDM or
  SDDM, is remembered and disabled for the next boot) and off (that login
  screen comes back). Nothing changes until you restart; **Restart now**
  appears when a switch is pending. Packages install `/usr/bin/metis-greeter`.
  If the new login
  screen does not come up, press Ctrl+Alt+F3, sign in on the text console and
  run `sudo metis-authctl login-screen off`, then reboot. Once the Metis login
  screen is set up, a banner says whether it follows these settings. The
  selected method and **Sign in** use dark text on the cyan fill. The user
  list and password box use the Metis theme colours. The login card shows
  the selected user’s picture as a small circle above the computer name
  (`~/.face`, `~/.face.icon`, or the AccountsService icon). The login
  pointer is the normal 24 px Adwaita
  cursor, including while the user list is open and over the Okta page.
  The page's own cursor is hidden so only that pointer is shown.
  **Sign in** and **Sign in with Okta** accept a mouse click, a touchpad tap,
  a clickpad press, or Enter. The login screen turns tap-to-click on even
  when the desktop later uses a different touchpad setting. After a package
  update that adds the helper, log out once: greetd sources `/etc/profile`
  on every login-screen start, so taps work without waiting for a reboot.
  Top-right **Network** and **Bluetooth** menus join Wi-Fi or Ethernet and
  turn Bluetooth off and on. The Network menu shows **Connected to** the
  current Wi-Fi name; click another name once to enter its password. If a
  Bluetooth mouse is missing at boot, use **Restart Bluetooth**.
  **Suspend**, **Restart**, and **Power off** sit under the login card.
  When more than one desktop is installed, a **Session** list on the login
  card chooses what starts after sign-in: Metis, Ubuntu, Sway, an Xorg
  session, and any other entry in `wayland-sessions` or `xsessions`. The
  last choice is remembered for the next login. With only Metis installed,
  the list stays hidden and Metis starts as usual. Password and Okta (or
  another organisation account) stay available for a Metis session. Choosing
  another desktop hides those organisation options and asks for the local
  password. An organisation-only login screen asks you to select Metis
  before sign-in.
  After a successful sign-in
  the login screen fades to black and the desktop starts. On
  NixOS the mode
  comes from `configuration.nix` (the page shows the snippet); files marked
  `"managed": true` are read only. The same actions are available as
  `metis-authctl` for terminals and SSH. Setup walkthrough:
  [`OKTA_SETUP.md`](OKTA_SETUP.md).
- **Date & Time** — automatic date/time (NTP), automatic timezone, manual
  clock/timezone when auto is off, 12/24-hour bar format, and calendar first day
  of the week (`datetime.json`).
- **Weather** — manual location override + search, multiple saved locations
  (reorder/remove), °F/°C unit, and an IP-geolocation toggle.
- **Network** — Wireless / Wired / **VPN** / **DNS** / Proxy. Wi-Fi
  scan/connect/forget with zebra rows; **Known Wi‑Fi** and Wi‑Fi password as
  top-slide sheets; wired DHCP vs static (or **Connect** when a NIC has no
  active profile); VPN import (OpenVPN `.ovpn`, WireGuard `.conf`) plus
  **Add OpenVPN…** / **Add WireGuard…** top-slide forms, autoconnect toggle, and
  connect/disconnect/delete for NetworkManager profiles. Machines without a
  Wi-Fi adapter hide the Wireless and DNS tabs. On Ubuntu install
  `network-manager-openvpn` (Arch: `networkmanager-openvpn`) for OpenVPN; WireGuard is built into modern
  NetworkManager. Edge-bar **VPN** icon toggles connect/disconnect.
- **Calendars** — calendar accounts (local / CalDAV / Thunderbird / Microsoft
  365) used by the Notification Center calendar. **Add account** uses a
  top-slide sheet. Account metadata lives in `calendars.json`; **passwords and
  M365 refresh tokens** are stored in the freedesktop Secret Service via
  `metis-secrets` / oo7 (Metis’s `metis-secretsd` provider by default), not in
  the JSON file. Removing an account also deletes its keyring entries. After
  a greetd sign-in (password or Okta), Metis unlocks its keyring with no extra
  password prompt. GitHub CLI and other Secret Service clients can store and
  read tokens from that unlocked keyring. Chrome saved passwords and encrypted
  bookmarks that lived in a GNOME login keyring are copied into the Metis vault.
  Nested sessions
  started without the login screen may still ask for the account password.
  Stock libsecret/`oo7` Unlock uses a Secret Service **Prompt** (shell shows
  the same dialog). Changing your login
  password in **Users** re-wraps the vault (enter the previous password so
  CalDAV/Viewer secrets keep working). **SSH keys:** Settings → Users → **SSH
  keys** stores OpenSSH private keys in the vault; `metis-session` starts
  `ssh-agent` and loads those keys after unlock (`metis-ssh-askpass` for
  passphrases).
- **Input** — mouse, touchpad, and keyboard layout/repeat settings (`input.json`),
  plus **Keyboard → Shortcuts** to edit desktop keybinds (`keybinds.json`, live
  reload). **Shortcuts** (sidebar) is a searchable read-only chord guide with a
  jump to the editor; System VT/quit chords are listed but not editable.
  **Input methods (IME):** Metis exposes Wayland `text-input-v3` and
  `input-method-v2`. The Metis **`.deb` Recommends Fcitx5** (GTK/Qt frontends +
  config tool); `metis-session` starts it **after** the compositor Wayland
  socket exists and sets `GTK_IM_MODULE` / `QT_IM_MODULE` / `XMODIFIERS`
  unless you already did. Add language engines yourself (Suggests:
  `fcitx5-chinese-addons`, `fcitx5-mozc`, `fcitx5-anthy`, …) or use **IBus**
  if you prefer. Layout switching in Settings → Input remains xkb-only.
  Candidate popups anchor under the caret. **Troubleshooting:** Firefox must
  run as Wayland (not X11-forced); install a language engine before expecting
  CJK commit; if candidates never appear after a crash restart, log out/in so
  `metis-session` rebinds Fcitx5 to the current display.
- **Bluetooth** — adapter on/off, scan for devices (toggle stop, auto-stops after
  30s), pair / connect / trust / remove. Device list uses zebra rows. Battery
  percentage and charging state appear when the device or driver reports them.
- **Printers** — list CUPS queues; open the system printer config when needed.
- **Gaming** — graphics mode (auto / iGPU / dGPU), battery and performance
  toggles, health checklist with Fix buttons, **Optimize now** (permission dialog
  before Flatpak `--device=all` / network / Wayland overrides), and **Run gaming
  setup** wizard; writes `gaming.json`. CLI: `metis-cmd optimize-gaming --yes`.
- **Control Center** — enable/disable the pull-down system monitor, max panel
  height %, refresh interval, confirm-before-kill, overview widgets (CPU, Memory,
  Network, Disk, Session, Storage, System, Processes, **Battery**, **Logs**), and
  which process monitor **Open monitor** launches (auto-detect / installed /
  custom); writes `dashboard.json` for live shell reload. Battery history is
  hidden when no battery is present; Logs show a short journalctl tail or
  “unavailable”.
- **Power** — power profile (power-saver / balanced / performance via
  `power-profiles-daemon`), laptop battery details, idle blank/suspend timeouts,
  lid-close action, and a **Connected devices** list for Bluetooth peripherals
  with battery status. See [Power profiles](#power-profiles-settings--power) below.
- **Startup** — applications that launch once after sign-in (`startup.json`),
  plus **Restore windows after crash** (`session.json`).
  Empty by default; use **Add application…** to pick desktop apps (no custom
  command lines). Master switch plus per-app enable toggles. The compositor
  starts them ~2 seconds after the session begins (skipped during onboarding
  or while the session is locked). Changes apply on the next login.
  Flatpak apps can ask to start at login themselves through the Background
  portal (for example a chat app's "Launch at startup" option). After you
  agree in the portal prompt, the app shows up here with an **Added by the
  app** chip; hover it to see the command. These entries always run inside
  the app's sandbox (`flatpak run --command=… <app id>`). You can switch them
  off or remove them like any other entry, and the app can remove itself.
  Requests from apps that aren't installed Flatpaks are refused.
- **Remote access** — desktop session sharing over RDP to your **live** Metis
  session. Default host is **Metis native RDP** (`metis-rdp-host`); GNOME Remote
  Desktop remains optional. Set credentials via a top-slide password sheet, copy
  the connection address, or open **Metis Viewer**. Requires a real (DRM)
  session — not nested dev. Open with `metis-cmd settings remote` or
  `metis-cmd viewer`.
- **Sound** — default output and input device selection via PipeWire/Pulse
  (libpulse in the shell; bar volume scroll/mute uses the same path).
- **Updates** — automatic checks (default every 6 hours; first soft check ~90s
  after login), source toggles (PackageKit / Flatpak / fwupd), notify-on-available,
  optional PackageKit security auto-install, **Check now** (full sources — also
  refreshes the edge-bar badge and updater list), and **Open updater**
  (`show-updater`). Preferences live in `updates.json`; the pending package list
  is shared in `~/.cache/metis/updates-snapshot.json`. Installing system packages
  uses PackageKit (`pkcon`) or a polkit-backed distro fallback; config-file
  conflicts open a Keep / Use package dialog. Flatpak/fwupd use their own auth
  when needed. A restart banner appears when the OS marks reboot-required.
- **Reset** — factory-reset Metis preferences under `~/.config/metis` with an
  optional backup to `~/metis-config-backup-…`, keep custom themes (not stock
  dark/light), and optionally run first-run setup again. Confirm before wipe;
  log out / restart the session afterward for a full reload.
- **About** — Metis product version (from the workspace crate / GitHub tag
  scheme), installed Metis components, author **DigitalExpl0it**, GitHub link,
  and host OS details (distro, kernel, CPU, memory).

**Bluetooth battery notes.** Many devices only expose a coarse percentage over
plain Bluetooth (often updating on reconnect). Charging state requires a driver
that reports it — kernel HID batteries, UPower, or **Solaar** for Logitech
peripherals (optional; Metis ignores Solaar silently when it is not installed).
For the most accurate Logitech battery and charging info, use a Unifying/Bolt USB
receiver or install Solaar.

Most appearance and bar changes apply live; some device-backed settings only take
full effect under a real (DRM) session.

### Power profiles (Settings → Power)

| Control | Applies via | Notes |
|---------|-------------|-------|
| **Power saver / Balanced / Performance** | `powerprofilesctl` → `power-profiles-daemon` | Requires the daemon package (`power-profiles-daemon` on Ubuntu). Changes CPU/platform power behaviour on supported laptops. On desktops without platform profiles the effect may be minimal. Verify with `powerprofilesctl get`. |
| **Blank screen after** | Metis compositor (DPMS) | Live-reloaded via `ReloadPower` IPC; independent of logind. |
| **Suspend after idle** | systemd-logind (`busctl`) | Best-effort; needs logind and appropriate permissions. |
| **When lid is closed** | systemd-logind | Laptop only; suspend / ignore / hibernate / power off. |
| **Dim on battery** | Compositor overlay | When on battery and enabled in `power.json`, applies a light full-output dim (same carve-outs as night light: skipped on HDR-only pass-through / exclusive fullscreen / capture). Live-reloads with Power settings. |

While gaming, **Settings → Gaming → Auto performance profile** (via `metis-gamingd`)
can temporarily switch to **Performance** and restore your previous profile when the
game session ends.

### Metis Remote (RUDP)

**Settings → System → Metis Remote** is the primary low-latency desktop stream
(compositor capture + a Quinn host). It is separate from classic RDP. The
network side (QUIC, TLS, PAM login) runs in its own `metis-rudp-host` process
that the compositor starts and restarts for you, so a problem there cannot take
your desktop down. If a package is missing `metis-rudp-host`, Remote will not
start; `METIS_RUDP_INPROCESS=1` in the session environment temporarily restores
the old in-compositor path (emergency fallback, removed in the next release).

**Building a client (Windows / macOS / third-party):** see
[`docs/RUDP_CLIENT.md`](RUDP_CLIENT.md) — wire protocol, reference crates
(`metis-rudp-client`, `metis-decode`), and a compliance checklist. Metis does
not ship Win/mac clients yet; that doc is the integration contract.

1. Open **Settings → Metis Remote**.
2. Turn on **Allow Metis Remote connections**. Metis writes `~/.config/metis/rudp.json`
   and asks the compositor to listen (default UDP **7843**). With **LAN only**
   on, the host does **not** listen until firewall rules apply successfully.
3. Set the **UDP port** if needed (1024–65535).
4. Under **Hardware encode**, set **Stream quality** first:
   **Performance** (games, CAD, Blender, movies), **High**, **Medium** (default),
   or **Low** (weak uplink / battery). The preset writes a matching bitrate;
   advanced **Encoder** / **Preferred codec** / **Bitrate** knobs remain for
   overrides. Auto uses the render GPU's encoder first (VAAPI on Intel/AMD,
   NVENC on NVIDIA) and falls back to the other GPU on hybrid systems. With
   **Preferred codec** AV1, Auto tries GPU AV1, then CPU **software AV1**
   (`libsvtav1` / `libaom-av1`), then H.264/HEVC. Choose **Encoder → Software**
   to force software AV1 only — it is CPU-heavy, so use it only when no GPU
   encoder works. Changing quality / bitrate / codec / encoder while a Viewer
   session is connected reopens encode workers only — the Quinn session stays
   up. Metis Viewer’s connection bar can change quality for the **live session**
   (saved in `viewer.json`, not in the host’s `rudp.json`).
   Nothing is captured or encoded until an authenticated client connects —
   enabling the host adds no GPU work on its own. Capture uses a LINEAR GBM
   pool. The compositor converts each frame to **NV12 on the GPU**, so the
   encoder never converts colour on the CPU: VAAPI H.264 reads the buffer
   directly (**zero-copy**), NVENC and VAAPI HEVC / AV1 copy it once
   (**upload**). If the conversion or import fails, Metis falls back to RGB
   export (VAAPI video processor where the driver has one, else CPU swscale)
   without dropping the session. The encode status line names the path
   (`zero-copy` / `upload` / `cpu`) and the GPU. `METIS_EXPORT_NV12=0` in the
   session environment turns the NV12 export off for troubleshooting.

   **Encode GPU.** On machines with more than one GPU, Metis probes each one
   once (which codecs it can encode, whether it can read the desktop's frames
   without a copy) and caches the result in
   `~/.cache/metis/encode-gpus.json`; it re-probes only after a driver or
   FFmpeg update. **Auto** (default) prefers your chosen codec, then zero-copy
   on the GPU that draws the desktop, and won't wake a sleeping discrete GPU
   on battery; other GPUs stay as fallbacks. Pick **Integrated GPU**,
   **Discrete GPU** or a specific GPU under **Encode GPU** to override (if it
   can't encode, the best available GPU is used and the Encode plan says so).
   **Probe GPUs** re-runs the probe after a hardware change; the **Encode
   plan** line shows which GPU, codec and path the host will use and why.
   Every quality preset, **Performance** included, encodes inside a separate
   `metis-encode-probe worker` (driver crash restarts the encoder, not the
   desktop). Encoded frames come back through a sealed shared-memory ring
   that `metis-rudp-host` reads directly, so isolation costs only about
   0.1–0.2 ms per frame. Troubleshooting knobs: `METIS_RUDP_NATIVE_ENCODE=1`
   encodes inside the compositor (a driver crash then ends the session), and
   `METIS_ENCODE_RING=0` sends frames over the socket instead of the ring.
   The encode status line shows `fence` / `encode` / `ipc` timings and
   `ring overwrites` (frames dropped because the host fell a full ring
   behind; each one triggers a fresh full frame). Unchanged frames are
   skipped; sparse vs full damage is tagged for the client.

   If a desktop session ever ends unexpectedly while Remote is starting or
   streaming, Metis turns the host off at the next login and Settings shows a
   notice — re-enable it to try again. This guarantees a broken driver can't
   cause a login crash loop.
   Encoded video ships as Quinn datagrams with FEC (keyframes on a reliable
   stream).
5. Under **Allowed accounts**, toggle which local system users may authenticate
   (PAM). The first enable seeds your current account when the list is empty;
   at least one account must stay allowed while the host is on (empty allowlist
   refuses to start the host).
6. Leave **LAN only** on (default). Metis applies nftables (preferred) or ufw so
   only private / loopback / link-local sources can reach the UDP port. A
   PolicyKit dialog may appear; use **Retry firewall apply** if needed. If apply
   fails, the host stays off (fail-closed).
7. Optionally enable **Unlock session when I connect** (default **off**). When
   on, a PAM login as the session owner clears the Metis lock screen — and anyone
   sitting at the machine can see the desktop. Keep it off unless you need that;
   video/audio stay paused while locked.
8. Note the **Host fingerprint** (SHA-256). Clients pin it on first connect (TOFU);
   a mismatch refuses the connection until you clear the pin.

**Connect with Metis Viewer** (DRM Metis session with the host enabled):

1. On the host: **Settings → Metis Remote → Connect with Metis Viewer…**, or run
   `metis-viewer --rudp --host HOST --port 7843 --user "$USER"`.
2. Choose protocol **Metis Remote** in the Viewer hosts UI (port defaults to **7843**).
3. Enter the PAM password (never saved). Trust the host fingerprint on first connect (TOFU).
   Click a saved host to connect; use the pencil icon to edit. While connecting,
   that host card greys out and the status line shows a spinner (with an X to
   cancel); failures stay inline there (no separate modal).

Metis Remote accepts pointer and keyboard on the Quinn control stream (absolute /
relative pointer, buttons, scroll, keys). The host **does not paint its seat
cursor into the video** — you see your **local** OS pointer only (responsive,
aligned). Absolute mapping is 1:1 in host logical pixels, so mouse travel follows
your local pointer speed across the Viewer window (host libinput accel does not
apply to remote inject). When a game locks the pointer, the host advertises
`PointerLock` and the Viewer switches to relative motion. **Session lock:** while
the Metis PAM lock or a third-party `ext-session-lock` locker is active, the host
**pauses video and audio** (RDP-parity). With **Unlock session when I connect**
on, a successful RUDP PAM login as the **session owner** (logged-in `$USER`)
unlocks the Metis PAM lock so you need not type into the lock UI again.
Third-party lockers are never cleared by RUDP; other allowlisted users never
unlock and cannot inject input while locked. Classic RDP still pauses listen on
lock (separate from Metis Remote). Failed PAM attempts are rate-limited per peer
(IPv4 address or IPv6 `/64`), per allowlisted username (10 failures in 10 minutes
locks that user out for 5 minutes from every address) and host-wide
(`rate_limited` reject). A login must complete within 20 seconds. Usernames that
are not on the allowlist get the same `auth_failed` as a wrong password.

**Audio.** While a Viewer session is connected, Metis Remote captures the host
**default sink monitor** (system audio via Pulse/PipeWire-pulse), encodes Opus,
and plays it on the Viewer. Use the connection-bar **Sound** check to mute
locally (host capture continues).

**Microphone uplink.** Off by default on both sides. On the host, enable
**Settings → Metis Remote → Allow microphone from Viewer**. In the Viewer
connection bar, turn on **Mic** (requires a capture device). Audio plays on the
host **default speakers** (no echo cancellation yet — headphones help). Session
lock and turning the host allow switch off stop uplink immediately.
If Pulse is unavailable on the host, the session continues **video-only**.

**Smoke-test / debug CLI:**

```bash
metis-rudp-smoke 192.168.1.10:7843 --user "$USER"
# password on stdin, or: METIS_RUDP_PASSWORD=… metis-rudp-smoke …
# after a cert rotation: --tofu-reset
# receive/reassemble video for 5s (host must be encoding):
metis-rudp-smoke 192.168.1.10:7843 --user "$USER" --video-secs 5
# send a short pointer/keyboard sequence on the control stream:
metis-rudp-smoke 192.168.1.10:7843 --user "$USER" --input-smoke
```

**Multiple monitors.** After login the host advertises its monitor layout. By
default the Viewer shows the **primary** monitor in one window. In the Viewer
host options tick **Open each host monitor in its own window** (saved per host as
`rudp_separate_monitor_windows` in `viewer.json`), or run
`metis-viewer --rudp --host HOST --all-monitors` / `--monitor DP-2` (repeatable)
to open one window per monitor (up to 4) over a single connection; window titles
are `Metis Remote` / `Metis Remote — OUTPUT`, and pointer/keyboard input follows
the focused window. `metis-rudp-smoke … --monitor NAME` subscribes to a specific
output. The host only encodes outputs some Viewer is watching.

**Metis placement (client under Metis).** Same as FreeRDP: default **Dedicated
desktop** moves Metis Remote session window(s) onto an ephemeral workspace past
your configured dots and puts them in **true fullscreen** so the remote fills
the output and the **local edge bar hides** (Cloud PC–style). Cycle with
Super+Alt+←/→ or Task View — the bar returns on local desks while the session
stays fullscreen on the remote desk. The stream already shows the host
wallpaper/edge bar — Metis does not draw a second desktop chrome. Multi-monitor
windows share that one remote desk. Choose **Window on current desktop** in the
Metis Remote **Metis placement** control (saved with the host’s Display options
in `viewer.json`) to keep a normal window on the desk you connected from. The
Viewer connect UI always stays on the current desktop.

**Connection bar (Metis Remote).** While a session is open, move the pointer to
the top edge of the stream window or press **Ctrl+Alt+Home** to slide down a
peek strip (Windows RDP–style). It shows the host, live stream status
(resolution / codec / decoder), **Clipboard** (text sync; default on), **Mic**
(uplink; default off — host must allow), **Sound** (local downlink mute),
stream quality, and **Disconnect** (ends the whole session, including every
monitor window). The strip auto-hides shortly after you leave it; Ctrl+Alt+Home
toggles it. **Super+Q** still closes the focused window (and ends the session
when it is the last one). Local edge bar, wallpaper, and desktop widgets return
on other desks when you Super+Alt away from the remote desk. The first dedicated
session shows a short tip (Super+Alt desks, connection bar, Super+Q) with
**Don’t show again** (`viewer.json` `hide_rudp_dedicated_tips`). FreeRDP sessions
use the external FreeRDP client and do not get this strip.

Host identity files: `~/.config/metis/rudp/host.crt`, `host.key`, `identity.json`.
Client pins: `~/.config/metis/rudp/known_hosts`.

**Packages:** build with `libavcodec-dev` / `libavutil-dev` / `libavformat-dev`
/ `libswscale-dev` / `libswresample-dev` (and runtime `ffmpeg`). Intel/AMD need a working VAAPI stack
(`intel-media-va-driver` / Mesa VA); NVIDIA needs the proprietary driver with NVENC
and an FFmpeg build that exposes `*_nvenc`. If the chosen encode backend cannot
open, the host logs a clear error and does not fall back to software x264/x265.
Viewer decode follows the host wire codec (reopens if Soft emergency or ladder
fallback flips H.264/HEVC/AV1 mid-session). Default ladder: FFmpeg **VAAPI** →
**NVDEC/cuvid** → software. Under **Stream quality → Performance**, NVDEC is
tried first when an NVIDIA GPU is present. Each monitor stream decodes on its
own thread, so decoding never delays input or window drawing, and only the
newest frame is shown when the Viewer falls behind. With **VAAPI** (Intel /
AMD) decoded frames stay on the GPU: GTK draws the decoder's surface directly
(zero-copy). NVDEC and software decode convert each frame to RGBA once. The
connection bar shows `decode …µs · zero-copy` or `· cpu`. If the display cannot
import the GPU surface (for example a hybrid laptop decoding on one GPU and
drawing on another), the Viewer switches that window to the CPU path by
itself; `METIS_VIEWER_ZEROCOPY=0` forces the CPU path for troubleshooting.
Needs an FFmpeg build with those decoders plus a working `libva` stack
(Intel/AMD) or NVIDIA driver/CUDA for NVDEC; without them the Viewer falls
back to software automatically. Preferred codec may be **AV1** when the GPU exposes `av1_vaapi` /
`av1_nvenc` (otherwise the host ladder falls back). Build also needs
`libopus-dev` (and runtime `libopus0`) for Metis Remote audio,
`libasound2-dev` for Viewer playback (`cpal` / ALSA),
`pulseaudio-utils` (`pactl`; packaged in the `.deb` Depends), and
`freerdp3-dev` / `libwinpr3-dev` to build the Metis native RDP host.

Use a DRM Metis session (not nested winit) for the host.

Classic **RDP** defaults to Metis native (`metis-rdp-host`); GNOME Remote Desktop
and third-party tools remain available under **Settings → Remote access**.

### Remote desktop (RDP)

**Settings → System → Remote access** turns on RDP sharing for the session you
are logged into — the same idea as GNOME Settings → Sharing → Remote Desktop.
By default Metis starts **`metis-rdp-host`** (portal ScreenCast + FreeRDP shadow)
via `metis-remote`. No `gnome-remote-desktop` package is required. Credentials:
username in `remote.json`, password only in `$XDG_RUNTIME_DIR/metis/rdp-password`
(0600, cleared at logout).

1. Install Metis with `metis-rdp-host` (FreeRDP shadow libs from packaging /
   `run-metis.sh --install-session`). Optional GRD:
   `sudo apt install gnome-remote-desktop` if you want that backend instead.
2. Open **Settings → Remote access** (or `metis-cmd settings remote`).
3. Click **Set password…** and choose the RDP username and password clients will
   use. Settings pipes the password into `metis-remote` on stdin — never put the
   password on a shell command line.
4. Leave **LAN only (firewall)** on under **Security** (default). That preference
   alone does not open a password dialog — rules are applied when sharing is on.
5. Turn on **Allow desktop session sharing**. Metis then applies nftables (preferred)
   or active ufw rules so TCP **3389** accepts only private, loopback, and
   link-local sources. A PolicyKit password dialog may appear; status and any
   **Retry firewall apply** live under **Security**.
6. Copy the connection address (hostname or LAN IP plus port **3389**), or click
   **Connect with Metis Viewer…** to open the first-party client with host/port
   prefilled. For multi-monitor hosts, enable Viewer **multi-monitor** / **span**.

**Test from another machine** (or the VM host), not from Metis Viewer *inside*
the same shared session. Connecting a guest to its own RDP address nests FreeRDP
inside the desktop being captured and often fails during clipboard setup.

Native host **audio and clipboard** are not implemented yet — select GNOME RDP
or use Metis Remote (RUDP) when you need those.

**CLI credentials (if needed):**

```bash
printf '%s\n' 'your-password' | metis-remote set-credentials YOUR_USER
```

#### Metis Viewer (RDP client)

**Metis Viewer** (`metis-viewer`) is the first-party RDP *client* — a GTK connect
dialog that spawns FreeRDP (`wlfreerdp3` → `wlfreerdp` → `xfreerdp3` →
`xfreerdp`, searched under `/usr/bin` only; argv spawn, no shell). Host sharing
defaults to **Settings → Remote access** + Metis native RDP (`metis-rdp-host` /
`metis-remote`). The native host captures the Wayland session via the portal
(PipeWire), composites up to four monitors into a virtual-desktop atlas, and
serves RDP on port 3389. GNOME Remote Desktop remains an optional backend.
Native RDP **requires credentials**: set a username/password under Remote access
(or `metis-remote native set-credentials <user>` with the password on stdin)
before enabling. The password must be at least **8 characters**. It is stored only in
`$XDG_RUNTIME_DIR/metis/rdp-password` (mode 0600, cleared at logout — set it
again after signing back in); the username is saved in `remote.json`. The host
refuses to start, and rejects every login, when no password is configured. It
accepts TLS-secured connections only (legacy RDP encryption is disabled), and
after 5 failed logins within a minute it refuses all logins for 60 seconds.
The portal skips its screen-share prompt only for this host process, and only
while remote access is enabled. Sandboxed (Flatpak/Snap) apps are always asked.

1. Install a FreeRDP client on the machine that will connect (Ubuntu):
   `sudo apt install freerdp3-wayland`  
   (or `freerdp2-x11` if Wayland FreeRDP is unavailable).
2. Open **Metis Viewer** from the app launcher, `metis-cmd viewer`, or
   **Settings → Remote access → Connect with Metis Viewer…**.
3. Enter host, port (default **3389**), username, optional display **label**,
   and optionally password. Under **Advanced Desktop Settings**, tune Display
   (color depth, windowed/fullscreen/dynamic resolution, Metis placement,
   multi-monitor), Local resources (clipboard off by default — GRD-safe; audio,
   microphone, printers, smart cards), Experience (network preset + visual
   toggles), and Advanced (server certificate policy). Saved hosts store these
   options in `~/.config/metis/viewer.json` (**no passwords**) and show as a
   **card grid**. Click a card to connect with that host’s saved options; the
   pencil opens the panel for edits; **Save** upserts without connecting; trash
   removes an entry. If the password field is left empty, FreeRDP prompts (GUI
   dialog); if filled, Metis passes `/p:` only on the FreeRDP child argv (never
   logged, never written to config — briefly visible in `/proc` while FreeRDP
   starts). Quick FreeRDP failures (auth/connect) surface in the status line
   within a few seconds. Default certificate policy is **Ignore** so GNOME
   Remote Desktop’s self-signed LAN certificates work without a prompt.
4. Under Metis, FreeRDP sessions default to their **own workspace** — an ephemeral
   desk past your configured dots (e.g. a 5th when you have four), in **true
   fullscreen** so the local edge bar hides while you are on that desk. The edge
   bar shows an **accent-colored** workspace dot while the session is active (the
   bar itself is hidden on the remote desk; the dot is visible again on local
   desks). The dot disappears when FreeRDP closes (if you were on that desk,
   Metis returns you to desktop 1). Cycle with Super+Alt+←/→ or open Task View
   with Super+Tab. Choose **Window on current desktop** in Display → Metis
   placement to keep the session on the desk you connected from (no extra accent
   dot). The Metis Viewer connect window itself always stays on the current
   desktop.

**Other clients.** Windows: *Remote Desktop Connection* (`mstsc`). macOS:
*Microsoft Remote Desktop* from the App Store. Linux CLI:

```bash
xfreerdp /v:HOST:3389 /u:USERNAME /dynamic-resolution
```

(`grdctl` still receives the password on its argv when Metis sets credentials —
that is a GNOME Remote Desktop limitation; minimize how long that process runs.
Prefer `printf '%s\\n' '…' | metis-remote set-credentials USER` so the password
never appears on a Metis argv.)

**Security.** `remote.json` defaults to `"lan_only": true`. Metis applies named
firewall rules (`metis-rdp-lan-only` / nft table `inet metis_rdp`) when sharing
is enabled with LAN only on, and clears them on disable or when you turn LAN
only off (Settings warns first). Firewall status appears under the Security
card — not as a separate step on the sharing card. Do not expose RDP to the
internet without a VPN or strong perimeter controls. Manual check:
`metis-remote firewall status`.

**Session lock.** While the session is locked (`Super+L`), Metis pauses RDP listen
(`metis-remote pause`) without clearing `remote.json.enabled`, and blocks capture
and input injection. Unlock resumes sharing if it was still enabled. Remote
clients cannot view or control the desktop while locked. On a DRM session,
**Ctrl+Alt+F\<n\>** (VT switch) is blocked while locked; **Ctrl+Alt+Backspace**
still quits the session as an escape hatch.

**Auto-start.** When `remote.json` has `"enabled": true` and `"auto_start": true`
(the defaults after you turn sharing on), `metis-session` runs `metis-remote
autostart` at login so you do not need to reopen Settings each time.

**Clipboard.** Text copy/paste between the Metis session and an RDP client is
synced via the portal's Mutter clipboard bridge. **Text and images**
(`text/plain`, `image/png` / `jpeg` / `bmp`, ≤10 MB) — local durable clipboard
paths are advertised to RDP; remote images are written under
`$XDG_RUNTIME_DIR/metis/clipboard/` then set on the compositor.

**Troubleshooting.** If the page shows an install hint, install
`gnome-remote-desktop` and re-login. If enable fails with “Set RDP credentials”,
set a password first. If Metis Viewer says FreeRDP was not found, install
`freerdp3-wayland` or `freerdp2-x11`. If **Security** says firewall rules are not
applied (or Retry fails / times out), install `nftables` (recommended) or enable
`ufw` (`sudo ufw enable`). Metis starts `metis-polkit-agent` with the session so
a password dialog can appear for `pkexec`; without it, authorization waits until
it times out. On polkit 127+, the agent talks to
`/run/polkit/agent-helper.socket` (enable `polkit-agent-helper.socket` if auth
fails with a setuid-helper error). You can also run
`pkexec metis-remote firewall apply` from a terminal. PipeWire and the
Metis ScreenCast portal must be running in the DRM session — re-run
`./run-metis.sh --install-session` if portal capture is broken. Check status:
`metis-remote status` (JSON).

VNC (`wayvnc`) and classic `xrdp` login sessions are **not** driven by
Settings → Remote access. For VNC / compatibility notes, see
[`docs/UBUNTU_DEV.md`](UBUNTU_DEV.md) (Remote desktop).

#### RustDesk (optional Metis backend)

Settings → Remote access includes a **RustDesk** card that detects a system or
Flatpak install, opens the app, copies install instructions, and can run
`metis-remote rustdesk enable|disable` (optional Metis backend + LAN firewall for
ports **21115–21119** TCP / **21116** UDP). **GNOME Remote Desktop remains the
default session-sharing host.** Prefer PipeWire / portal capture on Metis.
Full host-install notes: [`docs/UBUNTU_DEV.md`](UBUNTU_DEV.md).

### System dashboard (Control Center)

Open the monitor by **pressing on the edge bar** and **dragging toward the desktop**,
or click the **grid icon** to the right of the workspace dots. The panel is
embedded directly under the bar with no gap.

| Bar position | Drag direction |
|--------------|----------------|
| Top | Down |
| Bottom | Up |
| Left | Right |
| Right | Left |

The panel tracks your drag (rubber-band) and snaps open if you pull far enough.
The dashboard **loads on demand** — no background polling until you open it; it
tears down again when dismissed.

**Overview** tab:

| Row | Cards |
|-----|--------|
| 1 | **Processor** (per-core lines + Σ total, gradient charts) · **Memory** (RAM + swap) |
| 2 | **Network** (ethernet/wifi rates + chart) · **Disk I/O** (read/write chart) |
| 3 | **Session** (load, uptime) · **Storage** (mount tiles) |
| 4 | **CPU temp** gauge · **GPU temp** gauge(s) for discrete GPUs only · **System** (hostname, CPU, kernel) |

CPU and discrete-GPU temperature gauges use a 0–150 °C semicircle. On hybrid
laptops (Intel + NVIDIA), the Intel iGPU is not shown; NVIDIA temps are read from
sysfs when available, otherwise from `nvidia-smi`.

**Processes** tab — searchable, sortable PPID tree (Name, PID, User, Type, CPU,
Memory). Expand a parent to see child processes. Search keeps ancestor paths so
matches stay visible under their tree. Right-click a killable row for **End task**,
**Force quit** (SIGKILL), **End process tree** / **Force quit tree** (when it has
children), or **Copy PID**. End-task confirmation is optional
(`dashboard.json` → `confirm_before_kill`). Use **Open monitor** to launch your
configured process monitor (Settings → Control Center: auto-detect prefers
btop/htop in a terminal, then GUI monitors). The process list pauses refresh while
a context menu is open so actions stay usable.

Dismiss with **Esc**, **Super+Q**, the close button, **drag back toward the bar**
on the header, or by clicking the desktop. While the panel is open, `Super+Q`
closes it rather than the application underneath. Configure in Settings →
**Control Center** or edit `~/.config/metis/dashboard.json` directly.

---

## 10. Configuration reference

All configuration lives in `~/.config/metis/` as JSON. You can edit files by
hand — `bar.json` and `themes/*.json` reload while Metis runs.

### Crash recovery (compositor restart)

On a greeter Metis login, `metis-session` **supervises** the compositor. If
`metis-compositor` exits uncleanly (panic, kill, GPU hang teardown), the
session stays logged in: the compositor and shell restart, and — when
**Settings → Startup → Restore windows after crash** is on (default) — Metis
relaunches the apps from the last snapshot and places them best-effort
(workspace, output, float/tile, maximize/fullscreen/minimize).

Wayland clients cannot reattach to a new display server, so restore is
**relaunch**, not migration. Limits: XWayland / tray / exclusive fullscreen /
Gamescope sessions and unsaved in-app documents are not faithfully restored.
Clean logout (power menu, Ctrl+Alt+Backspace) always returns to the greeter
and does not restore that desk on the next login. Three unclean exits within
about a minute trip a crash-loop brake and return to the greeter.

Details: [`docs/decisions/session-restore.md`](decisions/session-restore.md).
Snapshot file: `$XDG_STATE_HOME/metis/session-snapshot.json`.

### Session IPC trust model

Short map for auditors: [`SECURITY.md`](../SECURITY.md).

Metis shell ↔ compositor control uses Unix sockets and command files under
`$XDG_RUNTIME_DIR/metis/` (directory mode `0700`; sockets and command files
`0600`). The compositor checks `SO_PEERCRED` and rejects connections whose peer
UID is not the session euid — that stops **cross-user** abuse. Any process
running as **your** UID can still drive the DE (launch apps, inject input,
end session); that is the intended same-session control plane. If
`XDG_RUNTIME_DIR` is unset, Metis fails closed rather than falling back to
`/tmp/metis`. The same fail-closed rule applies to one-shot password files,
VPN `passwd-file`s, and portal screenshot PNGs (no `/tmp` secrets/captures).
Compositor `SetClipboard` image paths must resolve under `$XDG_RUNTIME_DIR` or
Metis state/cache directories.

The isolated **desktop-widgets** process is spawned with a spawn-scoped
`METIS_IPC_TOKEN` and may only use a **widgets** capability (Launch, list
windows/outputs, light reloads) — it cannot EndSession, inject input, or start
capture overlays. The token is cleared when the widgets process exits or is
respawned (no wall-clock / idle TTL). The edge bar and Settings keep the
full-privilege channel (no token).

**Command files** (`command`, `command-widgets`) are a same-UID poke channel
(weaker than the socket + token path). Writers and readers enforce a strict
verb allowlist, a 512-byte length cap, and reject unknown verbs. That reduces
accidental or drive-by shell pokes; it does **not** protect against a malicious
process already running as your UID (it can still use the full IPC socket).

**Rate limits (Phase 18 B).** Same-UID clients can still connect, but Metis
bounds spam with sliding one-second windows: compositor command IPC (~120
requests/s, max 32 accepts per drain tick; excess gets a JSON
`Error` / `rate limited` reply), event-bus subscribe accepts (cap 16
subscribers), and command-file writes/dispatches. Direct `printf` to the
command file (e.g. `metis-cmd.sh`) bypasses the write helper; the shell poller
still rate-limits dispatch before running expensive verbs.

While the session is locked, IPC also rejects focus/launch/clipboard/capture/
workspace/session-control and remote-input inject commands. Desktop sharing also
pauses RDP listen until unlock (see Remote desktop above).

**Native libraries.** GTK, lcms2, OpenSSL/system TLS, libinput, and similar C
dependencies are outside Rust’s safety model — rely on distro security updates
for those packages (see [`PACKAGING.md`](PACKAGING.md)).

### Nested dev sessions (GNOME / host compositor)

When Metis runs inside another desktop (the default `./run-metis.sh --session`
winit window), the **host grabs Super** for its own shortcuts. Metis shortcuts
won't fire with Super unless you reconfigure the host.

**Default:** nested sessions may set `METIS_MOD=alt` so first-run defaults use Alt
instead of Super — e.g. **Alt+1** switches workspace. Prefer **Settings → Keyboard
→ Shortcuts** to set the Metis modifier and individual chords (`keybinds.json`).
**`Super`+`Alt`+←/→`** (workspace cycle) defaults to the logo/Windows key plus
**Alt**. **Click the Metis session window first** so it has keyboard focus.

Override with `METIS_MOD=super` or `METIS_MOD=ctrl` only when no `keybinds.json`
mod preference is set yet. On a real Metis session, the default modifier is Super.

| File | Purpose |
|------|---------|
| `bar.json` | Edge bar position/size/opacity/blur/ambient tint, widget order, workspaces, borders, default layout |
| `clock.json` | World clocks and alarms |
| `calendars.json` | Calendar accounts (no passwords — secrets in Keyring / Secret Service) |
| `themes/dark.json`, `themes/light.json` | Design tokens — accents, semantic colors, `text_on_accent`, shadows/glows (seeded once; your edits are kept across logins) |
| `config.json` | Active theme, onboarding state, briefing-on-login |
| `menu.json` | App launcher layout style, feature toggles, terminal / file-manager defaults, and pinned apps |
| `datetime.json` | Auto-timezone preference and calendar first day of week |
| `wallpaper.json` | Background picture / colour / gradient, plus per-output overrides; live crossfade. Decode cache: `~/.cache/metis/wallpaper-rgba/` |
| `weather.json` | Weather unit, auto-detect, IP-geolocation, saved locations (fetched only while bar/desktop Weather UI is enabled) |
| `desk.json` | Compositor window-grid layout (widget tiles) |
| `scratchpad.json` | Scratchpad prefer-list (`prefer_app_ids`); auto-stashes matching apps on map. Distinct from minimize and from `desk.json` |
| `desktop-widgets.json` | Wallpaper desktop widgets: enable, edit mode, chrome, instances |
| `dismissed.json` | Dismissed calendar reminder IDs |
| `briefing.json` | Login-briefing weather coordinates + RSS feed (optional) |
| `input.json` | Mouse, touchpad, keyboard layout/repeat, and scroll-strip kinetic (`scroll_strip`) (compositor live-reload) |
| `keybinds.json` | Desktop shortcuts (chords → actions); browse in Settings → Shortcuts, edit under Keyboard → Shortcuts |
| `power.json` | Power profile, idle blank/suspend timeouts, lid-close action, dim-on-battery (compositor overlay) |
| `startup.json` | Session startup apps: master enable + desktop ids (empty by default; Settings → Startup). Entries added by Flatpak apps through the Background portal carry a `portal` object (`app_id`, `commandline`, `dbus_activatable`) and are launched sandboxed |
| `session.json` | Crash recovery: `restore_on_crash` (default on; Settings → Startup → Crash recovery) |
| `updates.json` | Software updates prefs: enabled, check interval, snooze, notify, auto-install security, PackageKit/Flatpak/fwupd sources, last check/error |
| *(cache)* `~/.cache/metis/updates-snapshot.json` | Pending update list shared by Settings Check now, the edge-bar badge, and the updater |
| `remote.json` | Classic RDP / third-party desktop sharing: enabled, backend (`gnome_rdp` default / `rustdesk` / `metis_native`), auto-start, LAN-only + firewall state |
| `rudp.json` | Metis Remote (RUDP): enabled, UDP port (default 7843), LAN-only + firewall status, `unlock_session_on_auth`, `allow_mic_uplink` (default false), `allowed_users` (PAM), `stream_quality` (`performance` / `high` / `medium` / `low`), `encoder` / `codec` / `bitrate_kbps`, `encode_gpu` (`auto` default / `integrated` / `discrete` / `/dev/dri/renderD…`; GPU probe cache in `~/.cache/metis/encode-gpus.json`); host TLS under `rudp/host.{crt,key}` + fingerprint |
| `dashboard.json` | Control Center: enabled, widgets, height %, refresh, confirm-before-kill, process monitor |
| `gaming.json` | Graphics mode, on-battery iGPU preference, auto performance/GameMode, Flatpak GPU env, `extra_steam_paths`, Metis MangoHud/Gamescope toggles, per-appid `gamescope_profiles`, per-appid `steam_launch_presets` (`steam_app_id`, `enabled`, `preset`) for Game fixes |
| `gaming-flatpak.json` | Record of applied Flatpak gaming overrides (managed by `metis-gaming`) |
| `game-rules.json` | Float / fullscreen rules for games and launchers (built-in defaults if absent) |
| `outputs.json` | Per-output scale, resolution/refresh, arrangement (`layout_x`/`layout_y`), `display_mode` / `mirror_source`, VRR / HDR toggles, night-light prefs |
| `output-profiles.json` | Named display topology profiles (EDID identity sets → prefs/layout); auto-apply on hotplug |

### Key `bar.json` fields

| Field | Meaning |
|-------|---------|
| `position` | `top` / `bottom` / `left` / `right` |
| `height` / `width` | Bar thickness on the long / short axes |
| `margin_top` / `margin_h` | Gap from the anchored edge / along the edge |
| `full_width` | Legacy full-edge stretch (`length_percent` preferred) |
| `length_percent` | Along-edge length 40–100% (centered; 100 = full edge) |
| `opacity` | Bar background opacity (`< 1` = see-through) |
| `menu_opacity` | App launcher panel opacity |
| `blur` / `blur_radius` | Compositor backdrop blur behind the bar (frost follows the pill’s rounded ends; not a sharp square) |
| `ambient_tint` | Wallpaper-sampled lift on Control Center / Notification Center frost (Settings → Edge bar; default on) |
| `bar_fill` | Pill fill: theme / solid / gradient + `gradient_direction` |
| `auto_hide` / `auto_hide_peek_px` | Auto-hide to a peek strip; bar **overlays** windows (no maximize reflow on show/hide). Move to the peek edge to open; top-bar title controls use the band just below the peek |
| `window_gap_px` | Padding around maximized / edge-snapped windows (0–10) |
| `displays` | Show the bar on all displays or the primary only |
| `workspace_mode` | Workspaces independent per display, or linked across displays |
| `default_layout` | Default workspace layout: grid or scrolling (live global switch) |
| `titlebar_opacity` | Window titlebar background opacity |
| `titlebar_pill_border` / `window_border` / `bar_border` | Border style (accent gradient / solid / custom gradient + width) |
| `widgets` | Ordered list of bar widgets |
| `taskbar_pinned` | Apps pinned to the dock |

Prefer the Settings app for most of these — it writes the same files and applies
changes live.

---

## 11. Troubleshooting

| Symptom | Try |
|---------|-----|
| Settings window shows desktop wallpaper through the body, or scrolling hitchs | Rebuild/restart Settings — page chrome is opaque; see [`CHANGELOG.md`](../CHANGELOG.md) 2026-07-26. Modal password/widget sheets intentionally stay transparent outside the rounded card. |
| Settings scroll locks for seconds on Windows / Display (GTK 4.22, hybrid NVIDIA) | Reopen Settings after a rebuild (2026-09-19): Settings defaults to Cairo GSK; Display IPC is async. Override renderer with `METIS_SETTINGS_GSK_RENDERER=gl` only for testing |
| Settings window closes but `metis-settings` still runs | Rebuild/reinstall Settings (2026-09-19 quit-on-close). Closing the window should exit the process; confirm with `pgrep metis-settings`. Category sheet **X** only returns to Home |
| Terminal floods with Gtk theme parser warnings when Settings opens | Harmless: Settings loads the shared shell stylesheet, which uses some CSS GTK’s engine skips (`max-width`, `color-mix`, etc.). UI still works |
| Background picker feels sluggish with many system wallpapers | Use the page controls / filters (2026-09-19); thumbs load async and cache. Prefer **Metis** or **Your pictures** if you do not need distro images |
| Wallpaper flashes black / takes seconds before the fade when changing Background | Rebuild/reinstall compositor + Settings (2026-09-19): soft hold + crossfade; RGBA cache under `~/.cache/metis/wallpaper-rgba/`. Prefer a release build. First browse of a page warms the cache |
| Bottom edge bar freezes while Settings (or another maximized window) is open | Rebuild/reinstall compositor (2026-09-19): maximized reclamp no longer storms configures from CSD shadow bbox overflow |
| Edge bar ignores clicks after moving it to the bottom, left, or right | Rebuild/reinstall the compositor and restart the session. A large floating window was mistaken for a screenshot picker and grabbed pointer/focus. Confirm `~/.local/state/metis/logs/session-latest.log` is not flooding `capture overlay registered` |
| Windows sit under a left/right edge bar | Rebuild/reinstall the compositor and restart the session. Near-screen-sized Wayland windows were snapped to the whole output as if borderless fullscreen; that now applies only to X11/game-rule windows. With auto-hide on, the bar overlays by design |
| Settings closes when switching pages (often after changing light/dark) | Rebuild/reinstall Settings. Closing the pop-down sheet re-entered its own state while GTK was still delivering signals |
| Missing layer-shell | Install `libgtk4-layer-shell-dev` (Ubuntu 26.04) or `gtk4-layer-shell` (Arch); Metis needs ≥ 1.3 |
| Maximized title controls unusable (top auto-hide bar) | Move the pointer just **below** the thin peek strip to reveal the titlebar; the absolute screen edge opens the edge bar instead |
| Bar or popovers don't appear | Confirm a Wayland session (`echo $WAYLAND_DISPLAY`) and that `libgtk4-layer-shell` is installed |
| Electron app (e.g. Claude Desktop) opens then immediately closes | Metis launches Electron/Chromium apps on native Wayland by default (`ELECTRON_OZONE_PLATFORM_HINT=auto`, and `CLAUDE_USE_WAYLAND=1` for Claude), which is stable; their XWayland path can quit on launch. Re-login after `./run-metis.sh --install-session` so the session env applies. To force XWayland for one app, launch it with `ELECTRON_OZONE_PLATFORM_HINT=x11` (or `CLAUDE_USE_WAYLAND=0`) |
| GitHub Desktop / Electron takes minutes to open (every launch) | Exited app processes were left as zombies under the compositor; Chromium ProcessSingleton then blocks notifying that PID. Fixed by reaping all clients each tick — rebuild/reinstall the compositor session. Until then, log out of Metis (or restart the session) to clear zombies (`ps -ef \| grep defunct`) |
| GitHub Desktop / Electron logs `Failed to read color-scheme` (`dark_mode_manager_linux.cc`) | Rebuild/restart `metis-portal` (session reinstall). Confirm the portal returns uint32: `busctl --user call org.freedesktop.portal.Desktop /org/freedesktop/portal/desktop org.freedesktop.portal.Settings Read ss org.freedesktop.appearance color-scheme` should print `v v u …` (not `i`). See [`CHANGELOG.md`](../CHANGELOG.md) 2026-07-25 |
| Apps slow to open / black screen on login | Ensure portal files are installed (`./run-metis.sh --install-session` or rebuild with `--session`); see [`CHANGELOG.md`](../CHANGELOG.md) 2026-06-28 |
| Screenshot / Flameshot fails | Re-login after `./run-metis.sh --install-session`; run `metis-portal --capture-test /tmp/test.png` to isolate portal vs app issues; grant the first-time portal permission |
| Flatpak app won't start / no Wayland | Install `flatpak` + portal packages; ensure app has `socket=wayland` (`flatpak info --show-permissions …`) |
| Flatpak app missing from the launcher | Metis adds the Flatpak `exports/share` dirs to `XDG_DATA_DIRS` at session start — re-run `./run-metis.sh --install-session` and log out/in if you installed the session before 2026-07-03. Verify with `echo $XDG_DATA_DIRS \| tr ':' '\n' \| grep flatpak` inside the session |
| Flatpak game: no controller | `flatpak override --user --device=all <app-id>`; confirm user is in `input` group |
| Steam / Proton game black screen or wrong GPU | Install 32-bit Vulkan (`i386` + `mesa-vulkan-drivers:i386`). Metis auto-forwards its render GPU to clients and auto-offloads game/Steam launches to a discrete GPU when present (`METIS_GAME_GPU` = igpu, dgpu, or off). Per-game, override with `DRI_PRIME=1 %command%` / `prime-run %command%` (or NVIDIA offload vars). Session-wide, set `METIS_DRM_DEVICE=/dev/dri/cardN`; disable fullscreen optimizations per-game. If a title opens then dies in a few seconds under **Isolated X11**, try Settings → Gaming → turn **Isolated X11** off and restart Steam; capture `PROTON_LOG=1 %command%` → `~/steam-<appid>.log` |
| Proton game flashes a small black box then quits (Cyberpunk / RED Engine) | Rebuild/reinstall the compositor: Metis no longer restores a shared `steam_app_*` size or resizes Proton windows on first map (REDlauncher and the game share one WM_CLASS). Keep **Isolated X11** off. Then in Settings → Gaming → **Game fixes**, use the suggested **Cyberpunk 2077 / RED Engine** fix and add the Metis launch option (Copy, or Apply to Steam with Steam closed). For a log, put `PROTON_LOG=1` before the wrapper in Launch Options → `~/steam-1091500.log`. A Gamescope profile for 1091500 (`-f`) also helps if gamescope is installed. |
| Store launcher grey full-desk cover (REDlauncher, etc.) | Metis no longer auto-fullscreens embedded store UIs that share `steam_app_*`. Rebuild/restart the session after that fix. The real game window may still need the GPU / Isolated X11 steps above if it exits immediately |
| Game window borderless and clipped off-screen | Rebuild/reinstall compositor (2026-08-08 placement fix). Prefer exclusive fullscreen in-game, or `Super`+`Shift`+`F`. Adjust `game-rules.json` if a title should not auto-fullscreen |
| Steam splash expands/shrinks and never loads | Fixed 2026-08-08: launcher windows are excluded from game borderless re-placement. Rebuild/reinstall and restart the Metis session; `pkill steam` if a stuck client remains |
| Proton game: keys dead but mouse works | Re-login after `./run-metis.sh --install-session` (2026-07-04 XWayland keyboard-focus fix). Click the game window so it holds focus; confirm Steam is not popping over the game (focus-stealing prevention is in place) |
| Proton game: menu clicks open wrong item / only Settings | Prefer unlocking the pointer for menus (Esc / game UI). Locked clicks stay at the lock anchor (Mutter/KWin); hint remapping was removed 2026-07-19 because it broke mouse-look. Filter logs with `rg 'game-pointer' ~/.local/state/metis/logs/session-latest.log` |
| Proton game: cursor jumps on left/right click while aiming | Fixed 2026-07-19: re-arm inactive locks; do not remap locked clicks through `cursor_position_hint`. Rebuild/reinstall compositor and re-login. Verify `is_locked=true` on fire and no `click remapped` lines in session logs |
| Proton game: mouse-look stops at window/screen edges | Use exclusive fullscreen so XWayland can keep a lock; windowed absolute cursor clamps at edges when unlocked |
| Steam tray Quit / Exit does nothing | Fixed 2026-07-04 (dbusmenu label re-resolve). Rebuild shell and reinstall session |
| Steam overlay (Shift+Tab) missing | Click the game window so it holds focus (Metis is click-to-focus, no focus-follows-mouse). Most reliable on XWayland/Proton titles; some native-Wayland games draw the overlay differently |
| Big Picture button missing from menu | The rail shows it only when Steam is installed — native `steam` on `PATH` or the `com.valvesoftware.Steam` Flatpak. Install Steam and reopen the menu |
| Session sleeps during game | The idle-inhibit portal is implemented — video players, games, and browsers that request `org.freedesktop.ScreenSaver`/`PowerManagement.Inhibit` (or the Wayland idle-inhibit protocol) suspend blanking automatically. If something still sleeps, that app isn't requesting an inhibit; extend the timeout in Settings → Power, or confirm the inhibit reached the compositor |
| gdbus request path "does not exist" | Portal request objects are ephemeral — trigger a fresh `Screenshot` call; use `gdbus monitor --session --dest org.freedesktop.portal.Desktop` *before* the call to see the `Response` signal |
| Bluetooth shows stale battery | Many devices only refresh over BT on reconnect; install **Solaar** for Logitech charging state, or use a Unifying/Bolt receiver |
| Session won't start / behaves oddly | `./run-metis.sh --stop` then `./run-metis.sh --build --session` |
| Compositor crashed but I'm still logged in with empty/wrong apps | Expected for M1 crash recovery — apps relaunch best-effort. Disable under Settings → Startup → Restore windows after crash, or check `~/.local/state/metis/logs/session-latest.log`. Three rapid crashes return to the greeter |
| Theme looks wrong | Delete `~/.config/metis/themes/*.json` and restart to regenerate stock tokens (this resets custom accents), or use **Settings → System → Reset** |
| Want factory defaults | **Settings → System → Reset** (backup first); then log out and sign back in |
| Verify the shell is reachable | `./run-metis.sh --verify` |
| Compare compositor vs shell grid | `./run-metis.sh --verify-grid` |
| Remote desktop toggle greyed out | Ensure `metis-rdp-host` is installed (`run-metis.sh --install-session`); set a password on **Settings → Remote access** before enabling |
| LAN firewall not applied / Retry times out | Install `nftables` (or active `ufw`); ensure `metis-polkit-agent` is running (`ps` / session logs); use **Retry firewall apply** under Security, or `pkexec metis-remote firewall apply`. On polkit 127+, confirm `systemctl is-active polkit-agent-helper.socket` |
| PolicyKit password dialog missing / auth fails | Confirm `metis-polkit-agent` is running; kill competing GNOME/KDE agents if register fails. Helper path: socket `/run/polkit/agent-helper.socket` or setuid `polkit-agent-helper-1`. Auth is a top-center layer-shell overlay — it should sit above the updater and other apps |
| Settings says updates available but updater / bar icon empty | Rebuild/reinstall shell + settings (shared `updates-snapshot.json`). Use **Check now**, then **Open updater**; the badge should match |
| Update all seems to reset / toast reappears mid-install | Fixed 2026-10-31: background soft checks no longer race Install (PackageKit lock + UI rebuild). Rebuild/reinstall the shell. Prefer waiting for the polkit prompt if authentication is required |
| Update install stops on a config-file prompt | The updater should offer **Keep my version** / **Use package version**. If packages were left half-configured from an older build: `sudo DEBIAN_FRONTEND=noninteractive apt-get -y -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold --fix-broken install` |
| User list shows default icon instead of DE picture | Metis reads `~/.face`, `~/.face.icon`, then `/var/lib/AccountsService/icons/<username>`. Set a picture in Settings → Users or ensure the AccountsService icon exists and is world-readable |
| RDP connects but screen is black | Confirm you are on a DRM session (not nested dev); unlock if the session is locked; check `metis-remote status` and PipeWire/portal stack |
| Enabling Metis Remote blanks the session / kicks you out | Fixed 2026-10-02: all FFmpeg / VAAPI / NVENC code now runs in a separate `metis-encode-probe worker` process, so a driver crash restarts the encoder instead of the desktop; nothing is captured or encoded until a client authenticates; export buffers are **LINEAR-only**; default codec is H.264. Log out, then reinstall from a TTY or another session (`./metis-shell/run-metis.sh --install-session` — installs `metis-encode-probe` next to the compositor). If Settings shows "turned off automatically", the crash guard caught an unclean session end — re-enable to retry. If video stays black, check logs for `encode worker` / `encoder open failed` — the desktop stays up |
| Changing Metis Remote bitrate freezes the remote session | Rebuild/reinstall compositor + Settings (2026-10-22): encode prefs apply live without restarting Quinn. Wait ~½ s after spinning the bitrate control |
| Metis Remote cursor is snappy but windows take seconds to disappear | Rebuild/reinstall compositor + `metis-rudp-host` (2026-10-22): video outbox is latest-wins; large damage no longer forces a stalling IDR. Cursor is drawn in Viewer, so it can look ahead of a lagged encode path — raise Stream quality to High/Performance or use VAAPI/NVENC |
| Want games / CAD / Blender quality over Metis Remote | Host Settings → Metis Remote → **Stream quality → Performance**, or change **Quality** on the Viewer connection bar mid-session |
| Login shows wallpaper for ~25s before the edge bar | Fixed 2026-10-01: leftover greeter/`xdg-desktop-portal` on the bus made `gtk::init()` wait the Settings portal timeout. Metis now replaces stale portal daemons at session start and spawns the shell with `GDK_DEBUG=no-portals`. Rebuild/reinstall and re-login. Check logs for `gtk::init() was slow` / `replacing leftover portal daemon` |
| `metis-remote` not found | Package may be missing — `dpkg -l metis-desktop` and reinstall with `sudo apt install ./metis-desktop_*.deb`. Dev trees: `./run-metis.sh --install-session` |
| Metis Viewer: `cliprdr_… failed` / instant disconnect | Update Viewer (clipboard channel disabled in spawn). **Do not RDP into the same session from itself** — connect from another machine (e.g. the KVM host → guest IP) |
| `.deb` upgrade removed Metis / left nothing installed | Use `sudo apt install ./metis-desktop_….deb` from a terminal after logging out of Metis — not Ubuntu Software / App Center. Then `sudo apt-get install -f` if needed. See [`PACKAGING.md`](PACKAGING.md) |
| `apt upgrade` replaced Metis with a tiny “graph partitioning” package | Name collision: Ubuntu’s `metis` ≠ Metis desktop. Remove it (`sudo apt remove metis`) and install `metis-desktop_*.deb`. Fixed by renaming the package |
| From-source install on Ubuntu/Arch | Use repo-root `./install.sh` (or `./install.sh --pkg` for a real package; see [`PACKAGING.md`](PACKAGING.md)). Debian is not supported |

Logs are written to `~/.local/state/metis/logs/` (`latest.log` points at the most
recent run).

---

Questions, roadmap, and recent changes: see
[`../metis-os-workspace/TODO.md`](../metis-os-workspace/TODO.md) and
[`../CHANGELOG.md`](../CHANGELOG.md).
