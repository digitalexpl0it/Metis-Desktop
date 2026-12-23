//! Metis Remote encode GPU inventory and choice (Phase 24 J5).
//!
//! The compositor probes every render node once per driver / FFmpeg version
//! (`metis_encode::gpu_probe`, crash-contained in `metis-encode-probe`) and
//! caches the result in `$XDG_CACHE_HOME/metis/encode-gpus.json`. Settings only
//! reads the cache — opening it never wakes a sleeping discrete GPU.
//!
//! [`rank_encode_candidates`] is the single scoring both sides use, so the
//! "Encode plan" line in Settings shows what the host will pick:
//! 1. the preferred codec (then H.264 as the safe interactive fallback),
//! 2. zero-copy NV12 import on the GPU that renders the desktop,
//! 3. that render GPU itself (no PCIe round-trip),
//! 4. minus a penalty for waking a suspended discrete GPU on battery.
//!
//! `rudp.json` `encode_gpu` (`auto` / `integrated` / `discrete` / a render
//! node path) narrows the set; when nothing matches, all GPUs stay eligible
//! and [`EncodeRanking::preference_unmet`] says so.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::rudp::{RudpEncoderBackend, RudpVideoCodec};

/// Bump when the cache layout or probe semantics change (forces a re-probe).
pub const ENCODE_GPU_CACHE_VERSION: u32 = 1;

const SCORE_PREFERRED_CODEC: i32 = 400;
const SCORE_H264_FALLBACK: i32 = 200;
const SCORE_OTHER_CODEC: i32 = 100;
const SCORE_ZERO_COPY: i32 = 40;
const SCORE_RENDER_GPU: i32 = 20;
const PENALTY_SUSPENDED_ON_BATTERY: i32 = -250;

/// `rudp.json` `encode_gpu`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EncodeGpuPreference {
    /// Score every GPU (default).
    #[default]
    Auto,
    /// Only GPUs built into the CPU (battery friendly).
    Integrated,
    /// Only add-in / discrete GPUs (best codecs on hybrid laptops).
    Discrete,
    /// One render node, e.g. `/dev/dri/renderD129`.
    Node(String),
}

impl EncodeGpuPreference {
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }

    pub fn as_config_str(&self) -> &str {
        match self {
            Self::Auto => "auto",
            Self::Integrated => "integrated",
            Self::Discrete => "discrete",
            Self::Node(node) => node,
        }
    }

    /// Lenient parse: unknown values fall back to `auto` (an old Metis must
    /// keep loading a newer `rudp.json`).
    pub fn parse(value: &str) -> Self {
        let value = value.trim();
        match value.to_ascii_lowercase().as_str() {
            "integrated" => Self::Integrated,
            "discrete" => Self::Discrete,
            _ if value.starts_with("/dev/dri/") => Self::Node(value.to_string()),
            _ => Self::Auto,
        }
    }

    fn accepts(&self, gpu: &EncodeGpu) -> bool {
        match self {
            Self::Auto => true,
            Self::Integrated => gpu.integrated,
            Self::Discrete => !gpu.integrated,
            Self::Node(node) => gpu.node == *node,
        }
    }
}

impl Serialize for EncodeGpuPreference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_config_str())
    }
}

impl<'de> Deserialize<'de> for EncodeGpuPreference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Ok(Self::parse(&value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Intel,
    Amd,
    Nvidia,
    #[default]
    Other,
}

impl GpuVendor {
    pub fn from_pci(vendor_id: u16) -> Self {
        match vendor_id {
            0x8086 => Self::Intel,
            0x1002 | 0x1022 => Self::Amd,
            0x10de => Self::Nvidia,
            _ => Self::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Intel => "Intel",
            Self::Amd => "AMD",
            Self::Nvidia => "NVIDIA",
            Self::Other => "GPU",
        }
    }
}

/// What invalidates a GPU's cached probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EncodeGpuKey {
    /// `vendor:device`, lower-case hex (`8086:9bc4`).
    pub pci_id: String,
    /// Kernel driver (`i915`, `xe`, `amdgpu`, `nvidia`, …).
    pub driver: String,
    /// Module version when the driver has one, else the kernel release.
    pub driver_version: String,
    /// `av_version_info()` of the FFmpeg the probe linked.
    pub ffmpeg_version: String,
}

