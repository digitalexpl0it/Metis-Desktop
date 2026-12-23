# Metis performance audit

Audit date: **2026-10-07** (refresh of 2026-08-02 / 2026-06-28 baselines).
Scope: compositor hot path, shell/bar overhead, portal capture, binary
footprint, and follow-ups.

**Host for this refresh:** x86_64, Ubuntu 26.04, hybrid Intel UHD + NVIDIA
RTX 2070 Max-Q (`METIS_BACKEND=drm`, `/dev/dri/card1`+`card2`), rustc 1.98.1,
12-thread i7-10750H. Session had Cursor IDE open (continuous client damage) —
not an empty-desktop idle.

---

## Executive summary

| Area | Rating | Notes |
|------|--------|-------|
| Idle CPU (compositor) | **OK** | Damage-gated; ~6% of one core over 30 s with Cursor redrawing; NVIDIA util 0% |
| Interactive latency | **Good–OK** | Pointer throttling, partial damage; `state.rs` still ~10.1k lines |
| DRM session | **OK** | Vblank + damage-gated flips; hybrid MultiRenderer Wave A/B/C (2026-10-03) |
| Shell / edge bar | **OK** | D-Bus dirty wakes (NM / BlueZ / UPower); ~200–800 ms adaptive; Pulse still `pactl` |
| Screen capture | **Good** | DRM: dmabuf → PipeWire; MemFd fallback; one-shot portal capture ~0.13 s |
| Gaming / Steam | **Improving** | Fullscreen fast path + scanout trace; `metis-gamingd`; PRIME smoke |
| Install footprint | **Grew** | Four-bin `release` **~54 MiB** (was ~40 MiB Jun); still LTO + strip + `panic=abort` |

Metis remains **past prototype** on compositor fundamentals (no busy loops,
deliberate throttles, async portal warm-up). ScreenCast dmabuf is landed;
hybrid MultiRenderer presents on secondary CRTCs. Remaining gaps: continuous
ScreenCast profiling under OBS/GRD on hybrid NVIDIA (MemFd fallbacks), and
empty-desktop idle once Electron clients are closed.

---

## Compositor — what is already optimized

### Damage-driven rendering

- Global `damaged` flag; winit/DRM skip GL when nothing changed.
- **16 ms heartbeat** caps nested dev at ~60 fps and avoids unbounded
  `RedrawRequested` loops (`winit.rs`).
- **`OutputDamageTracker`** for partial repaints.
- DRM: `drm_dispatch_damage()` only flips outputs with `pending && !queued`.

### Input & housekeeping throttles

- **Pointer motion** forwarded at most ~48 ms / 3 px unless grab or bar hit
  (`state.rs::should_forward_pointer_motion`) — prevents GTK hover storms.
- **`input.json`** reload throttled to ~1 s.
- **Wallpaper decode** debounced off the render path.
- **Portal stack** started on a detached thread (login no longer blocks 10+ s).
- **Dim-on-battery** samples `/sys/class/power_supply` every **2 s** from the
  16 ms housekeeping tick (`battery_dim::BatteryDimRuntime`) — not every frame.
- **Notification Center** 1 s date/world + 500 ms calendar poll sources are
  armed only while the panel is open (`notification_center` arm/disarm).
- **ScreenCast DmaBuf** success path skips CPU `mmap`→`Vec` copy; MemFd BGRx
  fallback uses row-wise copy + opaque alpha fill.

### Cheap bar blur

- Backdrop blur samples **wallpaper texture under the bar**, not a full
  framebuffer capture (`blur.rs`). Skipped while the bar is auto-hidden.

### Shared logic

- **`metis-grid`** — pure layout/reflow, no I/O in hot path.
- **`metis-protocol`** — JSON IPC for control plane only (windows, workspaces).

### Release profile hardening (current)

Workspace [`Cargo.toml`](../metis-os-workspace/Cargo.toml) `release` profile:

- `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`
- **`panic = "abort"`** and **`overflow-checks = true`** (Phase 15) — applied on
  default `release` and inherited by `release-small`.

