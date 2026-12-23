//! Metis Remote video: per-stream decode thread + latest-wins hand-off to GTK.
//!
//! Each stream window owns a [`VideoPipe`]: a `metis-viewer-decode` thread
//! that receives access units in order (P-frame chains must stay intact — the
//! protocol has no client keyframe request) and publishes only the newest
//! decoded picture into a [`PresentSlot`]. The GTK side wakes when the slot
//! goes from empty to non-empty, so a slow paint skips stale frames instead
//! of queueing them, and decode never blocks input handling.
//!
//! [`Presenter`] turns frames into textures: VAAPI dmabufs become
//! `GdkDmabufTexture`s (zero-copy, NV12 sampled by the GPU), everything else a
//! `GdkMemoryTexture` over the decoder's pooled RGBA buffer (no extra copy).
//! `METIS_VIEWER_ZEROCOPY=0` keeps every frame on the CPU path.

use std::os::fd::AsRawFd;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use metis_config::RudpStreamQuality;
use metis_decode::{
    ColorInfo, DecodedFrame, DecoderInfo, DmabufFrame, RgbaFrame, RudpCodec, VideoDecoder,
    open_decoder, open_decoder_prefer_nvdec,
};

/// Commands for a stream's decode thread.
pub(crate) enum DecodeCmd {
    /// `VideoReady`: (re)open for this codec / size.
    Configure {
        codec: RudpCodec,
        width: u32,
        height: u32,
        quality: RudpStreamQuality,
    },
    /// Quality changed (NVDEC-first ladder on/off): reopen the decoder.
    Reopen { quality: RudpStreamQuality },
    /// One access unit, in wire order.
    Au { codec: RudpCodec, data: Vec<u8> },
    /// The presenter cannot import dmabufs: decode to RGBA from now on.
    DisableZeroCopy,
}

/// Decoder opened (or failed to) — drives the connection-bar status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecoderStatus {
    pub codec: RudpCodec,
    pub width: u32,
    pub height: u32,
    /// Decoder label, `None` when no decoder could be opened.
    pub decoder: Option<String>,
}

/// A decoded picture plus how long the decode took.
pub(crate) struct PresentFrame {
    pub frame: DecodedFrame,
    pub decode_us: u64,
}

#[derive(Default)]
struct SlotInner {
    frame: Option<PresentFrame>,
    status: Option<DecoderStatus>,
    closed: bool,
}

/// Latest-wins mailbox between a decode thread and the GTK main loop.
#[derive(Default)]
pub(crate) struct PresentSlot {
    inner: Mutex<SlotInner>,
    notify: tokio::sync::Notify,
}

/// What the GTK side collected from the slot.
#[derive(Default)]
pub(crate) struct SlotTake {
    pub frame: Option<PresentFrame>,
    pub status: Option<DecoderStatus>,
    pub closed: bool,
}

impl PresentSlot {
    fn lock(&self) -> MutexGuard<'_, SlotInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Store `update` (replacing older contents); wakes GTK only when the slot
    /// was empty. Returns whether it woke.
    fn publish(&self, update: impl FnOnce(&mut SlotInner)) -> bool {
        let mut inner = self.lock();
        let was_empty = inner.frame.is_none() && inner.status.is_none();
        update(&mut inner);
        drop(inner);
        if was_empty {
            self.notify.notify_one();
        }
        was_empty
    }

    pub(crate) fn publish_frame(&self, frame: PresentFrame) -> bool {
        self.publish(|s| s.frame = Some(frame))
    }

    pub(crate) fn publish_status(&self, status: DecoderStatus) -> bool {
        self.publish(|s| s.status = Some(status))
    }

    /// Empty the slot.
    pub(crate) fn take(&self) -> SlotTake {
        let mut inner = self.lock();
        SlotTake {
            frame: inner.frame.take(),
            status: inner.status.take(),
            closed: inner.closed,
        }
    }

    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.notify.notify_one();
    }

    fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Resolves once something was published (or the slot closed) since the
    /// last [`Self::take`].
    pub(crate) async fn changed(&self) {
        self.notify.notified().await;
    }
}

/// A stream's decode thread. Dropping it stops the thread (after the AU in
/// progress) and closes the slot.
pub(crate) struct VideoPipe {
    tx: Sender<DecodeCmd>,
    slot: Arc<PresentSlot>,
}

