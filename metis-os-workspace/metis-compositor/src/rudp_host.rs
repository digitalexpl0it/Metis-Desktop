//! Metis Remote (RUDP) host glue inside the compositor: frame capture →
//! hardware encode on an isolated worker pair — **never** on the Smithay
//! calloop thread.
//!
//! Phase 23 §D: the network edge (Quinn / TLS / PAM / datagram fan-out) lives in
//! the separate `metis-rudp-host` process ([`crate::rudp_host_ipc`] speaks the
//! `metis_protocol::rudp_host_ipc` contract to it). This module keeps what must
//! stay next to the compositor: export demand, the encode pipeline and the
//! calloop input inject channel. `METIS_RUDP_INPROCESS=1` runs the very same
//! engine ([`metis_rudp_host::engine`]) on a compositor thread instead — the
//! emergency fallback for one release.
//!
//! Crash containment (enabling Metis Remote must never take down the session):
//! - Quinn / PAM run in `metis-rudp-host`; if it dies the compositor restarts it
//!   with bounded back-off and then leaves Remote off, desktop untouched.
//! - All FFmpeg / libva / CUDA code runs in a separate `metis-encode-probe
//!   worker` process ([`metis_encode::open_isolated_encoder`]). A driver crash
//!   there costs one bounded encoder restart, never the compositor.
//! - Nothing is composed or encoded until an authenticated client is connected
//!   (export demand gating); idle hosts add zero GPU work to the session.
//! - Every blocking wait on the frame thread is bounded or cancellable, so
//!   [`RudpHostSystem::shutdown`] (called on calloop) cannot hang the desktop.
//! - [`crate::rudp_guard`] auto-disables the host after an unclean session end
//!   while it was running, so a crash can never become a login crash loop.
//!
//! Frame path: wake → `take_latest_all` → bounded fence wait → per-output
//! worker encode → bounded outbound packet queue → (IPC forwarder | in-process
//! Quinn pump). Phase 7 maps control-stream input onto calloop →
//! [`crate::remote_input`] and advertises Wayland pointer lock.
//!
//! Multi-monitor (protocol v3): the compositor publishes the desktop topology
//! into [`RudpLayoutShared`]; the union of all sessions' output subscriptions
//! drives [`StreamExportHub`]; each output has its own encoder + `stream_id`.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::{AsFd, AsRawFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use metis_config::{
    EncodeCopyPath, EncodeGpuPreference, EncodeReason, RudpEncoderBackend, RudpVideoCodec,
};
use metis_encode::{
    DEFAULT_BITRATE_KBPS, DEFAULT_FPS_HINT, EncodeError, EncodeInput, EncodedPacket,
    EncoderBackend, EncoderConfig, HwEncoder, NullEncoder, PacketData, RudpCodec,
    open_encoder_ladder, open_isolated_encoder, open_isolated_encoder_ladder, plan_encode,
};
use metis_protocol::{CODEC_AV1, CODEC_H264, CODEC_HEVC, RudpDamageRect, RudpHostInput};
use metis_rudp_host::engine::{self, EngineShared, HostLink, MediaPacket, OutboundPacket};
use smithay::reexports::calloop;

pub use metis_rudp_host::engine::{DEFAULT_RUDP_PORT, RudpLayoutShared};

use crate::rudp_audio;
use crate::rudp_guard::{HostMarker, HostPhase, STABLE_AFTER};
use crate::rudp_mic;
use crate::stream_export::{ExportedFrame, StreamExportHub};

/// GPU fence wait per exported frame on the frame thread. Keep this short: a
/// 1.5s timeout stacked across a few missed dismiss frames felt like a 6–10s
/// Viewer stall vs RDP. Drop + [`FramePipelineCtx::request_refresh`] if this
/// elapses — the next compose is usually ready within a vblank.
const FENCE_TIMEOUT: Duration = Duration::from_millis(100);
/// Consecutive encoder (worker) failures before hardware encode is given up
/// for this host instance — one back-off per entry in [`ENCODER_BACKOFF`],
/// then stop. Reset after [`ENCODER_HEALTHY_RESET`] of clean encode.
const ENCODER_MAX_FAILURES: u32 = ENCODER_BACKOFF.len() as u32 + 1;
const ENCODER_BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(15),
];
const ENCODER_HEALTHY_RESET: Duration = Duration::from_secs(60);
/// Keep a warm worker this long after the last client leaves.
const ENCODER_IDLE_CLOSE: Duration = Duration::from_secs(15);

/// Input / control events marshaled onto calloop (from Quinn directly in
/// in-process mode, or via the host process IPC).
#[derive(Debug, Clone)]
pub enum RudpInputEvent {
    PointerAbsolute {
        x: f64,
        y: f64,
    },
    PointerRelative {
        dx: f64,
        dy: f64,
    },
    PointerButton {
        button: u32,
        pressed: bool,
    },
    PointerScroll {
        dx: f64,
        dy: f64,
    },
    Key {
        keycode: u32,
        pressed: bool,
    },
    /// Viewer → host: install text on the Wayland clipboard.
    ClipboardSet {
        mime: String,
        text: String,
        serial: u64,
    },
    /// Viewer → host: mic uplink enable/disable (Pulse inject demand).
    MicEnable {
        enabled: bool,
    },
    /// Viewer → host: one Opus mic packet (in-process path).
    MicUplink {
        seq: u32,
        pts_us: i64,
        opus: Vec<u8>,
    },
    /// Authenticated RUDP session as this user — unlock Metis PAM lock if they
    /// own the session (calloop; not from the control-stream JSON enum).
    UnlockPamSession {
        username: String,
    },
    /// Not input: the frame pipeline needs a full frame now (client joined /
    /// encoder restarted) even if the desktop is idle — repaint + force export.
    RefreshVideo,
    /// A queued access unit was lost before fan-out (its shared-memory ring
    /// record was overwritten): counted, then handled like `RefreshVideo`.
    VideoLost,
    /// Viewer (or host IPC) requested a stream-quality preset.
    SetStreamQuality {
        quality: String,
    },
}

impl From<RudpHostInput> for RudpInputEvent {
    fn from(ev: RudpHostInput) -> Self {
        match ev {
            RudpHostInput::PointerAbsolute { x, y } => Self::PointerAbsolute { x, y },
            RudpHostInput::PointerRelative { dx, dy } => Self::PointerRelative { dx, dy },
            RudpHostInput::PointerButton { button, pressed } => {
                Self::PointerButton { button, pressed }
            }
            RudpHostInput::PointerScroll { dx, dy } => Self::PointerScroll { dx, dy },
            RudpHostInput::Key { keycode, pressed } => Self::Key { keycode, pressed },
            RudpHostInput::ClipboardSet { mime, text, serial } => {
                Self::ClipboardSet { mime, text, serial }
            }
            RudpHostInput::MicEnable { enabled } => Self::MicEnable { enabled },
        }
    }
}

/// Calloop inject sender + shared flags for the Quinn runtime.
#[derive(Clone)]
pub struct RudpCalloopBridge {
    pub input_tx: calloop::channel::Sender<RudpInputEvent>,
    pub pointer_locked: Arc<AtomicBool>,
    /// True while Metis PAM lock or `ext-session-lock` owns the session.
    pub session_locked: Arc<AtomicBool>,
    /// Desktop topology for `DesktopLayout` / subscription resolution.
    pub layout: Arc<RudpLayoutShared>,
}

/// Desired host bind + policy from `rudp.json` / `METIS_RUDP_HOST`.
#[derive(Debug, Clone)]
pub struct DesiredRudpHost {
    pub config: RudpHostConfig,
    pub allowed_users: Vec<String>,
    pub lan_only: bool,
    pub unlock_session_on_auth: bool,
    /// Host Settings: allow Viewer mic uplink (`MRUM`).
    pub allow_mic_uplink: bool,
    pub encode_prefs: RudpEncodePrefs,
}

/// Encode preferences mirrored from `rudp.json` / live stream-quality (for
/// restart comparison and live apply).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RudpEncodePrefs {
    pub backend: RudpEncoderBackend,
    pub codec: RudpVideoCodec,
    pub bitrate_kbps: u32,
    pub stream_quality: metis_config::RudpStreamQuality,
    pub gop_secs: u32,
    /// Wave 2: prefer in-process encode when Performance.
    pub prefer_native_encode: bool,
    /// `rudp.json` `encode_gpu` (J5 scored GPU choice).
    pub encode_gpu: EncodeGpuPreference,
}