---

## Hotspots & risks (priority order)

### P0 — ScreenCast / continuous capture — **landed**

**Status (2026-07-24+):** DRM sessions advertise dmabuf capture constraints.
The compositor renders ScreenCast frames into client GBM buffers (no
`copy_framebuffer` readback). `metis-portal` prefers linux-dmabuf + PipeWire
`SPA_DATA_DmaBuf`, with MemFd BGRx fallback for peers that reject DmaBuf
(e.g. some GRD paths). Nested winit remains SHM-only.

**2026-10-07 sample (this host):** `org.gnome.Mutter.ScreenCast` owned by
`metis-portal`; no OBS/GRD continuous stream active. One-shot
`metis-portal --capture-test $XDG_RUNTIME_DIR/metis/….png` completed in
**~0.13 s** (458 KiB PNG). `perf top`/`perf stat` blocked by
`kernel.perf_event_paranoid=4` — raise to ≤2 for DRM hot-path samples.

**Remaining gap:** multi-plane / non-linear modifiers may still take the MemFd
fallback; profile on hybrid NVIDIA stacks with OBS or gnome-remote-desktop.
DmaBuf-success no longer `to_vec`s the mmap (2026-10-03). Full multi-GPU
(`GpuManager`) validated 2026-07-26; MultiRenderer Wave A/B/C landed 2026-10-03.

**Recommendation:** validate OBS / gnome-remote-desktop under a live DRM
session; watch portal logs for `dmabuf` vs MemFd negotiation.

### P1 — Hybrid cross-GPU transfer / MultiRenderer — **Wave A/B/C 2026-10-03**

**Status:** Hybrid CRTCs present via `hybrid_multi::try_multirenderer_frame`
(`GpuManager::renderer` + `HybridOutputStack`): textured SSD, wallpaper
`ImportMem` cache, bar blur and HDR decode through `HybridTexShaderElement`
(MultiFrame→GlesFrame), and LUT/HDR encode via same-node Multi offscreen +
primary GLES post-pass then single-element present. `cross_gpu::try_transfer_frame`
is **fail-fallback only** (GBM dmabuf preferred; ExportMem/ImportMem still
available). `CrossGpuStats` counts dmabuf / ExportMem / MultiRenderer ok|fail.
**(M6 2026-10-20)** session lock skips Multi (no `multi_fail` churn); Multi→transfer
and transfer→local emit rate-limited `warn`s with stats snapshots.

#### Known hybrid limits

| Path | Behaviour |
|------|-----------|
| Primary | `hybrid_multi` MultiRenderer (SSD, blur, HDR decode, LUT/HDR encode) |
| Fail-fallback | `cross_gpu` full-frame transfer (GBM dmabuf preferred; else ExportMem/ImportMem CPU readback) |
| Hard fallback | Local `single_renderer` on the output GPU with **blur off** |
| Session lock | Multi skipped; transfer or local only |
| Context switch | Wallpaper / hybrid ImportMem / decoration GL caches invalidated when the render GPU for an output changes |

Dragging a heavy surface across GPU-bound outputs can invalidate those caches and
cost a frame or two of rebuild; that is expected, not a separate present path.
Triage stutter with `RUST_LOG=metis_compositor=debug` (or the rate-limited
`warn`s) and inspect `CrossGpuStats` (`multi_ok` / `multi_fail` / `dmabuf_ok` /
`export_mem_fallback` / `transfer_fail`).

### P1 — Fullscreen direct scanout (hybrid PRIME)

**Status:** Fullscreen fast path skips wallpaper, blur, night-light, and
compositor cursor when a client is true fullscreen. Per-surface dmabuf feedback
advertises scanout-capable formats. Trace: `scanout_promoted=true`
(`RUST_LOG=metis_compositor=trace`).

**Validation:** `metis-os-workspace/scripts/gaming-prime-smoke.sh` on hybrid hardware.