impl VideoPipe {
    pub(crate) fn spawn(zero_copy: bool) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let slot = Arc::new(PresentSlot::default());
        let thread_slot = Arc::clone(&slot);
        std::thread::Builder::new()
            .name("metis-viewer-decode".into())
            .spawn(move || decode_main(rx, &thread_slot, zero_copy))?;
        Ok(Self { tx, slot })
    }

    pub(crate) fn send(&self, cmd: DecodeCmd) {
        // Only fails once the thread is gone; nothing left to decode then.
        let _ = self.tx.send(cmd);
    }

    pub(crate) fn slot(&self) -> Arc<PresentSlot> {
        Arc::clone(&self.slot)
    }
}

impl Drop for VideoPipe {
    fn drop(&mut self) {
        self.slot.close();
    }
}

/// Phase 24 J: reopen when the host wire codec or negotiated size changes
/// (Soft emergency H.264 / ladder fallback must not keep a stale decoder).
pub(crate) fn decoder_needs_reopen(
    info: &DecoderInfo,
    want_codec: RudpCodec,
    video_w: u32,
    video_h: u32,
) -> bool {
    if info.codec != want_codec {
        return true;
    }
    if video_w == 0 || video_h == 0 {
        return false;
    }
    info.width != video_w || info.height != video_h
}

/// Performance prefers NVDEC when an NVIDIA GPU is present; other qualities
/// keep VAAPI-first Auto.
fn open_decoder_for_quality(
    quality: RudpStreamQuality,
    codec: RudpCodec,
    width: u32,
    height: u32,
) -> Option<Box<dyn VideoDecoder>> {
    let opened = if quality == RudpStreamQuality::Performance {
        open_decoder_prefer_nvdec(codec, width, height)
    } else {
        open_decoder(codec, width, height)
    };
    match opened {
        Ok(dec) => Some(dec),
        Err(err) => {
            tracing::warn!(%err, ?codec, width, height, "metis-viewer: no video decoder");
            None
        }
    }
}

#[derive(Clone, Copy)]
struct StreamCfg {
    codec: RudpCodec,
    width: u32,
    height: u32,
    quality: RudpStreamQuality,
}

struct DecodeState<'a> {
    slot: &'a PresentSlot,
    cfg: Option<StreamCfg>,
    dec: Option<Box<dyn VideoDecoder>>,
    zero_copy: bool,
}

impl DecodeState<'_> {
    fn open(&mut self) {
        let Some(cfg) = self.cfg else {
            return;
        };
        self.dec = open_decoder_for_quality(cfg.quality, cfg.codec, cfg.width, cfg.height);
        if let Some(dec) = self.dec.as_mut() {
            dec.set_zero_copy(self.zero_copy);
        }
        self.slot.publish_status(DecoderStatus {
            codec: cfg.codec,
            width: cfg.width,
            height: cfg.height,
            decoder: self.dec.as_ref().map(|d| d.info().decoder_name.clone()),
        });
    }

    fn handle(&mut self, cmd: DecodeCmd) {
        match cmd {
            DecodeCmd::Configure {
                codec,
                width,
                height,
                quality,
            } => {
                self.cfg = Some(StreamCfg {
                    codec,
                    width,
                    height,
                    quality,
                });
                self.open();
            }
            DecodeCmd::Reopen { quality } => {
                if let Some(cfg) = self.cfg.as_mut() {
                    cfg.quality = quality;
                    self.open();
                }
            }
            DecodeCmd::DisableZeroCopy => {
                self.zero_copy = false;
                if let Some(dec) = self.dec.as_mut() {
                    dec.set_zero_copy(false);
                }
            }
            DecodeCmd::Au { codec, data } => self.decode(codec, &data),
        }
    }

    fn decode(&mut self, codec: RudpCodec, data: &[u8]) {
        let Some(cfg) = self.cfg.as_mut() else {
            return;
        };
        let reopen = self
            .dec
            .as_ref()
            .is_none_or(|d| decoder_needs_reopen(d.info(), codec, cfg.width, cfg.height));
        if reopen {
            cfg.codec = codec;
            self.open();
        }
        let (Some(dec), Some(cfg)) = (self.dec.as_mut(), self.cfg.as_mut()) else {
            return;
        };
        let t0 = Instant::now();
        match dec.push_au(data) {
            Ok(Some(frame)) => {
                (cfg.width, cfg.height) = (frame.width(), frame.height());
                let decode_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX);
                self.slot.publish_frame(PresentFrame { frame, decode_us });
            }
            Ok(None) => {}
            Err(err) => tracing::debug!(%err, "metis-viewer: access unit decode failed"),
        }
    }
}

