# Metis on Arch Linux — install and VM testing

This guide covers installing Metis on Arch with a real pacman package, and
testing it in a QEMU/KVM virtual machine before you try it on real hardware.
Platform policy: [`decisions/platform-floor.md`](decisions/platform-floor.md).

## 1. Install on Arch

Pick one. All three install the same `metis-desktop` pacman package to `/usr`,
and `sudo pacman -R metis-desktop` removes it cleanly.

```bash
# A) Release asset (no compile)
sudo pacman -U ./metis-desktop-VERSION-1-x86_64.pkg.tar.zst

# B) From a clone (builds your working tree, including local changes)
sudo pacman -S --needed git base-devel
git clone https://github.com/digitalexpl0it/Metis.git && cd Metis
./install.sh --pkg

# C) Latest master (AUR-style -git package)
cd Metis/metis-os-workspace/packaging/arch/metis-desktop-git && makepkg -si
```

### pacman provider prompts

Some dependencies can be satisfied by several packages, so pacman asks which one
to install. Pick these:

| Prompt | Pick | Why |
| --- | --- | --- |
| `There are 128 providers available for tessdata` | `tesseract-data-eng` | English OCR data for screenshot text and File search. Add other languages later with `tesseract-data-<lang>` |
| `There are 2 providers available for jack` | `pipewire-jack` | Metis audio runs on PipeWire; `jack2` is a separate JACK server that conflicts with it |

Prompt numbers can change as the Arch repos change, so pick by package name.
To skip the prompts, install the choices first:

```bash
sudo pacman -S --needed --asdeps tesseract-data-eng pipewire-jack
sudo pacman -U ./metis-desktop-VERSION-1-x86_64.pkg.tar.zst
```

Then enable a display manager if you don't have one yet (for example
`sudo pacman -S gdm && sudo systemctl enable --now gdm`, or `sddm`), log out,
and pick **Metis**.

GPU video encode for Metis Remote is optional. Install the driver for your GPU:

| GPU | Package |
| --- | --- |
| Intel (Gen 9+) | `intel-media-driver` |
| AMD | `libva-mesa-driver` |
| NVIDIA | `nvidia-utils` (proprietary driver; NVENC) |

`hwdata` adds GPU names to **Settings → Metis Remote → Encode GPU**.

## 2. Testing in a VM (QEMU/KVM + virt-manager)

The Metis compositor renders with OpenGL ES through GBM/EGL. It has no software
renderer, so **the VM needs a 3D-accelerated virtual GPU**: virtio-gpu with
virgl. Without 3D you will get a black screen or a fall back to the greeter.

### Host setup (once)

```bash
# Arch host
sudo pacman -S --needed qemu-full virt-manager libvirt dnsmasq
# Ubuntu host
sudo apt install qemu-system-x86 virt-manager libvirt-daemon-system
sudo usermod -aG libvirt "$USER"   # log out/in afterwards
sudo systemctl enable --now libvirtd
```

### Create the VM

1. Download the Arch ISO from <https://archlinux.org/download/>.
2. In virt-manager choose **New VM → Local install media**, pick the ISO, and give
   it **4+ vCPUs, 8 GB RAM, 40 GB disk** (building Metis inside the VM needs the
   RAM and disk).
3. Tick **Customize configuration before install**, then set:
   - **Overview → Firmware:** UEFI.
   - **Video:** Model **Virtio**, tick **3D acceleration**.
   - **Display Spice:** Listen type **None**, tick **OpenGL**, and pick your host
     GPU in the render-node list.
   - **Remove the Tablet device**. Metis handles absolute pointer devices, but a
     relative mouse (the default PS/2 / USB mouse) is closer to real hardware.
     Keep the tablet if you prefer seamless pointer capture.
4. Install Arch as usual (`archinstall` is fine). Choose a desktop profile with a
   display manager (GNOME or KDE gives you a host desktop for nested testing too),
   **PipeWire** audio, and **NetworkManager**.

Command-line equivalent (no libvirt):

```bash
qemu-system-x86_64 -enable-kvm -machine q35 -cpu host -smp 4 -m 8G \
  -bios /usr/share/edk2/x64/OVMF.4m.fd \
  -device virtio-vga-gl -display gtk,gl=on \
  -device virtio-net,netdev=n0 -netdev user,id=n0,hostfwd=tcp::2222-:22 \
  -drive file=arch.qcow2,if=virtio -cdrom archlinux-x86_64.iso
```

(On Ubuntu hosts the firmware lives at `/usr/share/OVMF/OVMF_CODE_4M.fd`.)

### Check the guest GPU before installing Metis

```bash
sudo pacman -S --needed mesa-utils
eglinfo -B | grep -E 'OpenGL ES profile (vendor|renderer)'
# Expect: "virgl" — not "llvmpipe". llvmpipe means 3D acceleration is off.
ls /dev/dri/   # card0 (or card1) + renderD128
```