### P2 — `state.rs` monolith (~5.5k lines after 2026-10-07 split)

`MetisState` still owns IPC, spawn, and output reflow in `state.rs`. Desk/scroll/
workspaces live in `desk.rs`, snap/FS/max/min geometry in `window_geometry.rs`,
X11 map lifecycle in `xwayland.rs` (plus earlier `ipc_dispatch.rs`). Continue
incremental splits when touching remaining areas.

### P3 — Shell bar polling

**File:** `metis-shell/src/services/poll.rs`

Background thread (~200–800 ms adaptive) with D-Bus dirty wakes for
NetworkManager, BlueZ, and UPower; slow fallback ticks when signals are quiet.
After session start a short (~8 s) network burst settles already-associated Wi-Fi
without waiting for a `StateChanged` edge. Wi-Fi list reads use
`nmcli … list --rescan no` (cache only; user refresh still triggers `rescan`).
UPower peripheral batteries are read over zbus (no `upower` CLI). Volume/mic
still use `pactl`. Occasional subprocess I/O remains for `nmcli`,
`bluetoothctl` inventory (and `info` / `solaar` only when %/charging is still
missing).

**Impact:** Low average CPU; not on compositor thread. **2026-10-07 DRM sample
(30 s):** edge bar ~0.8% of one core, desktop-widgets ~1.1%, portal ~0.1%.

### P4 — Default Cairo shell renderer

Session default: `METIS_SHELL_GSK_RENDERER=cairo` — **software GTK** for
reliability on fresh DRM sessions.

**Opt-in GPU GSK:** set `METIS_SHELL_GSK_RENDERER=gl` in the session environment
(or Flatpak override for GTK apps) when Mesa/NVIDIA drivers are stable. Games are
unaffected either way.

**Settings:** `metis-settings` defaults to `GSK_RENDERER=cairo` as well (2026-09-19)
to avoid multi-second scroll stalls on GTK 4.22 / hybrid NVIDIA. Override with
`METIS_SETTINGS_GSK_RENDERER=gl` (or `vulkan`) for experiments. The compositor
passes the same default when spawning Settings. Closing the Settings window
hard-exits the process (2026-09-19) so unique-instance + page poll timers cannot
leave a background `metis-settings`. Pages are built on first navigate (not all
at open); Display/Background `ListOutputs` and theme `gsettings` sync stay off
the GTK open path so a slow compositor cannot freeze Home.

**Wallpaper apply:** Background changes soft-hold the previous GPU texture and
crossfade (~280 ms). Decoded full RGBA is cached under
`~/.cache/metis/wallpaper-rgba/` (warmed while Settings loads thumbs) so repeat
clicks skip multi‑MB PNG decode. Cover-crop crops to aspect before resize.
Prefer a **release** compositor for first-time applies of large system
wallpapers — debug builds decode far slower even with `profile.dev.package.image`
at `opt-level = 3`.

### P5 — Dependency feature bloat

| Crate | Issue | Action taken |
|-------|--------|--------------|
| `metis-shell` | `tokio` `full` | Trimmed to `rt`, `rt-multi-thread`, `macros`, `time`, `sync` |
| `metis-compositor` | Smithay `renderer_multi` | Needed for multi-GPU; keep |
| `metis-shell` | `rusqlite bundled` | Acceptable for calendar cache |

---

## Binary footprint

Measured **2026-10-07** (`cargo build --release` / `--profile release-small`,
`-p metis-compositor -p metis-shell -p metis-portal -p metis-settings`, x86_64).
Sizes are stripped on-disk (`stat` bytes → MiB = ÷1024²).

| Binary | Jun 2026 `release` | **Oct 2026 `release`** | **Oct 2026 `release-small`** |
|--------|--------------------|------------------------|------------------------------|
| metis-compositor | 11 MiB | **17.3 MiB** | 17.7 MiB |
| metis-shell | 15 MiB | **18.8 MiB** | **13.5 MiB** |
| metis-portal | 5.7 MiB | **6.1 MiB** | **3.8 MiB** |
| metis-settings | 8.6 MiB | **11.4 MiB** | **7.8 MiB** |
| **Four-bin total** | **~40 MiB** | **~53.6 MiB** (+34%) | **~42.9 MiB** |