/// One render node's encode capabilities.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodeGpu {
    /// Render node path (`/dev/dri/renderD128`).
    pub node: String,
    /// Marketing name from `pci.ids` when available, else vendor + PCI id.
    pub name: String,
    #[serde(default)]
    pub vendor: GpuVendor,
    pub key: EncodeGpuKey,
    /// Built into the CPU (shares system memory).
    #[serde(default)]
    pub integrated: bool,
    /// Firmware's boot display GPU.
    #[serde(default)]
    pub boot_vga: bool,
    /// Codecs that open on VAAPI / NVENC on this GPU.
    #[serde(default)]
    pub vaapi: Vec<RudpVideoCodec>,
    #[serde(default)]
    pub nvenc: Vec<RudpVideoCodec>,
    /// VAAPI codecs that import the compositor's NV12 export without a copy.
    #[serde(default)]
    pub nv12_zero_copy: Vec<RudpVideoCodec>,
    /// VAAPI video processor works (`scale_vaapi`: XRGB zero-copy).
    #[serde(default)]
    pub vpp: bool,
    /// Unix seconds of the probe.
    #[serde(default)]
    pub probed_unix: u64,
}

impl EncodeGpu {
    pub fn codecs(&self, backend: RudpEncoderBackend) -> &[RudpVideoCodec] {
        match backend {
            RudpEncoderBackend::Vaapi => &self.vaapi,
            RudpEncoderBackend::Nvenc => &self.nvenc,
            RudpEncoderBackend::Auto | RudpEncoderBackend::Soft => &[],
        }
    }

    pub fn can_encode(&self) -> bool {
        !self.vaapi.is_empty() || !self.nvenc.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EncodeGpuCache {
    pub version: u32,
    /// Render node the compositor used when it last refreshed the cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_node: Option<String>,
    #[serde(default)]
    pub gpus: Vec<EncodeGpu>,
}

impl EncodeGpuCache {
    pub fn new(render_node: Option<String>, gpus: Vec<EncodeGpu>) -> Self {
        Self {
            version: ENCODE_GPU_CACHE_VERSION,
            render_node,
            gpus,
        }
    }

    pub fn find(&self, node: &str, key: &EncodeGpuKey) -> Option<&EncodeGpu> {
        self.gpus.iter().find(|g| g.node == node && g.key == *key)
    }
}

/// `$XDG_CACHE_HOME/metis/encode-gpus.json`.
pub fn encode_gpu_cache_path() -> PathBuf {
    cache_dir().join("encode-gpus.json")
}

fn cache_dir() -> PathBuf {
    directories::ProjectDirs::from("com", "metis", "metis")
        .map(|dirs| dirs.cache_dir().to_path_buf())
        .unwrap_or_else(|| {
            std::env::var("HOME")
                .map(|h| PathBuf::from(h).join(".cache/metis"))
                .unwrap_or_else(|_| PathBuf::from(".cache/metis"))
        })
}

/// Cached probe, or `None` when missing, unreadable or from another cache
/// version.
pub fn load_encode_gpu_cache() -> Option<EncodeGpuCache> {
    load_encode_gpu_cache_at(&encode_gpu_cache_path())
}

pub fn load_encode_gpu_cache_at(path: &Path) -> Option<EncodeGpuCache> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<EncodeGpuCache>(&text) {
        Ok(cache) if cache.version == ENCODE_GPU_CACHE_VERSION => Some(cache),
        Ok(_) => None,
        Err(err) => {
            tracing::warn!(%err, path = %path.display(), "encode-gpus.json unreadable — re-probing");
            None
        }
    }
}

/// Write atomically; skipped when the content is unchanged.
pub fn save_encode_gpu_cache(cache: &EncodeGpuCache) -> std::io::Result<()> {
    save_encode_gpu_cache_at(&encode_gpu_cache_path(), cache)
}

pub fn save_encode_gpu_cache_at(path: &Path, cache: &EncodeGpuCache) -> std::io::Result<()> {
    if load_encode_gpu_cache_at(path).as_ref() == Some(cache) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::persist::write_json_atomic(path, cache)
}

/// Runtime power state of the GPU behind `node` is `suspended` (reading
/// sysfs does not wake it).
pub fn gpu_runtime_suspended(node: &str) -> bool {
    let Some(name) = Path::new(node).file_name() else {
        return false;
    };
    let status = Path::new("/sys/class/drm")
        .join(name)
        .join("device/power/runtime_status");
    std::fs::read_to_string(status).is_ok_and(|s| s.trim() == "suspended")
}

/// True when a battery is present and no mains adapter reports `online`.
pub fn on_battery_power() -> bool {
    on_battery_power_at(Path::new("/sys/class/power_supply"))
}

fn on_battery_power_at(root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    let mut battery = false;
    for entry in entries.flatten() {
        let dir = entry.path();
        let kind = std::fs::read_to_string(dir.join("type")).unwrap_or_default();
        match kind.trim() {
            "Mains" | "USB" => {
                if std::fs::read_to_string(dir.join("online")).is_ok_and(|v| v.trim() == "1") {
                    return false;
                }
            }
            "Battery" => battery = true,
            _ => {}
        }
    }
    battery
}

/// Inputs to [`rank_encode_candidates`] that are not in the cache.
#[derive(Debug, Clone, Copy)]
pub struct EncodeScoreInput<'a> {
    pub backend: RudpEncoderBackend,
    pub codec: RudpVideoCodec,
    pub preference: &'a EncodeGpuPreference,
    /// GPU that renders the desktop (and owns the export buffers).
    pub render_node: Option<&'a str>,
    pub on_battery: bool,
    /// Render nodes whose GPU is runtime-suspended right now.
    pub suspended: &'a [String],
}