### Install and run Metis in the guest

```bash
sudo pacman -S --needed git base-devel
git clone https://github.com/digitalexpl0it/Metis.git && cd Metis
./install.sh --pkg --yes
```

There are two ways to test it:

- **Full session (DRM/KMS):** log out, pick **Metis** at the greeter. This
  exercises the real path: seat, KMS, input, lock screen and PAM.
- **Nested (winit) inside the guest's GNOME/KDE:** this is safer while iterating.

  ```bash
  cd Metis/metis-os-workspace/metis-shell
  ./run-metis.sh --build --session
  ```

Logs: `~/.local/state/metis/logs/session-latest.log` (full DRM session) and
`journalctl --user -b | grep -i metis`.

Expected in a VM, not bugs:

- **No window animations (maximize wobble, minimize genie).** The default
  **Auto** graphics profile detects the VM and switches to compatibility mode.
  To test animations, set **Settings → Displays → Graphics** to **Normal**.
- **"Unlock Metis keyring" after a nested session.** A greetd sign-in unlocks
  the Metis vault with no extra prompt. A nested `run-metis.sh` session started
  without the login screen may still ask once for your account password.
  Choose **Later** to skip; apps that need a secret ask again.
- **Log in as your normal user, not root.** Running `metis-session` as root
  from a TTY has no proper user session bus, so the keyring can't start and
  apps such as the Viewer can fail to open.

### Greeter (preview)