Growth vs June is expected (RUDP/encode path in the compositor, MultiRenderer /
HDR, secrets, richer shell). Compositor is slightly **larger** under
`release-small` because that profile keeps `metis-compositor` at `opt-level=3`
while using fat LTO — size wins land on shell/portal/settings.

Optional session binaries (also `release`, not in the four-bin total):
`metis-secretsd` 4.2, `metis-polkit-agent` 4.2, `metis-gamingd` 2.2,
`metis-screenshot` 2.8, `metis-viewer` 7.9, `metis-rdp-host` 4.7,
`metis-remote` 2.0 MiB.

### Build profiles (`metis-os-workspace/Cargo.toml`)

| Profile | Use | Settings |
|---------|-----|----------|
| **`release`** (default) | `./run-metis.sh --release`, `--install-session` | `opt-level=3`, `lto=thin`, `codegen-units=1`, `strip=symbols`, **`panic=abort`**, overflow-checks |
| **`release-small`** | `./run-metis.sh --release-small --install-session` | `opt-level=s`, `lto=fat`, strip; **compositor stays `opt-level=3`** |

```bash
cd metis-os-workspace
cargo build --release -p metis-compositor -p metis-shell -p metis-portal -p metis-settings
cargo build --profile release-small -p metis-compositor -p metis-shell -p metis-portal -p metis-settings
ls -lh target/release/metis-{compositor,shell,portal,settings}
ls -lh target/release-small/metis-{compositor,shell,portal,settings}
```

Further size wins (optional):

- Split calendar/SNI into optional features on `metis-shell`
- System SQLite instead of `rusqlite/bundled` where distros allow

---

## DRM idle sample (2026-10-07)

Live Metis DRM session (`METIS_BACKEND=drm`), hybrid Intel+NVIDIA, Cursor IDE
open (client damage every frame from Electron).

| Process | ~% of one core (30 s `/proc` utime+stime) | RSS |
|---------|------------------------------------------|-----|
| metis-compositor | **~6.1%** | ~180 MiB |
| metis-shell (bar) | ~0.8% | ~222 MiB |
| metis-shell --desktop-widgets | ~1.1% | ~80 MiB |
| metis-portal | ~0.1% | — |
| NVIDIA GPU util | **0%** | 7 MiB used |

Empty-desktop / no-Electron idle was **not** re-measured this pass; expect
lower compositor % when nothing damages. Continuous ScreenCast + `perf top`
deferred until `perf_event_paranoid` allows and OBS/GRD is available.

### Long-session growth (2026-11-21)

Hybrid Intel + NVIDIA sessions can feel slower after hours. Two mitigations:

1. **NVIDIA `glFenceSync` host leak** — proprietary drivers leave ~16–18 B per
   sync even after `glDeleteSync` (Smithay GLES TextureSync). Metis sets
   `__GL_4718a5=0` from `metis-session` / compositor when `/dev/nvidia*` is
   present (`METIS_NVIDIA_FENCE_WORKAROUND=0` to opt out).
2. **`metis-indexd` under edit/compile churn** — 16 MiB writer heap, 512-deep
   deduped content queue (drops overflow extracts), adaptive watch debounce,
   object-file skips, and extra toolchain excludes. Name search stays warm;
   body extract yields under cargo/npm storms. Pause File search to A/B test.

Soak check: `ps -o etime,rss,pcpu,cmd -C metis-compositor,metis-indexd,metis-shell`

### Metis Remote encode IPC — shared-memory ring (2026-12-22)

Capture dmabufs already reach the encode worker by fd (no pixel copy). The
isolation cost was the **bitstream**: each access unit was copied several
times and framed as JSON on two sockets, and every frame did a blocking
worker round-trip.