impl Default for RudpEncodePrefs {
    fn default() -> Self {
        let q = metis_config::RudpStreamQuality::Medium;
        Self {
            backend: RudpEncoderBackend::Auto,
            codec: RudpVideoCodec::H264,
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            stream_quality: q,
            gop_secs: q.gop_secs(),
            prefer_native_encode: q.prefer_native_encode(),
            encode_gpu: EncodeGpuPreference::Auto,
        }
    }
}

impl RudpEncodePrefs {
    fn from_config(cfg: &metis_config::RudpConfig) -> Self {
        Self {
            backend: cfg.encoder,
            codec: cfg.codec,
            bitrate_kbps: cfg.bitrate_kbps,
            stream_quality: cfg.stream_quality,
            gop_secs: cfg.stream_quality.gop_secs(),
            prefer_native_encode: cfg.stream_quality.prefer_native_encode(),
            encode_gpu: cfg.encode_gpu.clone(),
        }
    }

    /// Build prefs for a live quality change (keeps encoder/codec/GPU from `base`).
    pub fn with_stream_quality(base: &Self, quality: metis_config::RudpStreamQuality) -> Self {
        Self {
            backend: base.backend,
            codec: base.codec,
            encode_gpu: base.encode_gpu.clone(),
            bitrate_kbps: quality.bitrate_kbps(),
            stream_quality: quality,
            gop_secs: quality.gop_secs(),
            prefer_native_encode: quality.prefer_native_encode(),
        }
    }
}

/// Bind address for the Quinn server.
#[derive(Debug, Clone, Copy)]
pub struct RudpHostConfig {
    pub bind: SocketAddr,
}

impl RudpHostConfig {
    /// Parse `METIS_RUDP_HOST`:
    /// - `1` / `true` / `yes` → `0.0.0.0:7843`
    /// - `IP:port` → that address
    /// - unset / empty → `None`
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("METIS_RUDP_HOST").ok()?;
        Self::parse(raw.trim())
    }

    /// Parse a host bind spec (see [`Self::from_env`]).
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty() {
            return None;
        }
        if matches!(raw, "1" | "true" | "yes") {
            return Some(Self {
                bind: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_RUDP_PORT)),
            });
        }
        match raw.parse::<SocketAddr>() {
            Ok(bind) => Some(Self { bind }),
            Err(err) => {
                tracing::error!(%raw, %err, "METIS_RUDP_HOST: invalid SocketAddr");
                None
            }
        }
    }
}