`metis-greeter` is the Metis login screen for
[greetd](https://sr.ht/~kennylevinsen/greetd/), hosted by the `cage` kiosk
compositor. Packages install `/usr/bin/metis-greeter`. Local password login is
the default; Okta / OpenID Connect is opt-in (see
[`decisions/enterprise-login.md`](decisions/enterprise-login.md)).
**Only try a display-manager switch in a VM, and take a snapshot first**: a
broken greeter means no graphical login.

1. Snapshot the VM (virt-manager → **Snapshots** → **+**).
2. Install the Metis package (it ships `metis-greeter`), then greetd and cage
   if they are not already present:

   ```bash
   sudo pacman -U ./metis-desktop-VERSION-1-x86_64.pkg.tar.zst
   sudo pacman -S --needed greetd cage webkitgtk-6.0
   ```

   A from-source tree can still build the greeter with
   `cargo build --release -p metis-greeter` and install it to
   `/usr/local/bin/metis-greeter`. Also install
   `libmetis-greeter-input.so` (`scripts/build-greeter-input.sh`) and
   `/etc/profile.d/metis-greeter-input.sh` so touchpad taps click.
   `login-screen setup` adds the helper to the greetd command; the profile
   snippet loads it on the next login screen even if greetd is still
   running the command it read at startup.
3. Preview it from a TTY first (Ctrl+Alt+F3, log in). Demo mode doesn't
   talk to greetd: any user with the password `demo` "signs in", which just
   exits the greeter (and cage), so nothing is started:

   ```bash
   cage -s -- metis-greeter --demo

   The preview is a window on the current desktop, so it can be shorter than
   the real login screen. The clock stays above the login card either way.
   Top-right Network and Bluetooth menus talk to NetworkManager and BlueZ.
   Suspend, Restart, and Power off use logind.
   ```

4. Point greetd at it and swap display managers. Easiest: Settings →
   Sign-in & Identity → **Metis login screen** (**Set up…**, then the switch),
   or `sudo metis-authctl login-screen setup && sudo metis-authctl
   login-screen on`. By hand:

   ```bash
   sudo install -Dm644 /usr/share/metis/greetd/config.toml.example /etc/greetd/config.toml
   sudo systemctl disable sddm
   sudo systemctl enable greetd
   sudo reboot
   ```

   Optional `/etc/metis/greeter.json`:

   ```json
   {
     "default_session": "metis-session",
     "last_user": "alice",
     "theme": "dark",
     "background": "picture",
     "wallpaper": "/var/lib/metis/greeter/wallpaper.png"
   }
   ```

   `default_session` is the command or session id selected when the login
   screen first appears (`metis-session` or `metis`). `background` is
   `default` (bundled Metis wallpaper), `wallpaper` (a snapshot
   of the desktop background), `picture`, `solid`, or `gradient`. A legacy file
   that only sets `wallpaper` is treated as a picture. Settings → Background →
   **Login screen** writes this through `metis-authctl greeter-background`;
   pictures are copied to `/var/lib/metis/greeter` because the greeter user
   cannot read home directories. `/var/lib/metis` is `0755` so that user can
   open the copy; `/var/lib/metis/auth` stays `0700`. Missing `background` and
   `wallpaper` keeps the bundled wallpaper from `/usr/share/metis/wallpapers`.
5. Pick your user, choose a **Session** if more than one desktop is
   installed, type your password, **Sign in**. Organisation sign-in (Okta
   and other IdPs) is offered for a Metis session; another desktop uses
   the local password. The greeter fades to
   black, the console stays black, and greetd starts the selected session
   (`metis-session` by default). A wrong password shows an error and lets
   you retry. After password or Okta
   sign-in, Metis unlocks its keyring with no extra password prompt and
   Chrome can read saved site logins that were imported from a previous
   GNOME keyring. A package update refreshes `/etc/pam.d/metis-greeter` when
   that stack is still managed by `metis-authctl`. Sign out and back in after
   the install.

**Logs:** `journalctl -b -u greetd` (greetd) and `journalctl -b -t metis-greeter`
(cage and the greeter). `login-screen setup` starts the greeter through
`systemd-cat`, so those logs stay off the VT. A crash can still show up as
`greeter exited without creating a session`; check `/var/crash/` for a `cage`
dump. Ubuntu 26.04 ships cage 0.2.1, which aborts if the greeter asks for
fullscreen before the window is mapped — Metis requests fullscreen after map
so that cage stays up. GTK 4.22 draws named cursors through the
`wp_cursor_shape_v1` protocol, and cage 0.2.1 does not support it, so GTK
falls back to a builtin pointer that renders larger than the desktop cursor.
The greeter loads Adwaita cursors itself at 24 px, including the user-list
popover and the Okta page. The page cursor is hidden so only that pointer
is drawn. The login card shows each user’s desktop picture as a small circle
above the hostname (`~/.face`, `~/.face.icon`, or
`/var/lib/AccountsService/icons/<username>` when the home directory is not
readable by the greeter). The greetd command still
sets `XCURSOR_SIZE=24` and a software cursor, and copies the system keyboard
layout into `XKB_DEFAULT_*` so cage types the same layout as the desktop.
A package update refreshes the greetd command on a machine that already
starts `metis-greeter`. Sign out so the next login uses the new greeter.

**Rollback:** switch to a TTY (Ctrl+Alt+F3), log in, then
`sudo metis-authctl login-screen off && sudo reboot` (if you switched with
Settings / `metis-authctl`), or by hand:

```bash
sudo systemctl disable greetd
sudo systemctl enable sddm
sudo reboot
```

If no TTY works, revert the VM snapshot.

### What a VM can't test

| Area | In a virtio-gpu VM | Test on hardware |
| --- | --- | --- |
| Compositor, shell, Settings, theming, lock screen, PAM | ✅ | — |
| Multi-monitor | ✅ add a second **Video Virtio** head (or `METIS_VIRTUAL_OUTPUTS=2` nested) | real hotplug, docks |
| Metis Remote | ✅ with **software** H.264 (`libx264`) and AV1 (`libsvtav1`); VAAPI/NVENC aren't exposed through virgl | GPU encode, zero-copy, Encode GPU picker |
| HDR / colour management, VRR, direct scanout | ❌ virtio-gpu has no HDR, VRR or overlay planes | yes |
| Suspend / resume, backlight, battery | limited | yes |
| Gaming (gamescope, GameMode) | limited GL performance | yes |

To reach Metis Remote in the guest from the host, forward the RUDP port with
user-mode networking (`hostfwd=udp::<port>-:<port>`), or use a bridged/NAT
libvirt network and connect to the guest IP. Don't connect the Viewer to the
same session from inside itself.

## 3. Moving to real hardware

1. Same install: `./install.sh --pkg` or the release `.pkg.tar.zst`.
2. Install the VAAPI/NVENC driver from §1, then run
   `metis-encode-probe gpus --force`. It prints JSON with each GPU (render
   node, vendor, name) and which hardware encoders it supports.
3. Keep a TTY login available (Ctrl+Alt+F3) the first time you start the DRM
   session. **Ctrl+Alt+Backspace** ends a Metis session.

## 4. Troubleshooting

| Symptom | Fix |
| --- | --- |
| Black screen / back to greeter in the VM | 3D acceleration is off (`eglinfo` shows llvmpipe). Enable **Virtio + 3D** and **Spice OpenGL** |
| `makepkg` fails resolving `gtk4>=4.22` | Run `sudo pacman -Syu` first; Arch is rolling and partial upgrades are unsupported |
| `error: rust>=1.95 not satisfied` with rustup | rustup provides `rust`; run `rustup update stable`, or `sudo pacman -S rust` |
| Lock screen rejects your password | `/etc/pam.d/metis` must `include system-auth` (shipped by the package; `pacman -Qkk metis-desktop` shows edits) |
| No GPU names in the Encode GPU picker | `sudo pacman -S hwdata` |
| Mixed `/usr/local` and `/usr` installs | Remove the from-source copy (`sudo rm /usr/local/bin/metis-*` plus `/usr/local/share/wayland-sessions/metis.desktop`) and keep the package |