/// How frames reach a candidate encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeCopyPath {
    /// The encoder imports the compositor's buffer (no copy).
    ZeroCopy,
    /// One NV12 copy into the encoder's memory.
    Upload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeReason {
    PreferredCodec,
    /// Preferred codec unavailable here; H.264 is the interactive fallback.
    H264Fallback,
    OtherCodec,
    ZeroCopy,
    RenderGpu,
    SuspendedOnBattery,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EncodeCandidate {
    pub node: String,
    pub gpu_name: String,
    pub integrated: bool,
    pub backend: RudpEncoderBackend,
    pub codec: RudpVideoCodec,
    pub path: EncodeCopyPath,
    pub score: i32,
    pub reasons: Vec<EncodeReason>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct EncodeRanking {
    /// Best first. Empty when no probed GPU encodes (Software only).
    pub candidates: Vec<EncodeCandidate>,
    /// `encode_gpu` matched no GPU that encodes; every GPU was scored.
    pub preference_unmet: bool,
}

impl EncodeRanking {
    pub fn best(&self) -> Option<&EncodeCandidate> {
        self.candidates.first()
    }
}

/// Score every `(gpu, backend, codec)` the probe found; best first, ties in
/// cache order.
pub fn rank_encode_candidates(gpus: &[EncodeGpu], input: &EncodeScoreInput<'_>) -> EncodeRanking {
    let backends: &[RudpEncoderBackend] = match input.backend {
        RudpEncoderBackend::Auto => &[RudpEncoderBackend::Nvenc, RudpEncoderBackend::Vaapi],
        RudpEncoderBackend::Vaapi => &[RudpEncoderBackend::Vaapi],
        RudpEncoderBackend::Nvenc => &[RudpEncoderBackend::Nvenc],
        RudpEncoderBackend::Soft => return EncodeRanking::default(),
    };
    let encodes = |g: &&EncodeGpu| backends.iter().any(|b| !g.codecs(*b).is_empty());
    let eligible: Vec<&EncodeGpu> = gpus.iter().filter(encodes).collect();
    let preferred: Vec<&EncodeGpu> = eligible
        .iter()
        .copied()
        .filter(|g| input.preference.accepts(g))
        .collect();
    let preference_unmet = !input.preference.is_auto() && preferred.is_empty();
    let pool = if preferred.is_empty() {
        eligible
    } else {
        preferred
    };

    let mut candidates = Vec::new();
    for gpu in pool {
        let is_render = input.render_node == Some(gpu.node.as_str());
        let sleeping = !gpu.integrated && input.on_battery && input.suspended.contains(&gpu.node);
        for &backend in backends {
            for &codec in gpu.codecs(backend) {
                let mut score = 0;
                let mut reasons = Vec::new();
                if codec == input.codec {
                    score += SCORE_PREFERRED_CODEC;
                    reasons.push(EncodeReason::PreferredCodec);
                } else if codec == RudpVideoCodec::H264 {
                    score += SCORE_H264_FALLBACK;
                    reasons.push(EncodeReason::H264Fallback);
                } else {
                    score += SCORE_OTHER_CODEC;
                    reasons.push(EncodeReason::OtherCodec);
                }
                let zero_copy = is_render
                    && backend == RudpEncoderBackend::Vaapi
                    && gpu.nv12_zero_copy.contains(&codec);
                if zero_copy {
                    score += SCORE_ZERO_COPY;
                    reasons.push(EncodeReason::ZeroCopy);
                }
                if is_render {
                    score += SCORE_RENDER_GPU;
                    reasons.push(EncodeReason::RenderGpu);
                }
                if sleeping {
                    score += PENALTY_SUSPENDED_ON_BATTERY;
                    reasons.push(EncodeReason::SuspendedOnBattery);
                }
                candidates.push(EncodeCandidate {
                    node: gpu.node.clone(),
                    gpu_name: gpu.name.clone(),
                    integrated: gpu.integrated,
                    backend,
                    codec,
                    path: if zero_copy {
                        EncodeCopyPath::ZeroCopy
                    } else {
                        EncodeCopyPath::Upload
                    },
                    score,
                    reasons,
                });
            }
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.score));
    EncodeRanking {
        candidates,
        preference_unmet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTEL: &str = "/dev/dri/renderD129";
    const NVIDIA: &str = "/dev/dri/renderD128";

    fn gpu(node: &str, vendor: GpuVendor, integrated: bool) -> EncodeGpu {
        EncodeGpu {
            node: node.into(),
            name: format!("{} test", vendor.label()),
            vendor,
            key: EncodeGpuKey::default(),
            integrated,
            boot_vga: integrated,
            vaapi: Vec::new(),
            nvenc: Vec::new(),
            nv12_zero_copy: Vec::new(),
            vpp: false,
            probed_unix: 0,
        }
    }

    /// This laptop: Intel Comet Lake (H.264 VAAPI, NV12 import, no VPP) +
    /// NVIDIA (NVENC H.264/HEVC).
    fn hybrid_laptop() -> Vec<EncodeGpu> {
        let mut nvidia = gpu(NVIDIA, GpuVendor::Nvidia, false);
        nvidia.nvenc = vec![RudpVideoCodec::H264, RudpVideoCodec::Hevc];
        let mut intel = gpu(INTEL, GpuVendor::Intel, true);
        intel.vaapi = vec![RudpVideoCodec::H264];
        intel.nv12_zero_copy = vec![RudpVideoCodec::H264];
        vec![nvidia, intel]
    }

    fn input<'a>(
        codec: RudpVideoCodec,
        preference: &'a EncodeGpuPreference,
        suspended: &'a [String],
        on_battery: bool,
    ) -> EncodeScoreInput<'a> {
        EncodeScoreInput {
            backend: RudpEncoderBackend::Auto,
            codec,
            preference,
            render_node: Some(INTEL),
            on_battery,
            suspended,
        }
    }

    fn best(r: &EncodeRanking) -> (&str, RudpEncoderBackend, RudpVideoCodec) {
        let c = r.best().expect("candidate");
        (c.node.as_str(), c.backend, c.codec)
    }

    #[test]
    fn h264_prefers_zero_copy_on_render_gpu() {
        let auto = EncodeGpuPreference::Auto;
        let r = rank_encode_candidates(
            &hybrid_laptop(),
            &input(RudpVideoCodec::H264, &auto, &[], false),
        );
        assert_eq!(
            best(&r),
            (INTEL, RudpEncoderBackend::Vaapi, RudpVideoCodec::H264)
        );
        let top = r.best().expect("candidate");
        assert_eq!(top.path, EncodeCopyPath::ZeroCopy);
        assert!(top.reasons.contains(&EncodeReason::RenderGpu));
        // NVENC H.264 is the runner-up (one upload).
        assert_eq!(r.candidates[1].backend, RudpEncoderBackend::Nvenc);
        assert_eq!(r.candidates[1].path, EncodeCopyPath::Upload);
    }

    #[test]
    fn hevc_goes_to_the_gpu_that_has_it() {
        let auto = EncodeGpuPreference::Auto;
        let r = rank_encode_candidates(
            &hybrid_laptop(),
            &input(RudpVideoCodec::Hevc, &auto, &[], false),
        );
        assert_eq!(
            best(&r),
            (NVIDIA, RudpEncoderBackend::Nvenc, RudpVideoCodec::Hevc)
        );
    }

    #[test]
    fn sleeping_dgpu_on_battery_loses_to_igpu_h264() {
        let auto = EncodeGpuPreference::Auto;
        let suspended = vec![NVIDIA.to_string()];
        let r = rank_encode_candidates(
            &hybrid_laptop(),
            &input(RudpVideoCodec::Hevc, &auto, &suspended, true),
        );
        assert_eq!(
            best(&r),
            (INTEL, RudpEncoderBackend::Vaapi, RudpVideoCodec::H264)
        );
        // Plugged in, the sleeping dGPU still wins HEVC.
        let r = rank_encode_candidates(
            &hybrid_laptop(),
            &input(RudpVideoCodec::Hevc, &auto, &suspended, false),
        );
        assert_eq!(best(&r).0, NVIDIA);
    }

    #[test]
    fn preference_narrows_and_reports_unmet() {
        let discrete = EncodeGpuPreference::Discrete;
        let r = rank_encode_candidates(
            &hybrid_laptop(),
            &input(RudpVideoCodec::H264, &discrete, &[], false),
        );
        assert!(r.candidates.iter().all(|c| c.node == NVIDIA));
        assert!(!r.preference_unmet);

        let node = EncodeGpuPreference::Node("/dev/dri/renderD200".into());
        let r = rank_encode_candidates(
            &hybrid_laptop(),
            &input(RudpVideoCodec::H264, &node, &[], false),
        );
        assert!(r.preference_unmet);
        assert_eq!(best(&r).0, INTEL);
    }

    #[test]
    fn explicit_backend_and_soft_restrict() {
        let auto = EncodeGpuPreference::Auto;
        let mut i = input(RudpVideoCodec::H264, &auto, &[], false);
        i.backend = RudpEncoderBackend::Nvenc;
        let r = rank_encode_candidates(&hybrid_laptop(), &i);
        assert!(
            r.candidates
                .iter()
                .all(|c| c.backend == RudpEncoderBackend::Nvenc)
        );
        i.backend = RudpEncoderBackend::Soft;
        assert!(
            rank_encode_candidates(&hybrid_laptop(), &i)
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn single_dgpu_desktop_uses_it_for_everything() {
        let mut amd = gpu("/dev/dri/renderD128", GpuVendor::Amd, false);
        amd.vaapi = vec![
            RudpVideoCodec::H264,
            RudpVideoCodec::Hevc,
            RudpVideoCodec::Av1,
        ];
        amd.nv12_zero_copy = vec![RudpVideoCodec::H264];
        amd.vpp = true;
        let auto = EncodeGpuPreference::Auto;
        let mut i = input(RudpVideoCodec::Av1, &auto, &[], false);
        i.render_node = Some("/dev/dri/renderD128");
        let r = rank_encode_candidates(&[amd], &i);
        assert_eq!(best(&r).2, RudpVideoCodec::Av1);
        assert_eq!(r.candidates.len(), 3);
    }

    #[test]
    fn preference_serde_is_a_plain_string() {
        for (json, want) in [
            ("\"auto\"", EncodeGpuPreference::Auto),
            ("\"integrated\"", EncodeGpuPreference::Integrated),
            ("\"Discrete\"", EncodeGpuPreference::Discrete),
            (
                "\"/dev/dri/renderD129\"",
                EncodeGpuPreference::Node("/dev/dri/renderD129".into()),
            ),
            ("\"from-the-future\"", EncodeGpuPreference::Auto),
        ] {
            let got: EncodeGpuPreference = serde_json::from_str(json).expect("parse");
            assert_eq!(got, want, "{json}");
        }
        let json = serde_json::to_string(&EncodeGpuPreference::Node("/dev/dri/renderD129".into()))
            .expect("ser");
        assert_eq!(json, "\"/dev/dri/renderD129\"");
    }

    #[test]
    fn cache_round_trips_and_skips_identical_writes() {
        let dir = std::env::temp_dir().join(format!("metis-encode-gpus-{}", std::process::id()));
        let path = dir.join("encode-gpus.json");
        let cache = EncodeGpuCache::new(Some(INTEL.into()), hybrid_laptop());
        save_encode_gpu_cache_at(&path, &cache).expect("save");
        assert_eq!(load_encode_gpu_cache_at(&path), Some(cache.clone()));
        let before = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        std::thread::sleep(std::time::Duration::from_millis(20));
        save_encode_gpu_cache_at(&path, &cache).expect("save again");
        let after = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        assert_eq!(before, after, "unchanged cache must not be rewritten");

        let stale = serde_json::json!({ "version": 0, "gpus": [] });
        std::fs::write(&path, stale.to_string()).expect("write stale");
        assert_eq!(load_encode_gpu_cache_at(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn battery_detection_reads_power_supply_types() {
        let root = std::env::temp_dir().join(format!("metis-psu-{}", std::process::id()));
        let mk = |name: &str, kind: &str, online: Option<&str>| {
            let d = root.join(name);
            std::fs::create_dir_all(&d).expect("mkdir");
            std::fs::write(d.join("type"), kind).expect("type");
            if let Some(v) = online {
                std::fs::write(d.join("online"), v).expect("online");
            }
        };
        mk("BAT0", "Battery\n", None);
        mk("AC", "Mains\n", Some("0\n"));
        assert!(on_battery_power_at(&root));
        mk("AC", "Mains\n", Some("1\n"));
        assert!(!on_battery_power_at(&root));
        let _ = std::fs::remove_dir_all(&root);
        // Desktop: no battery at all.
        assert!(!on_battery_power_at(&root));
    }
}