fn decode_main(rx: Receiver<DecodeCmd>, slot: &PresentSlot, zero_copy: bool) {
    let mut state = DecodeState {
        slot,
        cfg: None,
        dec: None,
        zero_copy,
    };
    while let Ok(cmd) = rx.recv() {
        if slot.is_closed() {
            break;
        }
        state.handle(cmd);
    }
}

/// `METIS_VIEWER_ZEROCOPY=0` keeps every frame on the CPU path.
pub(crate) fn zero_copy_requested() -> bool {
    std::env::var("METIS_VIEWER_ZEROCOPY").map_or(true, |v| v != "0")
}

/// Whether dmabuf frames may be imported; latches off for the window once
/// the display rejects a format or an import fails.
pub(crate) struct ZeroCopyGate {
    enabled: bool,
    /// Last (fourcc, modifier) asked about and the display's answer.
    last: Option<(u32, u64, bool)>,
    /// Set when the gate just turned off; read once by [`Self::take_notice`].
    notice: bool,
}

impl ZeroCopyGate {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            last: None,
            notice: false,
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// May a `(fourcc, modifier)` dmabuf be imported? `supported` (the display
    /// format query) runs once per distinct format.
    pub(crate) fn admit(
        &mut self,
        fourcc: u32,
        modifier: u64,
        supported: impl FnOnce() -> bool,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        let ok = match self.last {
            Some((f, m, ok)) if (f, m) == (fourcc, modifier) => ok,
            _ => {
                let ok = supported();
                self.last = Some((fourcc, modifier, ok));
                ok
            }
        };
        if !ok {
            self.disable();
        }
        ok
    }

    /// Turn zero-copy off (import failed).
    pub(crate) fn disable(&mut self) {
        if self.enabled {
            self.enabled = false;
            self.notice = true;
        }
    }

    /// True exactly once after the gate turned off — tell the decoder then.
    pub(crate) fn take_notice(&mut self) -> bool {
        std::mem::take(&mut self.notice)
    }
}

/// How a frame reached the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresentPath {
    ZeroCopy,
    Cpu,
}

impl PresentPath {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ZeroCopy => "zero-copy",
            Self::Cpu => "cpu",
        }
    }
}

/// GTK-side texture builder for one stream window.
pub(crate) struct Presenter {
    gate: ZeroCopyGate,
    color: Option<(ColorInfo, Option<gdk::ColorState>)>,
}

impl Presenter {
    pub(crate) fn new() -> Self {
        Self {
            gate: ZeroCopyGate::new(zero_copy_requested()),
            color: None,
        }
    }

    pub(crate) fn zero_copy_enabled(&self) -> bool {
        self.gate.enabled()
    }

    /// Show `frame` on `picture`. `None` when the frame was dropped (a dmabuf
    /// the display cannot import — later frames arrive as RGBA). Call
    /// [`Self::take_disable_notice`] afterwards.
    pub(crate) fn present(
        &mut self,
        picture: &gtk::Picture,
        frame: DecodedFrame,
    ) -> Option<PresentPath> {
        match frame {
            DecodedFrame::Rgba(f) => {
                picture.set_paintable(Some(&rgba_texture(f)));
                Some(PresentPath::Cpu)
            }
            DecodedFrame::Dmabuf(f) => {
                let display = picture.display();
                let (fourcc, modifier) = (f.fourcc, f.modifier);
                if !self.gate.admit(fourcc, modifier, || {
                    display.dmabuf_formats().contains(fourcc, modifier)
                }) {
                    tracing::warn!(
                        fourcc = format_args!("0x{fourcc:08x}"),
                        modifier = format_args!("0x{modifier:016x}"),
                        "metis-viewer: display cannot import this dmabuf — CPU present"
                    );
                    return None;
                }
                let color = self.color_state(f.color);
                match dmabuf_texture(&display, f, color.as_ref()) {
                    Ok(texture) => {
                        picture.set_paintable(Some(&texture));
                        Some(PresentPath::ZeroCopy)
                    }
                    Err(err) => {
                        tracing::warn!(%err, "metis-viewer: dmabuf import failed — CPU present");
                        self.gate.disable();
                        None
                    }
                }
            }
        }
    }

    /// True once after zero-copy was turned off: send
    /// [`DecodeCmd::DisableZeroCopy`] to the decode thread.
    pub(crate) fn take_disable_notice(&mut self) -> bool {
        self.gate.take_notice()
    }

    fn color_state(&mut self, info: ColorInfo) -> Option<gdk::ColorState> {
        if let Some((cached, state)) = &self.color
            && *cached == info
        {
            return state.clone();
        }
        let state = cicp_color_state(info).or_else(|| cicp_color_state(ColorInfo::METIS_REMOTE));
        self.color = Some((info, state.clone()));
        state
    }
}