| Hop | Before (inline) | Now (ring) |
|-----|-----------------|------------|
| Worker → compositor | packet → blob → socket → recv buffer → per-packet `Vec` | one `memcpy` into the sealed memfd ring; ~200 B descriptor on the socket |
| Compositor → `metis-rudp-host` | `Vec` → JSON frame → socket → host buffer | descriptor only (`EncodedVideoRef`; ring fd sent once via `VideoRing`) |
| Host fan-out | host buffer → `Bytes` | one copy ring → `Bytes` (read-only mapping) |
| Multi-output | outputs encoded one after another | `begin_frame` on every output, then `try_finish` as each worker replies |

The ring is `F_SEAL_FUTURE_WRITE` + shrink/grow/seal once the worker has
mapped it, so the compositor and host can only read it. Records never wrap
(the writer skips to the next lap). A seqlock re-check after the copy detects
records the writer lapped; the host drops that AU and asks for a full frame
(`VideoLost`, counted as **ring overwrites** in the encode status line).
Size: 2 s of bitrate or one raw frame, clamped to 4–32 MiB.

Null-encoder benchmark (no GPU; IPC only, release build):
`cargo test -p metis-encode --release --test worker_smoke -- --ignored bench_ --nocapture`

| AU size | Worker inline p50 / p95 | Worker ring p50 / p95 | In-process p50 / p95 |
|---------|-------------------------|-----------------------|----------------------|
| 100 KB (≈ 1080p60 @ 50–80 Mbps P-frame) | 122 / 149 µs | 34 / 76 µs | 2 / 2 µs |
| 1 MB (keyframe / 4K) | 1098 / 1303 µs | 144 / 182 µs | 21 / 23 µs |

The ring path is within ~0.16 ms p95 of in-process, well inside the 1 ms gate,
so **Performance** now uses the isolated worker like every other preset.
`METIS_RUDP_NATIVE_ENCODE=1` restores in-process encode; `METIS_ENCODE_RING=0`
forces the inline path for A/B tests. A live HUD reading (`ipc` µs, ring
overwrites) on a 1080p60 / 4K60 hardware session is still to be recorded.

### Metis Viewer present path (2026-12-22)

Decode used to run on the GTK main thread, after an 8 ms event poll. Each
stream now has a `metis-viewer-decode` thread; AUs are moved to it (no copy)
and only the newest decoded picture is handed to GTK.

| Step per frame | Before (HW decode) | Now: VAAPI | Now: NVDEC / software |
|----------------|--------------------|------------|-----------------------|
| GPU → CPU download | `av_hwframe_transfer_data` | none (DRM PRIME export) | `av_hwframe_transfer_data` (NVDEC) |
| YUV → RGBA | swscale into a scratch frame | GPU shader in GTK | swscale straight into a pooled buffer |
| Copy into a `Vec` | row copy, new allocation | none | none (buffer pool) |
| Hand-off to GTK | `glib::Bytes::from` (copy) | `GdkDmabufTexture` | `Bytes::from_owned` (no copy) |
| CPU → GPU upload | GTK texture upload | none | GTK texture upload |

At 4K the CPU path moved ~33 MB of RGBA per frame three to four times; VAAPI
now moves none and NVDEC/software one. Previously VAAPI never opened at all
(`h264_vaapi` is an encoder, not a decoder), so Intel/AMD Viewers decoded in
software.

Colour: Metis hosts send BT.601 narrow-range YUV of sRGB pixels and tag every
bitstream with it (CICP 1 / 13 / 6, limited; swscale and `scale_vaapi` are
pinned to that matrix). Older hosts sent the same untagged, so untagged
streams fall back to it. The dmabuf texture carries the tags as a CICP colour
state, and the CPU path builds swscale from them; on Intel VAAPI a GPU
readback of the zero-copy texture is within 2 levels of the software decode
(`cargo test -p metis-viewer -- --ignored present_vaapi --nocapture`). Encoder
tags are checked end to end by `soft_h264_tags_bt601_limited_srgb` and, on
GPUs, `cargo test -p metis-encode -- --ignored hw_color`.