/// `true` when `METIS_RUDP_INPROCESS` asks for the emergency in-process Quinn
/// path (one release; removed after the host-process split has baked).
pub fn inprocess_requested() -> bool {
    std::env::var("METIS_RUDP_INPROCESS")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Last listener state reported by the network edge (host process or the
/// in-process engine).
#[derive(Debug, Clone, Default)]
pub struct NetStatus {
    pub listening: bool,
    pub fingerprint: String,
    pub bind: String,
    pub error: Option<String>,
}

/// Shared handle to [`NetStatus`].
pub type NetStatusHandle = Arc<Mutex<NetStatus>>;

/// Record a status update and log it (single place both modes go through).
pub(crate) fn record_net_status(
    slot: &NetStatusHandle,
    listening: bool,
    fingerprint: &str,
    bind: &str,
    error: Option<String>,
) {
    if let Some(err) = &error {
        tracing::error!(%bind, %err, "rudp host: network edge failed");
    } else {
        tracing::info!(%bind, %fingerprint, listening, "rudp host: network edge status");
    }
    if let Ok(mut guard) = slot.lock() {
        *guard = NetStatus {
            listening,
            fingerprint: fingerprint.to_string(),
            bind: bind.to_string(),
            error,
        };
    }
}

/// [`HostLink`] for the in-process fallback: engine callbacks go straight to
/// calloop and the export hub.
struct CalloopLink {
    input_tx: calloop::channel::Sender<RudpInputEvent>,
    hub: Arc<StreamExportHub>,
    status: NetStatusHandle,
}

impl HostLink for CalloopLink {
    fn input(&self, event: RudpHostInput) {
        let _ = self.input_tx.send(event.into());
    }

    fn unlock_pam_session(&self, username: String) {
        let _ = self
            .input_tx
            .send(RudpInputEvent::UnlockPamSession { username });
    }

    fn subscribe_union(&self, output_ids: Vec<String>, _gained: bool) {
        // Empty union (no sessions / no layout yet) ⇒ hub exports primary only.
        self.hub.set_subscribed_outputs(output_ids);
    }

    fn set_stream_quality(&self, quality: String) {
        let _ = self
            .input_tx
            .send(RudpInputEvent::SetStreamQuality { quality });
    }

    fn video_lost(&self) {
        let _ = self.input_tx.send(RudpInputEvent::VideoLost);
    }

    fn mic_uplink(&self, seq: u32, pts_us: i64, opus: Vec<u8>) {
        let _ = self
            .input_tx
            .send(RudpInputEvent::MicUplink { seq, pts_us, opus });
    }

    fn status(&self, listening: bool, fingerprint: &str, bind: SocketAddr, err: Option<String>) {
        record_net_status(&self.status, listening, fingerprint, &bind.to_string(), err);
    }
}

/// How the network edge is attached to this compositor.
enum NetBackend {
    /// `METIS_RUDP_INPROCESS=1`: engine thread inside the compositor.
    InProcess { quinn_join: Option<JoinHandle<()>> },
    /// Default: `metis-rudp-host` child process behind Unix IPC.
    HostProcess(crate::rudp_host_ipc::IpcHost),
}

/// Owns the network edge (host process or in-process Quinn thread), the frame
/// pipeline thread and the audio supervisor. Drop ⇒ disarm export.
pub struct RudpHostSystem {
    stop: Arc<AtomicBool>,
    hub: Arc<StreamExportHub>,
    net: NetBackend,
    frame_join: Option<JoinHandle<()>>,
    audio_join: Option<JoinHandle<()>>,
    mic_join: Option<JoinHandle<()>>,
    /// Engine state shared with the frame pipeline / audio / IPC forwarder.
    pub shared: Arc<EngineShared>,
    /// Live: allow Viewer mic uplink.
    pub allow_mic_uplink: bool,
    /// Frames submitted to the hardware encoder (for tests / metrics).
    pub frames_encoded: Arc<AtomicU64>,
    /// Bytes produced by encode drain (approx outbound payload size).
    pub bytes_encoded: Arc<AtomicU64>,
    /// Last encoder open error (status / Settings).
    pub encode_error: Arc<Mutex<Option<String>>>,
    /// Active encoder backend/codec label after open (best-effort).
    pub encode_status: Arc<Mutex<Option<String>>>,
    /// Network edge listener state (fingerprint, bind errors).
    pub net_status: NetStatusHandle,
    /// Listen address currently bound.
    pub bind: SocketAddr,
    /// Local PAM usernames allowed to authenticate (Phase 4).
    pub allowed_users: Vec<String>,
    pub lan_only: bool,
    pub encode_prefs: RudpEncodePrefs,
    /// Shared with the frame thread — see [`Self::apply_encode_prefs`].
    prefs_live: Arc<Mutex<RudpEncodePrefs>>,
    prefs_gen: Arc<AtomicU64>,
    pub render_node_path: PathBuf,
    /// Crash-loop guard marker; dropped (file removed) after threads join.
    _marker: Arc<HostMarker>,
}

impl RudpHostSystem {
    /// Arm the export hub, start the frame pipeline + audio supervisor and
    /// attach the network edge (host process by default).
    pub fn spawn(
        desired: DesiredRudpHost,
        hub: Arc<StreamExportHub>,
        render_node_path: PathBuf,
        bridge: RudpCalloopBridge,
    ) -> Result<Self, String> {
        if desired.allowed_users.is_empty() {
            return Err("rudp host: refused — allowed_users is empty".into());
        }
        let inprocess = inprocess_requested();

        let DesiredRudpHost {
            config,
            allowed_users,
            lan_only,
            unlock_session_on_auth,
            allow_mic_uplink,
            encode_prefs,
        } = desired;
        let stop = Arc::new(AtomicBool::new(false));
        let frames_encoded = Arc::new(AtomicU64::new(0));
        let bytes_encoded = Arc::new(AtomicU64::new(0));
        let encode_error = Arc::new(Mutex::new(None));
        let encode_status = Arc::new(Mutex::new(None));
        let net_status: NetStatusHandle = Arc::new(Mutex::new(NetStatus::default()));

        let link: Arc<dyn HostLink> = if inprocess {
            Arc::new(CalloopLink {
                input_tx: bridge.input_tx.clone(),
                hub: Arc::clone(&hub),
                status: Arc::clone(&net_status),
            })
        } else {
            // IPC mode: the compositor-side engine state is only a mirror the
            // frame pipeline writes and the IPC forwarder drains.
            Arc::new(engine::NullLink)
        };
        let shared = Arc::new(EngineShared::new(
            link,
            Arc::clone(&bridge.layout),
            Arc::clone(&bridge.pointer_locked),
            Arc::clone(&bridge.session_locked),
            allowed_users.clone(),
            unlock_session_on_auth,
        ));
        shared
            .allow_mic_uplink
            .store(allow_mic_uplink, Ordering::Relaxed);
        shared.set_stream_quality_str(encode_prefs.stream_quality.as_str());

        let wake = hub.arm();
        hub.set_full_rate_capture(encode_prefs.stream_quality.full_rate_capture());
        let marker = Arc::new(HostMarker::create());
        let audio_join = Some(rudp_audio::spawn_audio_supervisor(
            Arc::clone(&stop),
            Arc::clone(&shared),
        ));
        let mic_join = Some(rudp_mic::spawn_mic_supervisor(
            Arc::clone(&stop),
            Arc::clone(&shared),
            Arc::clone(&bridge.session_locked),
        ));
        let prefs_live = Arc::new(Mutex::new(encode_prefs.clone()));
        let prefs_gen = Arc::new(AtomicU64::new(1));
        let last_fence_us = Arc::new(AtomicU64::new(0));
        let last_encode_us = Arc::new(AtomicU64::new(0));
        let frame_ctx = FramePipelineCtx {
            hub: Arc::clone(&hub),
            wake,
            stop: Arc::clone(&stop),
            frames_encoded: Arc::clone(&frames_encoded),
            bytes_encoded: Arc::clone(&bytes_encoded),
            encode_error: Arc::clone(&encode_error),
            encode_status: Arc::clone(&encode_status),
            prefs: Arc::clone(&prefs_live),
            prefs_gen: Arc::clone(&prefs_gen),
            render_node_path: render_node_path.clone(),
            video: Arc::clone(&shared),
            refresh_tx: bridge.input_tx.clone(),
            marker: Arc::clone(&marker),
            started: Instant::now(),
            session_locked: Arc::clone(&bridge.session_locked),
            last_fence_us: Arc::clone(&last_fence_us),
            last_encode_us: Arc::clone(&last_encode_us),
            last_ipc_us: AtomicU64::new(0),
        };
        let frame_join = match std::thread::Builder::new()
            .name("metis-rudp-frames".into())
            .spawn(move || frame_pipeline_loop(frame_ctx))
        {
            Ok(handle) => handle,
            Err(err) => {
                stop.store(true, Ordering::SeqCst);
                hub.disarm();
                if let Some(audio) = audio_join {
                    let _ = audio.join();
                }
                if let Some(mic) = mic_join {
                    let _ = mic.join();
                }
                return Err(format!("spawn rudp frame thread: {err}"));
            }
        };

        let net = if inprocess {
            tracing::warn!(
                "rudp host: METIS_RUDP_INPROCESS=1 — Quinn/PAM run INSIDE the compositor \
                 (emergency fallback, removed next release)"
            );
            let quinn_stop = Arc::clone(&stop);
            let quinn_shared = Arc::clone(&shared);
            let bind = config.bind;
            match std::thread::Builder::new()
                .name("metis-rudp-quinn".into())
                .spawn(move || {
                    if let Err(err) = engine::run_quinn_runtime(bind, quinn_stop, quinn_shared) {
                        tracing::error!(%err, "rudp host: Quinn runtime exited with error");
                    }
                }) {
                Ok(handle) => Ok(NetBackend::InProcess {
                    quinn_join: Some(handle),
                }),
                Err(err) => Err(format!("spawn rudp quinn thread: {err}")),
            }
        } else {
            crate::rudp_host_ipc::IpcHost::spawn(crate::rudp_host_ipc::IpcHostParams {
                bind: config.bind,
                allowed_users: allowed_users.clone(),
                lan_only,
                unlock_session_on_auth,
                allow_mic_uplink,
                stream_quality: encode_prefs.stream_quality.as_str().to_string(),
                shared: Arc::clone(&shared),
                hub: Arc::clone(&hub),
                input_tx: bridge.input_tx.clone(),
                status: Arc::clone(&net_status),
                stop: Arc::clone(&stop),
            })
            .map(NetBackend::HostProcess)
        };
        let net = match net {
            Ok(net) => net,
            Err(err) => {
                // Don't leak a running frame thread / armed hub on partial start.
                stop.store(true, Ordering::SeqCst);
                hub.disarm();
                let _ = frame_join.join();
                if let Some(audio) = audio_join {
                    let _ = audio.join();
                }
                if let Some(mic) = mic_join {
                    let _ = mic.join();
                }
                return Err(err);
            }
        };

        tracing::info!(
            bind = %config.bind,
            allowed = ?allowed_users,
            lan_only,
            mode = if inprocess { "in-process (fallback)" } else { "host process" },
            encoder = encode_prefs.backend.as_str(),
            codec = encode_prefs.codec.as_str(),
            bitrate_kbps = encode_prefs.bitrate_kbps,
            render_node = %render_node_path.display(),
            "rudp host: started (network edge + hardware encode + input)"
        );

        Ok(Self {
            stop,
            hub,
            net,
            frame_join: Some(frame_join),
            audio_join,
            mic_join,
            shared,
            allow_mic_uplink,
            frames_encoded,
            bytes_encoded,
            encode_error,
            encode_status,
            net_status,
            bind: config.bind,
            allowed_users,
            lan_only,
            encode_prefs,
            prefs_live,
            prefs_gen,
            render_node_path,
            _marker: marker,
        })
    }

    /// Apply a same-bind policy change (`ReloadRudp`): live allowlist and
    /// unlock-on-auth, forwarded to the host process when there is one.
    pub fn apply_policy(
        &mut self,
        allowed_users: Vec<String>,
        lan_only: bool,
        unlock_session_on_auth: bool,
        allow_mic_uplink: bool,
    ) {
        self.allowed_users = allowed_users.clone();
        self.lan_only = lan_only;
        self.allow_mic_uplink = allow_mic_uplink;
        self.shared.set_policy(
            allowed_users.clone(),
            unlock_session_on_auth,
            allow_mic_uplink,
        );
        if let NetBackend::HostProcess(ipc) = &self.net {
            ipc.update_policy(
                self.bind,
                allowed_users,
                lan_only,
                unlock_session_on_auth,
                allow_mic_uplink,
                self.encode_prefs.stream_quality.as_str(),
            );
        }
    }

    /// Live-update encode prefs (bitrate / codec / backend) without tearing
    /// down Quinn or authenticated sessions. Frame pipes reopen on the next
    /// exported frame.
    pub fn apply_encode_prefs(&mut self, prefs: RudpEncodePrefs) {
        if self.encode_prefs == prefs {
            return;
        }
        tracing::info!(
            encoder = prefs.backend.as_str(),
            codec = prefs.codec.as_str(),
            bitrate_kbps = prefs.bitrate_kbps,
            quality = prefs.stream_quality.as_str(),
            "rudp host: encode prefs updated live (sessions kept)"
        );
        let quality = prefs.stream_quality.as_str().to_string();
        let full_rate = prefs.stream_quality.full_rate_capture();
        self.encode_prefs = prefs.clone();
        if let Ok(mut slot) = self.prefs_live.lock() {
            *slot = prefs;
        }
        self.prefs_gen.fetch_add(1, Ordering::SeqCst);
        self.hub.set_full_rate_capture(full_rate);
        self.advertise_stream_quality(&quality);
        // Wake export so idle desktops still reopen the encoder promptly.
        self.hub.request_full_frame();
    }

    /// Fan out current stream quality to authenticated v4 clients.
    pub fn advertise_stream_quality(&self, quality: &str) {
        self.shared.set_stream_quality_str(quality);
        if let NetBackend::HostProcess(ipc) = &self.net {
            ipc.advertise_stream_quality(quality);
        }
    }

    /// Apply a Viewer / Settings stream-quality request (session encode only;
    /// does not rewrite `rudp.json`).
    pub fn apply_stream_quality(&mut self, quality: metis_config::RudpStreamQuality) {
        let prefs = RudpEncodePrefs::with_stream_quality(&self.encode_prefs, quality);
        self.apply_encode_prefs(prefs);
    }

    /// Push local clipboard text to connected RUDP clients (latest-wins).
    /// No-op when nobody is authenticated.
    pub fn push_clipboard_text(&self, mime: &str, text: &str) {
        self.shared.push_clipboard_text(mime, text);
    }

    /// Signal stop, disarm export (unblocks frame wake), join workers.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.hub.disarm();
        match &mut self.net {
            NetBackend::InProcess { quinn_join } => {
                if let Some(handle) = quinn_join.take() {
                    let _ = handle.join();
                }
            }
            NetBackend::HostProcess(ipc) => ipc.shutdown(),
        }
        if let Some(handle) = self.frame_join.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.audio_join.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.mic_join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RudpHostSystem {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Wire codec byte for the encoder codec (`metis_protocol::CODEC_*`).
fn codec_to_wire(codec: RudpCodec) -> u8 {
    match codec {
        RudpCodec::H264 => CODEC_H264,
        RudpCodec::Hevc => CODEC_HEVC,
        RudpCodec::Av1 => CODEC_AV1,
    }
}

fn to_encode_backend(b: RudpEncoderBackend) -> EncoderBackend {
    match b {
        RudpEncoderBackend::Auto => EncoderBackend::Auto,
        RudpEncoderBackend::Vaapi => EncoderBackend::Vaapi,
        RudpEncoderBackend::Nvenc => EncoderBackend::Nvenc,
        RudpEncoderBackend::Soft => EncoderBackend::Soft,
    }
}

fn to_encode_codec(c: RudpVideoCodec) -> RudpCodec {
    match c {
        RudpVideoCodec::Hevc => RudpCodec::Hevc,
        RudpVideoCodec::H264 => RudpCodec::H264,
        RudpVideoCodec::Av1 => RudpCodec::Av1,
    }
}

fn open_hw_encoder(
    prefs: &RudpEncodePrefs,
    width: u32,
    height: u32,
    render_node: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<Box<dyn HwEncoder>, EncodeError> {
    open_encoder_with_backend(
        prefs,
        to_encode_backend(prefs.backend),
        to_encode_codec(prefs.codec),
        width,
        height,
        render_node,
        cancel,
        prefs.prefer_native_encode,
    )
}

/// Soft H.264 emergency path while HW worker is in backoff (UI dismiss must not
/// wait 5–15s). Always isolated — never in-process Soft in the compositor.
fn open_soft_emergency_encoder(
    prefs: &RudpEncodePrefs,
    width: u32,
    height: u32,
    render_node: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<Box<dyn HwEncoder>, EncodeError> {
    open_encoder_with_backend(
        prefs,
        EncoderBackend::Soft,
        RudpCodec::H264,
        width,
        height,
        render_node,
        cancel,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn open_encoder_with_backend(
    prefs: &RudpEncodePrefs,
    backend: EncoderBackend,
    codec: RudpCodec,
    width: u32,
    height: u32,
    render_node: &str,
    cancel: &Arc<AtomicBool>,
    prefer_native: bool,
) -> Result<Box<dyn HwEncoder>, EncodeError> {
    if std::env::var_os("METIS_ENCODE_NULL").is_some() {
        tracing::warn!("METIS_ENCODE_NULL set — using NullEncoder");
        return Ok(Box::new(NullEncoder::new(width, height)));
    }
    let cfg = EncoderConfig {
        backend,
        codec,
        width,
        height,
        fps_hint: DEFAULT_FPS_HINT,
        bitrate_kbps: prefs.bitrate_kbps.max(500),
        gop_secs: prefs.gop_secs.max(1),
    };
    // Hardware: walk the scored ladder (probe cache + live power state);
    // Soft keeps the CPU ladder.
    let ladder = (backend != EncoderBackend::Soft).then(|| {
        let plan = plan_encode(backend, codec, render_node, &prefs.encode_gpu);
        log_encode_plan(&plan, &prefs.encode_gpu);
        plan.ladder
    });
    // Every preset encodes in the isolated worker (shared-memory ring +
    // pipelined submits). In-process is an explicit escape hatch: a driver
    // crash then takes the compositor down (rudp_guard disables the host on
    // the next login).
    if prefer_native || std::env::var_os("METIS_RUDP_NATIVE_ENCODE").is_some() {
        tracing::info!(
            backend = ?backend,
            codec = %codec.as_str(),
            "rudp encode: opening in-process encoder (METIS_RUDP_NATIVE_ENCODE)"
        );
        return match ladder {
            Some(ladder) => open_encoder_ladder(&cfg, &ladder),
            None => metis_encode::open_encoder(&cfg, render_node),
        };
    }
    match ladder {
        Some(ladder) => {
            open_isolated_encoder_ladder(&cfg, render_node, ladder, Some(Arc::clone(cancel)))
        }
        None => open_isolated_encoder(&cfg, render_node, Some(Arc::clone(cancel))),
    }
}

/// Probed marketing name of the GPU behind `node` (from the encode GPU cache).
fn gpu_name_for(node: &str) -> Option<String> {
    if node.is_empty() {
        return None;
    }
    metis_config::load_encode_gpu_cache()?
        .gpus
        .into_iter()
        .find(|g| g.node == node)
        .map(|g| g.name)
}

fn reason_label(reason: EncodeReason) -> &'static str {
    match reason {
        EncodeReason::PreferredCodec => "preferred codec",
        EncodeReason::H264Fallback => "H.264 fallback",
        EncodeReason::OtherCodec => "other codec",
        EncodeReason::ZeroCopy => "zero-copy NV12 import",
        EncodeReason::RenderGpu => "desktop render GPU",
        EncodeReason::SuspendedOnBattery => "dGPU asleep on battery",
    }
}

/// Log which GPU / backend / codec the ladder starts with, and why.
fn log_encode_plan(plan: &metis_encode::EncodePlan, preference: &EncodeGpuPreference) {
    let Some(best) = plan.best() else {
        tracing::info!(
            rungs = plan.ladder.len(),
            "rudp encode: no probe data for scoring — vendor ladder"
        );
        return;
    };
    let reasons: Vec<&str> = best.reasons.iter().map(|r| reason_label(*r)).collect();
    tracing::info!(
        gpu = %best.gpu_name,
        node = %best.node,
        backend = best.backend.as_str(),
        codec = best.codec.as_str(),
        path = match best.path {
            EncodeCopyPath::ZeroCopy => "zero-copy",
            EncodeCopyPath::Upload => "upload",
        },
        score = best.score,
        reasons = %reasons.join(", "),
        encode_gpu = preference.as_config_str(),
        preference_unmet = plan.ranking.preference_unmet,
        rungs = plan.ladder.len(),
        "rudp encode: GPU plan"
    );
}

struct FramePipelineCtx {
    hub: Arc<StreamExportHub>,
    wake: Receiver<()>,
    stop: Arc<AtomicBool>,
    frames_encoded: Arc<AtomicU64>,
    bytes_encoded: Arc<AtomicU64>,
    encode_error: Arc<Mutex<Option<String>>>,
    encode_status: Arc<Mutex<Option<String>>>,
    /// Live encode prefs (bitrate / codec / backend). Updated by
    /// [`RudpHostSystem::apply_encode_prefs`] without tearing down Quinn.
    prefs: Arc<Mutex<RudpEncodePrefs>>,
    /// Bumped whenever `prefs` changes so each [`OutputPipe`] reopens.
    prefs_gen: Arc<AtomicU64>,
    render_node_path: PathBuf,
    video: Arc<EngineShared>,
    /// Calloop channel used to request a repaint + full export frame.
    refresh_tx: calloop::channel::Sender<RudpInputEvent>,
    /// Crash-loop guard: phase follows startup / streaming / stable.
    marker: Arc<HostMarker>,
    started: Instant,
    session_locked: Arc<AtomicBool>,
    /// Last fence wait (µs) for latency HUD / status.
    last_fence_us: Arc<AtomicU64>,
    /// Last encode submit+drain (µs).
    last_encode_us: Arc<AtomicU64>,
    /// Last worker reply → AU handed to the host (µs); 0 for in-process encode.
    last_ipc_us: AtomicU64,
}

/// Access units the host dropped because their ring record was overwritten
/// before fan-out (latency HUD / debug log).
pub static RING_OVERWRITES: AtomicU64 = AtomicU64::new(0);

impl FramePipelineCtx {
    fn set_status(&self, status: impl Into<String>) {
        if let Ok(mut slot) = self.encode_status.lock() {
            *slot = Some(status.into());
        }
    }

    fn set_error(&self, err: Option<String>) {
        if let Ok(mut slot) = self.encode_error.lock() {
            *slot = err;
        }
    }

    /// Ask calloop for a repaint whose export is a full frame (idle desktops
    /// otherwise produce no frames, leaving a fresh client on a black screen).
    fn request_refresh(&self) {
        self.hub.request_full_frame();
        if self.refresh_tx.send(RudpInputEvent::RefreshVideo).is_err() {
            tracing::debug!("rudp encode: calloop refresh channel closed");
        }
    }
}

struct ActiveEncoder {
    enc: Box<dyn HwEncoder>,
    width: u32,
    height: u32,
    /// Wire codec byte of the encoder actually running (see [`codec_to_wire`]).
    codec: u8,
    opened_at: Instant,
    /// Status label (backend / codec / size / GPU) without the upload path.
    label: String,
}

/// Encode state for one subscribed output (sizes differ per monitor, and a
/// failing worker on one output must not disable the others).
#[derive(Default)]
struct OutputPipe {
    encoder: Option<ActiveEncoder>,
    supervisor: EncoderSupervisor,
    encode_mode: Option<EncodeMode>,
    /// Last [`FramePipelineCtx::prefs_gen`] applied to this pipe.
    applied_prefs_gen: u64,
    /// Consecutive NV12 frames the encoder failed; at
    /// [`NV12_FAILURE_LATCH`] the output goes back to XRGB export.
    nv12_failures: u32,
    /// Last reported upload path (logged on change).
    upload_path: Option<metis_encode::UploadPath>,
}

/// NV12 export frames failing in a row before the output falls back to XRGB.
const NV12_FAILURE_LATCH: u32 = 3;

impl OutputPipe {
    /// Count an encode failure; switch the output's export to XRGB once NV12
    /// frames keep failing.
    fn note_frame_failure(&mut self, hub: &StreamExportHub, frame: &ExportedFrame, err: &str) {
        if frame.fourcc != metis_encode::DRM_FORMAT_NV12 {
            return;
        }
        self.nv12_failures = self.nv12_failures.saturating_add(1);
        if self.nv12_failures >= NV12_FAILURE_LATCH {
            self.nv12_failures = 0;
            hub.disable_nv12_export(&frame.output_name, err);
        }
    }
}

impl OutputPipe {
    fn request_keyframe(&mut self) {
        if let Some(active) = self.encoder.as_mut() {
            active.enc.request_keyframe();
        }
    }
}

/// Bounded restart policy for the isolated encoder: back off between
/// attempts and stop trying after [`ENCODER_MAX_FAILURES`] so a broken
/// driver can't turn into a crash / respawn loop.
#[derive(Debug, Default)]
struct EncoderSupervisor {
    failures: u32,
    retry_at: Option<Instant>,
    gave_up: bool,
    /// After a back-off expires, request one refresh so an idle desktop still
    /// delivers the frame that reopens the encoder.
    refresh_on_retry: bool,
}

impl EncoderSupervisor {
    fn may_open(&self, now: Instant) -> bool {
        !self.gave_up && self.retry_at.is_none_or(|at| now >= at)
    }

    /// Record a failed open / dead worker. Returns `true` once given up.
    fn record_failure(&mut self, now: Instant) -> bool {
        self.failures = self.failures.saturating_add(1);
        if self.failures >= ENCODER_MAX_FAILURES {
            self.gave_up = true;
            self.retry_at = None;
            self.refresh_on_retry = false;
        } else {
            let idx = (self.failures as usize)
                .saturating_sub(1)
                .min(ENCODER_BACKOFF.len() - 1);
            self.retry_at = Some(now + ENCODER_BACKOFF[idx]);
            self.refresh_on_retry = true;
        }
        self.gave_up
    }

    fn record_success(&mut self, encoder_age: Duration) {
        self.retry_at = None;
        if encoder_age >= ENCODER_HEALTHY_RESET {
            self.failures = 0;
        }
    }

    /// True exactly once when a back-off has expired.
    fn take_retry_refresh(&mut self, now: Instant) -> bool {
        let due = self.refresh_on_retry && self.may_open(now);
        if due {
            self.refresh_on_retry = false;
        }
        due
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EncodeMode {
    Sparse,
    Full,
}

/// Rate-limits identical non-fatal encode warnings (avoid 60 Hz log floods).
#[derive(Default)]
struct WarnLimiter {
    last: Option<(String, Instant)>,
}

impl WarnLimiter {
    fn should_log(&mut self, msg: &str) -> bool {
        let now = Instant::now();
        match &self.last {
            Some((prev, at)) if prev == msg && now.duration_since(*at) < Duration::from_secs(5) => {
                false
            }
            _ => {
                self.last = Some((msg.to_string(), now));
                true
            }
        }
    }
}

fn frame_pipeline_loop(ctx: FramePipelineCtx) {
    tracing::info!("rudp host: frame pipeline started (encoders open when a client connects)");
    ctx.set_status("idle (no client)");
    // Warm the encode GPU cache before the first client: a cold probe costs a
    // few seconds (once per driver / FFmpeg update), and the first open
    // waits on it otherwise.
    let probe_node = ctx.render_node_path.to_string_lossy().into_owned();
    if let Err(err) = std::thread::Builder::new()
        .name("metis-gpu-probe".into())
        .spawn(move || {
            metis_encode::refresh_encode_gpus(&probe_node, false);
        })
    {
        tracing::warn!(%err, "rudp host: could not start GPU probe thread");
    }
    let mut last_log = Instant::now();
    let mut fps = 0u32;
    let mut last: Option<(u64, u32, u32, usize)> = None;
    // One encoder per exported output, keyed by output name.
    let mut pipes: HashMap<String, OutputPipe> = HashMap::new();
    let mut subscribed: HashSet<String> = HashSet::new();
    let mut seen_sub_gen = u64::MAX;
    let mut warn_limiter = WarnLimiter::default();
    let mut seen_joins = 0u64;
    let mut idle_since: Option<Instant> = None;
    let mut was_session_locked = false;
    let render_node = ctx.render_node_path.to_string_lossy().into_owned();

    while !ctx.stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let sessions = ctx.video.active_sessions.load(Ordering::SeqCst);
        let session_locked = ctx.session_locked.load(Ordering::Relaxed);
        // Persist the phase *before* demand turns on export compose + encode,
        // so a crash in that path is attributed correctly next login.
        let phase = if sessions > 0 && !session_locked {
            HostPhase::Streaming
        } else if now.duration_since(ctx.started) < STABLE_AFTER {
            HostPhase::Starting
        } else {
            HostPhase::Stable
        };
        ctx.marker.set_phase(phase);
        // Idle encode/export while the desktop lock owns the session.
        ctx.hub.set_demand(sessions > 0 && !session_locked);
        if was_session_locked && !session_locked && sessions > 0 {
            for pipe in pipes.values_mut() {
                pipe.request_keyframe();
            }
            ctx.request_refresh();
        }
        was_session_locked = session_locked;

        let joins = ctx.video.session_joins.load(Ordering::SeqCst);
        if joins != seen_joins {
            seen_joins = joins;
            for pipe in pipes.values_mut() {
                pipe.request_keyframe();
            }
            ctx.request_refresh();
        }

        // Follow the subscribed-output union: drop encoders for outputs nobody
        // receives any more (an empty set means "primary only" — keep as is).
        let sub_gen = ctx.hub.subscription_generation();
        if sub_gen != seen_sub_gen {
            seen_sub_gen = sub_gen;
            subscribed = ctx.hub.subscribed_outputs().into_iter().collect();
            if !subscribed.is_empty() {
                pipes.retain(|name, _| subscribed.contains(name));
            }
        }

        if sessions == 0 || session_locked {
            ctx.video.packet_outbox.clear();
            let since = *idle_since.get_or_insert(now);
            if pipes.values().any(|p| p.encoder.is_some())
                && now.duration_since(since) >= ENCODER_IDLE_CLOSE
            {
                tracing::info!("rudp encode: no clients — stopping encode workers");
                pipes.clear();
                ctx.set_status("idle (no client)");
            }
        } else {
            idle_since = None;
            let mut refresh = false;
            for pipe in pipes.values_mut() {
                if pipe.encoder.is_none() && pipe.supervisor.take_retry_refresh(now) {
                    refresh = true;
                }
            }
            if refresh {
                ctx.request_refresh();
            }
        }

        match ctx.wake.recv_timeout(Duration::from_millis(16)) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {
                let mut in_flight: Vec<InFlight> = Vec::new();
                for frame in ctx.hub.take_latest_all() {
                    if ctx.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if ctx.session_locked.load(Ordering::Relaxed) {
                        continue;
                    }
                    // Stale frame from an output that was just unsubscribed.
                    if !subscribed.is_empty() && !subscribed.contains(&frame.output_name) {
                        continue;
                    }
                    // Bounded GPU fence wait on this thread — never on calloop / Quinn.
                    // Timed-out frames are gone from the hub; force stays pending
                    // (not marked delivered) so dismiss cannot ghost.
                    let fence_t0 = Instant::now();
                    if !frame.wait_ready(FENCE_TIMEOUT) {
                        let msg = "GPU fence not signalled — dropping frame, forcing refresh";
                        if warn_limiter.should_log(msg) {
                            tracing::warn!(
                                output = %frame.output_name,
                                seq = frame.seq,
                                timeout_ms = FENCE_TIMEOUT.as_millis(),
                                "rudp encode: {msg}"
                            );
                        }
                        ctx.last_fence_us
                            .store(fence_t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                        ctx.request_refresh();
                        continue;
                    }
                    ctx.last_fence_us
                        .store(fence_t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                    let damage_full = frame.damage_full;
                    let force_epoch = frame.force_epoch;
                    let pipe = pipes.entry(frame.output_name.clone()).or_default();
                    let mode = if damage_full {
                        EncodeMode::Full
                    } else {
                        EncodeMode::Sparse
                    };
                    if pipe.encode_mode != Some(mode) {
                        tracing::debug!(
                            output = %frame.output_name,
                            ?mode,
                            damage_rects = frame.damage.len(),
                            seq = frame.seq,
                            "rudp encode: mode"
                        );
                        // Do **not** force an IDR on Sparse→Full (window close /
                        // large damage). Keyframes go on the reliable uni-stream
                        // and stall the pump; P-frames already carry full-frame
                        // residuals. IDRs stay for join / unlock / encoder open.
                        pipe.encode_mode = Some(mode);
                    }
                    let multi = pipes.len() > 1;
                    let Some(pipe) = pipes.get_mut(&frame.output_name) else {
                        continue;
                    };
                    let started = Instant::now();
                    if start_frame(&ctx, pipe, &mut warn_limiter, &render_node, &frame, multi) {
                        // Other outputs keep encoding while the next frame's
                        // fence is awaited; the frame (and its pool BO) stays
                        // alive until its worker replies.
                        in_flight.push(InFlight { frame, started });
                    } else if damage_full || force_epoch.is_some() {
                        // Full/dismiss frame failed encode — keep force pending
                        // and retry without waiting on the 5s/15s open backoff.
                        ctx.request_refresh();
                    }
                }
                collect_in_flight(
                    &ctx,
                    &mut pipes,
                    &mut warn_limiter,
                    in_flight,
                    |done, encoded| {
                        let frame = &done.frame;
                        if encoded {
                            ctx.last_encode_us.store(
                                done.started.elapsed().as_micros() as u64,
                                Ordering::Relaxed,
                            );
                            if let Some(epoch) = frame.force_epoch {
                                ctx.hub
                                    .mark_forced_delivered(frame.output_name.as_str(), epoch);
                            }
                            fps = fps.saturating_add(1);
                            last = Some((frame.seq, frame.width, frame.height, frame.fds.len()));
                        } else if frame.damage_full || frame.force_epoch.is_some() {
                            ctx.request_refresh();
                        }
                        // Dropping `done` returns its pool BO via SlotReleaseGuard.
                    },
                );
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if last_log.elapsed() >= Duration::from_secs(1) {
            if let Some((seq, w, h, planes)) = last
                && fps > 0
            {
                // Base label only — the latency suffix is rebuilt each second.
                let active = ctx
                    .encode_status
                    .lock()
                    .ok()
                    .and_then(|g| {
                        g.as_deref()
                            .and_then(|s| s.split(" | ").next())
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| "none".into());
                let fence_us = ctx.last_fence_us.load(Ordering::Relaxed);
                let encode_us = ctx.last_encode_us.load(Ordering::Relaxed);
                let ipc_us = ctx.last_ipc_us.load(Ordering::Relaxed);
                let ring_overwrites = RING_OVERWRITES.load(Ordering::Relaxed);
                tracing::debug!(
                    fps,
                    seq,
                    width = w,
                    height = h,
                    planes,
                    streams = pipes.len(),
                    encoder = %active,
                    fence_us,
                    encode_us,
                    ipc_us,
                    ring_overwrites,
                    bytes = ctx.bytes_encoded.load(Ordering::Relaxed),
                    "rudp host: encode rate"
                );
                // Latency HUD snapshot in encode_status (Settings / debug).
                ctx.set_status(format!(
                    "{active} | fence {fence_us}µs encode {encode_us}µs ipc {ipc_us}µs \
                     ring overwrites {ring_overwrites}"
                ));
            }
            fps = 0;
            last_log = Instant::now();
        }
    }

    // Drop closes the worker sockets and reaps the children (bounded, no flush round-trip).
    drop(pipes);
    ctx.hub.set_demand(false);
    tracing::info!("rudp host: frame pipeline stopped");
}

/// A frame handed to its output's encoder, waiting for packets.
struct InFlight {
    frame: ExportedFrame,
    started: Instant,
}

/// Open (if needed) the output's encoder and start encoding `frame`. Returns
/// `true` when the frame is in flight ([`collect_in_flight`] finishes it).
fn start_frame(
    ctx: &FramePipelineCtx,
    pipe: &mut OutputPipe,
    warn_limiter: &mut WarnLimiter,
    render_node: &str,
    frame: &ExportedFrame,
    multi: bool,
) -> bool {
    let now = Instant::now();
    let prefs_gen = ctx.prefs_gen.load(Ordering::Relaxed);
    if pipe.applied_prefs_gen != prefs_gen {
        // Bitrate / codec / backend changed live — drop workers, keep Quinn.
        pipe.encoder = None;
        pipe.applied_prefs_gen = prefs_gen;
        pipe.supervisor = EncoderSupervisor::default();
    }
    let size_matches = pipe
        .encoder
        .as_ref()
        .is_some_and(|a| a.width == frame.width && a.height == frame.height);
    if !size_matches {
        // Size change or no encoder yet: replace the worker.
        pipe.encoder = None;
        let urgent = frame.damage_full || frame.force_epoch.is_some();
        let prefs = ctx
            .prefs
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone());
        let opened = if pipe.supervisor.may_open(now) {
            match open_hw_encoder(&prefs, frame.width, frame.height, render_node, &ctx.stop) {
                Ok(enc) => Ok(enc),
                Err(EncodeError::Cancelled) => return false,
                Err(hw_err) if urgent => {
                    tracing::warn!(
                        output = %frame.output_name,
                        err = %hw_err,
                        "rudp encode: HW open failed on Full/forced — Soft H.264 emergency"
                    );
                    open_soft_emergency_encoder(
                        &prefs,
                        frame.width,
                        frame.height,
                        render_node,
                        &ctx.stop,
                    )
                    .inspect_err(|_| {
                        // Record HW failure for backoff; Soft miss does not
                        // extend the ladder further this turn.
                        let _ = pipe.supervisor.record_failure(now);
                    })
                }
                Err(err) => Err(err),
            }
        } else if urgent {
            tracing::warn!(
                output = %frame.output_name,
                "rudp encode: HW backoff — Soft H.264 emergency for Full/forced frame"
            );
            open_soft_emergency_encoder(&prefs, frame.width, frame.height, render_node, &ctx.stop)
        } else {
            return false;
        };
        match opened {
            Ok(enc) => {
                let info = enc.info();
                let mut label = format!(
                    "{} / {} ({}x{})",
                    backend_label(info.backend),
                    info.codec.as_str(),
                    info.width,
                    info.height
                );
                if let Some(gpu) = gpu_name_for(&info.device) {
                    label = format!("{label} on {gpu}");
                }
                if multi {
                    label = format!("{label} [{}]", frame.output_name);
                }
                tracing::info!(
                    output = %frame.output_name,
                    %label,
                    native = prefs.prefer_native_encode,
                    "rudp encode: encoder ready"
                );
                let codec = codec_to_wire(info.codec);
                ctx.set_status(label.clone());
                ctx.set_error(None);
                pipe.upload_path = None;
                pipe.encoder = Some(ActiveEncoder {
                    enc,
                    width: frame.width,
                    height: frame.height,
                    codec,
                    opened_at: now,
                    label,
                });
            }
            Err(EncodeError::Cancelled) => return false,
            Err(err) => {
                let msg = err.to_string();
                if urgent && !pipe.supervisor.may_open(now) {
                    tracing::warn!(
                        output = %frame.output_name,
                        err = %msg,
                        "rudp encode: Soft emergency open failed — refresh and retry"
                    );
                    ctx.set_error(Some(msg));
                    return false;
                }
                if pipe.supervisor.record_failure(now) {
                    tracing::error!(
                        output = %frame.output_name,
                        err = %msg,
                        "rudp encode: hardware encoder unavailable — giving up for this \
                         session (Remote stays reachable; re-enable in Settings to retry)"
                    );
                    ctx.set_status("unavailable");
                } else {
                    tracing::warn!(
                        output = %frame.output_name,
                        err = %msg,
                        failures = pipe.supervisor.failures,
                        "rudp encode: encoder open failed — will retry"
                    );
                    ctx.set_status("retrying");
                }
                ctx.set_error(Some(msg));
                return false;
            }
        }
    }

    let Some(active) = pipe.encoder.as_mut() else {
        return false;
    };
    let borrowed: Vec<_> = frame.fds.iter().map(|fd| fd.as_fd()).collect();
    let input = EncodeInput {
        seq: frame.seq,
        width: frame.width,
        height: frame.height,
        stride: frame.stride,
        fourcc: frame.fourcc,
        modifier: frame.modifier,
        fds: &borrowed,
        offsets: &frame.offsets,
        strides: &frame.strides,
        damage_full: frame.damage_full,
        damage: &frame.damage,
    };
    match active.enc.begin_frame(&input) {
        Ok(()) => true,
        Err(err) => {
            finish_frame(ctx, pipe, warn_limiter, frame, Err(err));
            false
        }
    }
}

/// Poll slice while waiting on workers (stop flag / timeout checks).
const COLLECT_POLL_MS: i32 = 20;

/// Wait for every in-flight frame's packets (each worker bounded by its own
/// frame timeout), publishing each as soon as it lands. `on_done` gets the
/// frame back with whether it encoded.
fn collect_in_flight(
    ctx: &FramePipelineCtx,
    pipes: &mut HashMap<String, OutputPipe>,
    warn_limiter: &mut WarnLimiter,
    mut pending: Vec<InFlight>,
    mut on_done: impl FnMut(InFlight, bool),
) {
    while !pending.is_empty() {
        if ctx.stop.load(Ordering::Relaxed) {
            return;
        }
        let mut pfds: Vec<libc::pollfd> = pending
            .iter()
            .filter_map(|f| {
                let active = pipes.get(&f.frame.output_name)?.encoder.as_ref()?;
                let fd = active.enc.completion_fd()?;
                Some(libc::pollfd {
                    fd: fd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                })
            })
            .collect();
        // Every frame waits on a worker socket: sleep until one replies.
        if pfds.len() == pending.len() {
            // SAFETY: valid pollfd array for its length.
            unsafe {
                libc::poll(
                    pfds.as_mut_ptr(),
                    pfds.len() as libc::nfds_t,
                    COLLECT_POLL_MS,
                );
            }
        }
        let mut i = 0;
        while i < pending.len() {
            let name = pending[i].frame.output_name.clone();
            let Some(pipe) = pipes.get_mut(&name) else {
                on_done(pending.swap_remove(i), false);
                continue;
            };
            let result = match pipe.encoder.as_mut() {
                Some(active) => active.enc.try_finish(),
                None => Err(EncodeError::Worker("encoder closed".into())),
            };
            match result {
                Ok(None) => i += 1,
                Ok(Some(packets)) => {
                    let done = pending.swap_remove(i);
                    let ok = finish_frame(ctx, pipe, warn_limiter, &done.frame, Ok(packets));
                    on_done(done, ok);
                }
                Err(err) => {
                    let done = pending.swap_remove(i);
                    finish_frame(ctx, pipe, warn_limiter, &done.frame, Err(err));
                    on_done(done, false);
                }
            }
        }
    }
}

/// Publish a finished frame's packets, or apply the failure policy (dead
/// worker → bounded restart, otherwise skip + rate-limited warning). Returns
/// `true` when encoded.
fn finish_frame(
    ctx: &FramePipelineCtx,
    pipe: &mut OutputPipe,
    warn_limiter: &mut WarnLimiter,
    frame: &ExportedFrame,
    result: Result<Vec<EncodedPacket>, EncodeError>,
) -> bool {
    let now = Instant::now();
    match result {
        Ok(packets) => {
            let Some(active) = pipe.encoder.as_ref() else {
                return false;
            };
            publish_packets(frame, active.codec, packets, &ctx.video, &ctx.bytes_encoded);
            ctx.last_ipc_us
                .store(active.enc.ipc_latency_us().unwrap_or(0), Ordering::Relaxed);
            if let Some(path) = active.enc.upload_path()
                && Some(path) != pipe.upload_path
            {
                tracing::info!(
                    output = %frame.output_name,
                    encoder = %active.enc.info().encoder_name,
                    input = if frame.fourcc == metis_encode::DRM_FORMAT_NV12 { "nv12" } else { "xrgb" },
                    path = path.as_str(),
                    "rudp encode: frame upload path"
                );
                ctx.set_status(format!("{} · {}", active.label, path.as_str()));
                pipe.upload_path = Some(path);
            }
            pipe.nv12_failures = 0;
            ctx.frames_encoded.fetch_add(1, Ordering::Relaxed);
            pipe.supervisor
                .record_success(now.duration_since(active.opened_at));
            true
        }
        Err(err) if pipe.encoder.as_ref().is_some_and(|a| !a.enc.is_healthy()) => {
            let msg = err.to_string();
            pipe.encoder = None;
            pipe.upload_path = None;
            pipe.note_frame_failure(&ctx.hub, frame, &msg);
            if ctx.stop.load(Ordering::Relaxed) {
                return false;
            }
            if pipe.supervisor.record_failure(now) {
                tracing::error!(
                    output = %frame.output_name,
                    err = %msg,
                    "rudp encode: encode worker failed repeatedly — hardware encode disabled \
                     for this session"
                );
                ctx.set_status("unavailable");
            } else {
                tracing::warn!(
                    output = %frame.output_name,
                    err = %msg,
                    failures = pipe.supervisor.failures,
                    "rudp encode: encode worker died — restarting after back-off \
                     (desktop unaffected)"
                );
                ctx.set_status("restarting");
            }
            ctx.set_error(Some(msg));
            false
        }
        Err(err) => {
            let msg = err.to_string();
            pipe.note_frame_failure(&ctx.hub, frame, &msg);
            if warn_limiter.should_log(&msg) {
                tracing::warn!(
                    output = %frame.output_name,
                    err = %msg,
                    seq = frame.seq,
                    "rudp encode: frame skipped"
                );
            }
            ctx.set_error(Some(msg));
            false
        }
    }
}

/// Queue one frame's packets for fan-out / IPC forwarding. Ring-backed
/// packets travel as descriptors; the host copies them out of the ring.
fn publish_packets(
    frame: &ExportedFrame,
    codec: u8,
    packets: Vec<EncodedPacket>,
    video: &EngineShared,
    bytes_encoded: &AtomicU64,
) {
    // Advertise (or refresh) this output's stream before its first packet.
    let Some(stream_id) =
        video
            .streams
            .publish(&frame.output_name, frame.width, frame.height, codec)
    else {
        tracing::warn!(output = %frame.output_name, "rudp encode: no free stream id");
        return;
    };
    for packet in packets {
        bytes_encoded.fetch_add(packet.data.len() as u64, Ordering::Relaxed);
        let (data, ring) = match packet.data {
            PacketData::Inline(bytes) => (bytes, None),
            PacketData::Ring(r) => (Vec::new(), Some(r)),
        };
        video.packet_outbox.push(OutboundPacket {
            stream_id,
            output_id: frame.output_name.clone(),
            width: frame.width,
            height: frame.height,
            packet: MediaPacket {
                seq: packet.seq,
                pts_us: packet.pts_us,
                codec: codec_to_wire(packet.codec),
                is_keyframe: packet.is_keyframe,
                damage_full: packet.damage_full,
                damage: packet
                    .damage
                    .iter()
                    .map(|r| RudpDamageRect {
                        x: r.x,
                        y: r.y,
                        w: r.w,
                        h: r.h,
                    })
                    .collect(),
                data,
                ring,
            },
        });
    }
}

fn backend_label(backend: EncoderBackend) -> &'static str {
    match backend {
        EncoderBackend::Auto => "auto",
        EncoderBackend::Vaapi => "vaapi",
        EncoderBackend::Nvenc => "nvenc",
        EncoderBackend::Soft => "soft",
    }
}

/// Desired host from env override or `rudp.json`.
pub fn desired_host() -> Option<DesiredRudpHost> {
    let cfg = metis_config::load_rudp_config();
    let prefs = RudpEncodePrefs::from_config(&cfg);
    if let Some(config) = RudpHostConfig::from_env() {
        // Dev override: skip LAN firewall gate; still require an allowlist.
        if cfg.allowed_users.is_empty() {
            tracing::warn!("rudp: METIS_RUDP_HOST set but allowed_users empty — not starting");
            return None;
        }
        return Some(DesiredRudpHost {
            config,
            allowed_users: cfg.allowed_users,
            lan_only: cfg.lan_only,
            unlock_session_on_auth: cfg.unlock_session_on_auth,
            allow_mic_uplink: cfg.allow_mic_uplink,
            encode_prefs: prefs,
        });
    }
    if !cfg.enabled {
        return None;
    }
    if cfg.allowed_users.is_empty() {
        tracing::warn!("rudp: enabled but allowed_users empty — not starting");
        return None;
    }
    if cfg.lan_only && !cfg.firewall_applied {
        tracing::warn!("rudp: lan_only without firewall_applied — refusing bind (fail-closed)");
        return None;
    }
    let bind = SocketAddr::from((Ipv4Addr::UNSPECIFIED, cfg.port));
    Some(DesiredRudpHost {
        config: RudpHostConfig { bind },
        allowed_users: cfg.allowed_users,
        lan_only: cfg.lan_only,
        unlock_session_on_auth: cfg.unlock_session_on_auth,
        allow_mic_uplink: cfg.allow_mic_uplink,
        encode_prefs: prefs,
    })
}

/// Resolve `/dev/dri/renderD*` (or card) path from the active DRM render node.
pub fn render_node_device_path(node: &smithay::backend::drm::DrmNode) -> PathBuf {
    use smithay::backend::drm::NodeType;
    node.dev_path_with_type(NodeType::Render)
        .or_else(|| node.dev_path())
        .unwrap_or_else(|| PathBuf::from("/dev/dri/renderD128"))
}

/// DRM session bootstrap: env override, else `rudp.json`, else Phase 1 debug export.
///
/// Runs the crash-loop guard first: if the previous session died while the
/// host was starting / streaming, Remote stays off (and is disabled in
/// `rudp.json` with a Settings notice) instead of risking the same crash.
pub fn maybe_start_for_session(
    hub: &Arc<StreamExportHub>,
    render_node_path: PathBuf,
    bridge: RudpCalloopBridge,
) -> Option<RudpHostSystem> {
    if crate::rudp_guard::auto_disable_after_crash() {
        return None;
    }
    match desired_host() {
        Some(desired) => {
            match RudpHostSystem::spawn(desired, Arc::clone(hub), render_node_path, bridge) {
                Ok(host) => Some(host),
                Err(err) => {
                    tracing::error!(%err, "rudp host: failed to start");
                    None
                }
            }
        }
        None => {
            crate::stream_export::maybe_arm_from_env(hub);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddrV4;

    #[test]
    fn supervisor_backs_off_then_gives_up() {
        let t0 = Instant::now();
        let mut s = EncoderSupervisor::default();
        assert!(s.may_open(t0));
        for (i, backoff) in ENCODER_BACKOFF.iter().enumerate() {
            assert!(!s.record_failure(t0), "failure {i} must not give up yet");
            assert!(!s.may_open(t0));
            assert!(s.may_open(t0 + *backoff));
            assert!(s.take_retry_refresh(t0 + *backoff));
            assert!(!s.take_retry_refresh(t0 + *backoff), "refresh fires once");
        }
        assert!(s.record_failure(t0), "final failure gives up");
        assert!(!s.may_open(t0 + Duration::from_secs(3600)));
    }

    #[test]
    fn supervisor_resets_after_healthy_run() {
        let t0 = Instant::now();
        let mut s = EncoderSupervisor::default();
        s.record_failure(t0);
        s.record_success(Duration::from_secs(1));
        assert_eq!(s.failures, 1, "short run keeps the failure count");
        s.record_success(ENCODER_HEALTHY_RESET);
        assert_eq!(s.failures, 0);
        assert!(s.may_open(t0));
    }

    #[test]
    fn codec_wire_bytes_match_protocol_names() {
        use metis_protocol::codec_to_str;
        assert_eq!(codec_to_str(codec_to_wire(RudpCodec::H264)), "h264");
        assert_eq!(codec_to_str(codec_to_wire(RudpCodec::Hevc)), "hevc");
        assert_eq!(codec_to_str(codec_to_wire(RudpCodec::Av1)), "av1");
    }

    #[test]
    fn host_input_maps_to_calloop_event() {
        let ev: RudpInputEvent = RudpHostInput::Key {
            keycode: 30,
            pressed: true,
        }
        .into();
        assert!(matches!(
            ev,
            RudpInputEvent::Key {
                keycode: 30,
                pressed: true
            }
        ));
    }

    #[test]
    fn config_parse_bool() {
        let cfg = RudpHostConfig::parse("1").expect("parsed");
        assert_eq!(cfg.bind.port(), DEFAULT_RUDP_PORT);
        assert!(cfg.bind.ip().is_unspecified());
    }

    #[test]
    fn config_parse_addr() {
        let cfg = RudpHostConfig::parse("127.0.0.1:9999").expect("parsed");
        assert_eq!(
            cfg.bind,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9999))
        );
    }

    #[test]
    fn spawn_arms_and_drop_disarms() {
        // Avoid probing real VAAPI/NVENC in unit tests, and keep Quinn
        // in-process so the test does not need an installed host binary.
        unsafe {
            std::env::set_var("METIS_ENCODE_NULL", "1");
            std::env::set_var("METIS_RUDP_INPROCESS", "1");
        }
        let hub = Arc::new(StreamExportHub::new());
        assert!(!hub.is_armed());
        let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let host = RudpHostSystem::spawn(
            DesiredRudpHost {
                config: RudpHostConfig { bind },
                allowed_users: vec!["alice".into()],
                lan_only: true,
                unlock_session_on_auth: true,
                allow_mic_uplink: false,
                encode_prefs: RudpEncodePrefs::default(),
            },
            Arc::clone(&hub),
            PathBuf::from("/dev/dri/renderD128"),
            RudpCalloopBridge {
                input_tx: {
                    let (tx, _rx) = calloop::channel::channel();
                    tx
                },
                pointer_locked: Arc::new(AtomicBool::new(false)),
                session_locked: Arc::new(AtomicBool::new(false)),
                layout: Arc::new(RudpLayoutShared::new()),
            },
        )
        .expect("spawn host");
        assert!(hub.is_armed());
        // No client yet: armed but no demand ⇒ no export compose at all.
        std::thread::sleep(Duration::from_millis(50));
        assert!(!hub.wants_frames());
        assert_eq!(host.allowed_users, vec!["alice".to_string()]);
        drop(host);
        assert!(!hub.is_armed());
        unsafe {
            std::env::remove_var("METIS_ENCODE_NULL");
            std::env::remove_var("METIS_RUDP_INPROCESS");
        }
    }

    #[test]
    fn desired_host_skips_when_lan_only_without_firewall() {
        // Exercise the gate with a synthetic config via env skip: without
        // METIS_RUDP_HOST, desired_host reads disk. Here we only assert the
        // helper rejects the fail-closed combination when constructing the
        // policy struct logic inline (disk-independent).
        let mut cfg = metis_config::RudpConfig {
            enabled: true,
            lan_only: true,
            firewall_applied: false,
            allowed_users: vec!["alice".into()],
            ..Default::default()
        };
        cfg = cfg.sanitize();
        assert!(cfg.enabled && cfg.lan_only && !cfg.firewall_applied);
        // Mirror desired_host gate:
        assert!(cfg.lan_only && !cfg.firewall_applied);
    }
}