fn cicp_color_state(info: ColorInfo) -> Option<gdk::ColorState> {
    let params = gdk::CicpParams::new();
    params.set_color_primaries(info.primaries);
    params.set_transfer_function(info.transfer);
    params.set_matrix_coefficients(info.matrix);
    params.set_range(if info.full_range {
        gdk::CicpRange::Full
    } else {
        gdk::CicpRange::Narrow
    });
    params.build_color_state().ok()
}

fn rgba_texture(f: RgbaFrame) -> gdk::Texture {
    let stride = f.width as usize * 4;
    let (w, h) = (f.width as i32, f.height as i32);
    let bytes = glib::Bytes::from_owned(f.data);
    gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8, &bytes, stride).upcast()
}

fn dmabuf_texture(
    display: &gdk::Display,
    frame: DmabufFrame,
    color: Option<&gdk::ColorState>,
) -> Result<gdk::Texture, glib::Error> {
    let planes: Vec<_> = frame
        .planes()
        .iter()
        .map(|p| (frame.plane_fd(p).as_raw_fd(), p.offset, p.stride))
        .collect();
    let mut builder = gdk::DmabufTextureBuilder::new()
        .set_display(display)
        .set_width(frame.width)
        .set_height(frame.height)
        .set_fourcc(frame.fourcc)
        .set_modifier(frame.modifier)
        .set_n_planes(planes.len() as u32)
        .set_color_state(color);
    for (i, (fd, offset, stride)) in planes.into_iter().enumerate() {
        let i = i as u32;
        // SAFETY: the fd belongs to `frame`, which the release closure keeps
        // alive until GTK no longer uses the texture.
        builder = unsafe { builder.set_fd(i, fd) }
            .set_offset(i, offset)
            .set_stride(i, stride);
    }
    // The surface must outlive the texture. If the build fails GTK may never
    // run the release closure, so take the frame back out here.
    let holder = Arc::new(Mutex::new(Some(frame)));
    let release = Arc::clone(&holder);
    // SAFETY: fds / offsets / strides describe a live exported surface.
    let built = unsafe {
        builder.build_with_release_func(move || {
            drop(
                release
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take(),
            );
        })
    };
    if built.is_err() {
        drop(holder.lock().unwrap_or_else(PoisonError::into_inner).take());
    }
    built
}

#[cfg(test)]
mod tests {
    use super::*;
    use metis_decode::{DecoderBackend, RgbaBuffer};

    fn rgba_frame(seq: u8) -> PresentFrame {
        PresentFrame {
            frame: DecodedFrame::Rgba(RgbaFrame {
                data: RgbaBuffer::from_vec(vec![seq; 4]),
                width: 1,
                height: 1,
                pts_us: 0,
            }),
            decode_us: u64::from(seq),
        }
    }

    #[test]
    fn slot_keeps_latest_and_wakes_only_from_empty() {
        let slot = PresentSlot::default();
        assert!(slot.publish_frame(rgba_frame(1)), "empty → wake");
        assert!(
            !slot.publish_frame(rgba_frame(2)),
            "already pending → no wake"
        );
        let status = DecoderStatus {
            codec: RudpCodec::H264,
            width: 1,
            height: 1,
            decoder: Some("h264".into()),
        };
        assert!(!slot.publish_status(status.clone()));
        let took = slot.take();
        assert_eq!(
            took.frame.map(|f| f.decode_us),
            Some(2),
            "older frame skipped"
        );
        assert_eq!(took.status, Some(status));
        assert!(!took.closed);
        assert!(slot.publish_frame(rgba_frame(3)), "emptied → wake again");
        slot.close();
        assert!(slot.take().closed);
    }

    #[test]
    fn gate_kill_switch_never_queries() {
        let mut gate = ZeroCopyGate::new(false);
        assert!(!gate.admit(1, 2, || panic!("must not query when disabled")));
        assert!(!gate.take_notice(), "never enabled → nothing to tell");
    }

    #[test]
    fn gate_queries_once_per_format_and_latches_off() {
        let mut gate = ZeroCopyGate::new(true);
        let mut queries = 0;
        assert!(gate.admit(1, 2, || {
            queries += 1;
            true
        }));
        assert!(gate.admit(1, 2, || {
            queries += 1;
            true
        }));
        assert_eq!(queries, 1, "cached per (fourcc, modifier)");
        assert!(!gate.take_notice());

        assert!(!gate.admit(1, 3, || false), "unsupported modifier");
        assert!(!gate.enabled());
        assert!(gate.take_notice(), "decoder told once");
        assert!(!gate.take_notice());
        assert!(!gate.admit(1, 2, || true), "stays off");
    }