### Metis Remote host encode path (2026-12-22)

Hardware zero-copy never engaged before this change: the DRM_PRIME frames
context was built on the VAAPI / CUDA device, which FFmpeg rejects, so every
hardware encode mapped the XRGB buffer and ran swscale on the CPU. The
compositor now converts to NV12 on the GPU (two shader passes into R8 / GR88
views of one LINEAR buffer) and exports that instead.

| Step per frame | Before (any HW encoder) | NV12 + VAAPI H.264 | NV12 + NVENC / VAAPI HEVC·AV1 | NV12 + software |
|----------------|-------------------------|--------------------|-------------------------------|-----------------|
| RGB → YUV | swscale on the CPU | GPU shader in the compositor | GPU shader | GPU shader |
| CPU read of the frame | full XRGB mmap | none (VA surface import) | NV12 mmap | NV12 mmap |
| Upload to the encoder | `av_hwframe_transfer_data` | none | `av_hwframe_transfer_data` | none (planes deinterleaved by swscale) |

NV12 is 1.5 bytes/pixel against XRGB's 4, so even the one-copy paths move
~62% less data; at 4K that is ~12 MB instead of ~33 MB per frame, with no CPU
colour conversion. Cost on the compositor side is two small draws on the
already-composed frame. Paths are reported live in the encode status
(`zero-copy` / `upload` / `cpu`).

With several GPUs, the host scores each GPU × backend × codec from a cached
probe (`metis-encode-probe gpus`, re-run only after a driver / FFmpeg change)
and prefers zero-copy on the GPU that composes the desktop; picking a
different GPU always means a copy across the bus, so it only wins when the
render GPU can't encode the codec.

Hardware checks (Intel UHD, Comet Lake; `METIS_TEST_RENDER_NODE=/dev/dri/renderD129`):
`cargo test -p metis-compositor -- --ignored gpu_` (conversion within ±1 of
BT.601 limited; NV12 export → `h264_vaapi` zero-copy) and
`cargo test -p metis-encode --test worker_smoke -- --ignored scored_ladder`.

---

## Measurement checklist

Run under a real Metis DRM session when validating changes:

```bash
# Idle CPU (prefer empty desktop; avoid Electron if measuring "near zero")
COMP=$(pgrep -f '/metis-compositor$' | head -1)
# two snapshots of utime+stime over 30s → % of one core = Δjiffies / CLK_TCK / wall * 100
top -p "$COMP"

# Needs kernel.perf_event_paranoid ≤ 2 (often root/sysctl)
perf top -p "$COMP"
perf stat -p "$COMP" -- sleep 10

ls -lh metis-os-workspace/target/{release,release-small}/metis-{compositor,shell,portal,settings}

# One-shot capture path (not continuous ScreenCast)
/usr/bin/time -f '%e sec' metis-portal --capture-test "$XDG_RUNTIME_DIR/metis/t.png"
```

**Hybrid NVIDIA MemFd checklist:** confirm ScreenCast/OBS negotiation logs
`dmabuf` vs MemFd; run `gaming-prime-smoke.sh`; note driver + Flatpak GL version
match.

---

## Recommended roadmap (perf)

1. **ScreenCast** dmabuf + PipeWire — landed; keep validating on DRM / hybrid
   (OBS/GRD continuous stream + `perf` when paranoid allows).
2. **Shell poll** — D-Bus dirty wakes landed 2026-10-07; residual Pulse/`pactl`
   and BlueZ inventory CLI.
3. **Split `state.rs`** when refactoring (maintainability; ~10.1k lines).
4. **Phase 5 colour** — default-on `wp_color_management_v1` blocked on upstream
   wayland-rs ObjectData UAF
   ([wayland-rs#949](https://github.com/Smithay/wayland-rs/issues/949)).

See also [`TODO.md`](../metis-os-workspace/TODO.md) Engineering review backlog /
Phase 16.