    #[test]
    fn gate_disable_after_import_failure_notifies_once() {
        let mut gate = ZeroCopyGate::new(true);
        gate.disable();
        gate.disable();
        assert!(gate.take_notice());
        assert!(!gate.take_notice());
    }

    #[test]
    fn decoder_reopen_on_codec_or_size_change() {
        let info = DecoderInfo {
            backend: DecoderBackend::Soft,
            codec: RudpCodec::Hevc,
            decoder_name: "hevc".into(),
            width: 1920,
            height: 1080,
        };
        assert!(decoder_needs_reopen(&info, RudpCodec::H264, 1920, 1080));
        assert!(!decoder_needs_reopen(&info, RudpCodec::Hevc, 1920, 1080));
        assert!(decoder_needs_reopen(&info, RudpCodec::Hevc, 2560, 1440));
        assert!(!decoder_needs_reopen(&info, RudpCodec::Hevc, 0, 0));
    }

    fn decode_one(backend: DecoderBackend, zero_copy: bool, au: &[u8]) -> DecodedFrame {
        let mut dec = metis_decode::open_decoder_with(backend, RudpCodec::H264, 16, 16)
            .expect("decoder open");
        dec.set_zero_copy(zero_copy);
        dec.push_au(au)
            .expect("push")
            .or_else(|| dec.flush().ok().and_then(|mut v| v.pop()))
            .expect("decoded frame")
    }

    /// Real hardware end to end: VAAPI dmabuf → `GdkDmabufTexture`, then a GPU
    /// download must match the software decode. Needs a Wayland/X display and
    /// a VAAPI GPU:
    /// `cargo test -p metis-viewer -- --ignored present_vaapi --nocapture`.
    #[test]
    #[ignore = "needs a display and a VAAPI GPU"]
    fn present_vaapi_dmabuf_zero_copy() {
        gtk::init().expect("gtk init");
        assert!(
            cicp_color_state(ColorInfo::METIS_REMOTE).is_some(),
            "GTK must accept the Metis Remote CICP description"
        );
        let au = metis_decode::testing::encode_tiny_h264().expect("libx264");
        let frame = decode_one(DecoderBackend::Vaapi, true, &au);
        eprintln!("{frame:?}");
        assert!(frame.is_zero_copy());

        let picture = gtk::Picture::new();
        let mut presenter = Presenter {
            gate: ZeroCopyGate::new(true),
            color: None,
        };
        assert_eq!(
            presenter.present(&picture, frame),
            Some(PresentPath::ZeroCopy),
            "display rejected the dmabuf"
        );
        assert!(!presenter.take_disable_notice());
        let texture = picture
            .paintable()
            .and_downcast::<gdk::Texture>()
            .expect("texture");
        assert!(texture.is::<gdk::DmabufTexture>());

        let mut downloader = gdk::TextureDownloader::new(&texture);
        downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (gpu, gpu_stride) = downloader.download_bytes();
        let DecodedFrame::Rgba(cpu) = decode_one(DecoderBackend::Soft, false, &au) else {
            panic!("software decode must be RGBA");
        };
        let center = |px: &[u8], stride: usize| {
            let at = 8 * stride + 8 * 4;
            [px[at], px[at + 1], px[at + 2]]
        };
        let (g, c) = (center(&gpu, gpu_stride), center(&cpu.data, 16 * 4));
        eprintln!("gpu {g:?} cpu {c:?}");
        for (g, c) in g.iter().zip(c) {
            assert!(g.abs_diff(c) <= 4, "colour mismatch gpu {g} vs cpu {c}");
        }
        picture.set_paintable(None::<&gdk::Paintable>);
    }

    #[test]
    fn decode_thread_opens_decodes_and_stops() {
        let pipe = VideoPipe::spawn(false).expect("spawn");
        let slot = pipe.slot();
        pipe.send(DecodeCmd::Configure {
            codec: RudpCodec::H264,
            width: 16,
            height: 16,
            quality: RudpStreamQuality::Medium,
        });
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        let status = loop {
            if let Some(s) = slot.take().status {
                break s;
            }
            assert!(Instant::now() < deadline, "decoder status never arrived");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(status.codec, RudpCodec::H264);
        assert!(status.decoder.is_some(), "auto ladder ends with software");
        drop(pipe);
        assert!(slot.take().closed);
    }
}
