//! Per-GPU encode capability probe and the scored encode ladder (Phase 24 J5).
//!
//! [`refresh_encode_gpus`] walks every DRM render node, reads what sysfs knows
//! (PCI ids, driver, integrated / discrete, boot VGA) and asks the isolated
//! `metis-encode-probe` which codecs open on each backend and whether the
//! VAAPI video processor works. Results are cached per GPU in
//! `$XDG_CACHE_HOME/metis/encode-gpus.json` keyed by PCI id + driver version +
//! FFmpeg version, so a sleeping discrete GPU is woken once per driver update,
//! not per connection.
//!
//! [`plan_encode`] turns the cache into the ordered ladder the worker walks,
//! using `metis_config::rank_encode_candidates` (the same scoring Settings
//! shows). Without probe data it falls back to the vendor ladder of
//! [`crate::encode_ladder`].

use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use metis_config::{
    EncodeCandidate, EncodeGpu, EncodeGpuCache, EncodeGpuKey, EncodeGpuPreference, EncodeRanking,
    EncodeScoreInput, GpuVendor, RudpEncoderBackend, RudpVideoCodec,
};

use crate::detect::{EncodeAttempt, encode_ladder};
use crate::ffmpeg_enc::nv12_import_verified;
use crate::probe::{probe_encoder_open, probe_vaapi_vpp};
use crate::types::{EncoderBackend, EncoderConfig, RudpCodec};

const ALL_CODECS: [RudpCodec; 3] = [RudpCodec::H264, RudpCodec::Hevc, RudpCodec::Av1];
/// AMD APUs carve their "VRAM" out of system memory; anything this small is
/// treated as integrated (dGPUs ship with 4 GiB and up).
const AMD_APU_VRAM_MAX: u64 = 2 << 30;

/// What sysfs says about one render node (no GPU access, never wakes it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDevice {
    pub node: PathBuf,
    pub vendor_id: u16,
    pub device_id: u16,
    pub driver: String,
    pub driver_version: String,
    pub integrated: bool,
    pub boot_vga: bool,
    pub name: String,
}

impl GpuDevice {
    pub fn vendor(&self) -> GpuVendor {
        GpuVendor::from_pci(self.vendor_id)
    }

    fn key(&self, ffmpeg_version: &str) -> EncodeGpuKey {
        EncodeGpuKey {
            pci_id: format!("{:04x}:{:04x}", self.vendor_id, self.device_id),
            driver: self.driver.clone(),
            driver_version: self.driver_version.clone(),
            ffmpeg_version: ffmpeg_version.to_string(),
        }
    }

    /// Backends worth probing: NVENC on the NVIDIA driver, VAAPI elsewhere
    /// (NVIDIA's VAAPI shim does not encode).
    fn backends(&self) -> &'static [EncoderBackend] {
        if self.vendor() == GpuVendor::Nvidia && self.driver == "nvidia" {
            &[EncoderBackend::Nvenc]
        } else {
            &[EncoderBackend::Vaapi]
        }
    }
}

/// Every `/dev/dri/renderD*` with its sysfs facts, sorted by node.
pub fn enumerate_gpus() -> Vec<GpuDevice> {
    enumerate_gpus_at(Path::new("/dev/dri"), Path::new("/sys/class/drm"))
}

fn enumerate_gpus_at(dev_root: &Path, sys_root: &Path) -> Vec<GpuDevice> {
    let Ok(entries) = std::fs::read_dir(dev_root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("renderD"))
        .collect();
    names.sort();
    let pci_ids = PciIds::load();
    names
        .into_iter()
        .filter_map(|name| read_device(&dev_root.join(&name), &sys_root.join(&name), &pci_ids))
        .collect()
}

fn read_device(node: &Path, sys: &Path, pci_ids: &PciIds) -> Option<GpuDevice> {
    let device = sys.join("device");
    let vendor_id = read_hex(&device.join("vendor"))?;
    let device_id = read_hex(&device.join("device")).unwrap_or(0);
    let driver = std::fs::read_link(device.join("driver"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let driver_version =
        std::fs::read_to_string(Path::new("/sys/module").join(&driver).join("version"))
            .or_else(|_| std::fs::read_to_string("/proc/sys/kernel/osrelease"))
            .map(|v| v.trim().to_string())
            .unwrap_or_default();
    let boot_vga = std::fs::read_to_string(device.join("boot_vga")).is_ok_and(|v| v.trim() == "1");
    let pci_bus = std::fs::canonicalize(&device)
        .ok()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).and_then(pci_bus));
    let vram = std::fs::read_to_string(device.join("mem_info_vram_total"))
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok());
    let integrated = is_integrated(vendor_id, pci_bus, vram);
    let vendor = GpuVendor::from_pci(vendor_id);
    let name = pci_ids
        .device_name(vendor_id, device_id)
        .map(|n| {
            if n.to_ascii_lowercase()
                .contains(&vendor.label().to_ascii_lowercase())
            {
                n
            } else {
                format!("{} {n}", vendor.label())
            }
        })
        .unwrap_or_else(|| format!("{} GPU ({vendor_id:04x}:{device_id:04x})", vendor.label()));
    Some(GpuDevice {
        node: node.to_path_buf(),
        vendor_id,
        device_id,
        driver,
        driver_version,
        integrated,
        boot_vga,
        name,
    })
}

fn read_hex(path: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(path).ok()?;
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

/// Bus number of a PCI address `dddd:bb:dd.f`.
fn pci_bus(address: &str) -> Option<u8> {
    let mut parts = address.split(':');
    let _domain = parts.next()?;
    u8::from_str_radix(parts.next()?, 16).ok()
}

/// Integrated GPUs sit on the root PCI bus (Intel iGPUs are always
/// `00:02.0`); NVIDIA has none we encode on; AMD APUs are told apart by
/// their small carved-out VRAM.
fn is_integrated(vendor_id: u16, pci_bus: Option<u8>, vram_bytes: Option<u64>) -> bool {
    match (GpuVendor::from_pci(vendor_id), vram_bytes) {
        (GpuVendor::Nvidia, _) => false,
        (GpuVendor::Amd, Some(vram)) => vram <= AMD_APU_VRAM_MAX,
        _ => pci_bus == Some(0),
    }
}

/// Lazy `pci.ids` lookup (hwdata / pciutils); missing on minimal systems.
struct PciIds(Option<String>);

impl PciIds {
    fn load() -> Self {
        const PATHS: [&str; 4] = [
            "/usr/share/hwdata/pci.ids",
            "/usr/share/misc/pci.ids",
            "/usr/share/pci.ids",
            "/run/current-system/sw/share/hwdata/pci.ids",
        ];
        Self(PATHS.iter().find_map(|p| std::fs::read_to_string(p).ok()))
    }

    fn device_name(&self, vendor_id: u16, device_id: u16) -> Option<String> {
        let text = self.0.as_deref()?;
        let vendor = format!("{vendor_id:04x}  ");
        let device = format!("\t{device_id:04x}  ");
        let mut in_vendor = false;
        for line in text.lines() {
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            if !line.starts_with('\t') {
                if in_vendor {
                    return None;
                }
                in_vendor = line.starts_with(&vendor);
            } else if in_vendor && let Some(name) = line.strip_prefix(&device) {
                return Some(name.trim().to_string());
            }
        }
        None
    }
}

/// `av_version_info()` of the linked FFmpeg.
pub fn ffmpeg_version() -> String {
    // SAFETY: returns a static NUL-terminated string.
    unsafe {
        let ptr = ffmpeg_next::ffi::av_version_info();
        if ptr.is_null() {
            return String::new();
        }
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

pub(crate) fn to_config_codec(codec: RudpCodec) -> RudpVideoCodec {
    match codec {
        RudpCodec::H264 => RudpVideoCodec::H264,
        RudpCodec::Hevc => RudpVideoCodec::Hevc,
        RudpCodec::Av1 => RudpVideoCodec::Av1,
    }
}

pub(crate) fn from_config_codec(codec: RudpVideoCodec) -> RudpCodec {
    match codec {
        RudpVideoCodec::H264 => RudpCodec::H264,
        RudpVideoCodec::Hevc => RudpCodec::Hevc,
        RudpVideoCodec::Av1 => RudpCodec::Av1,
    }
}

pub(crate) fn to_config_backend(backend: EncoderBackend) -> RudpEncoderBackend {
    match backend {
        EncoderBackend::Auto => RudpEncoderBackend::Auto,
        EncoderBackend::Vaapi => RudpEncoderBackend::Vaapi,
        EncoderBackend::Nvenc => RudpEncoderBackend::Nvenc,
        EncoderBackend::Soft => RudpEncoderBackend::Soft,
    }
}

pub(crate) fn from_config_backend(backend: RudpEncoderBackend) -> EncoderBackend {
    match backend {
        RudpEncoderBackend::Auto => EncoderBackend::Auto,
        RudpEncoderBackend::Vaapi => EncoderBackend::Vaapi,
        RudpEncoderBackend::Nvenc => EncoderBackend::Nvenc,
        RudpEncoderBackend::Soft => EncoderBackend::Soft,
    }
}

/// Probe one GPU through `metis-encode-probe` children (wakes it).
pub fn probe_gpu(device: &GpuDevice, ffmpeg_version: &str) -> EncodeGpu {
    let node = device.node.to_string_lossy().into_owned();
    let mut gpu = EncodeGpu {
        node: node.clone(),
        name: device.name.clone(),
        vendor: device.vendor(),
        key: device.key(ffmpeg_version),
        integrated: device.integrated,
        boot_vga: device.boot_vga,
        vaapi: Vec::new(),
        nvenc: Vec::new(),
        nv12_zero_copy: Vec::new(),
        vpp: false,
        probed_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    };
    for &backend in device.backends() {
        let opened: Vec<RudpCodec> = ALL_CODECS
            .into_iter()
            .filter(|&codec| {
                let cfg = EncoderConfig {
                    backend,
                    codec,
                    width: 256,
                    height: 144,
                    fps_hint: 30,
                    bitrate_kbps: 2_000,
                    gop_secs: 0,
                };
                probe_encoder_open(&cfg, &node)
            })
            .collect();
        let codecs: Vec<RudpVideoCodec> = opened.iter().copied().map(to_config_codec).collect();
        match backend {
            EncoderBackend::Nvenc => gpu.nvenc = codecs,
            _ => {
                gpu.nv12_zero_copy = opened
                    .iter()
                    .copied()
                    .filter(|&c| nv12_import_verified(c))
                    .map(to_config_codec)
                    .collect();
                gpu.vpp = !codecs.is_empty() && probe_vaapi_vpp(&node);
                gpu.vaapi = codecs;
            }
        }
    }
    tracing::info!(
        node = %gpu.node,
        name = %gpu.name,
        integrated = gpu.integrated,
        vaapi = ?gpu.vaapi,
        nvenc = ?gpu.nvenc,
        nv12_zero_copy = ?gpu.nv12_zero_copy,
        vpp = gpu.vpp,
        "metis-encode: GPU probed"
    );
    gpu
}

/// Result of the last refresh in this process (probing is not repeated per
/// encoder open; `force` or a new process re-checks the cache keys).
static REFRESHED: Mutex<Option<EncodeGpuCache>> = Mutex::new(None);

/// Cached GPU inventory, probing GPUs whose key (PCI id, driver version,
/// FFmpeg version) changed or that are new. `force` re-probes everything.
pub fn refresh_encode_gpus(render_node: &str, force: bool) -> EncodeGpuCache {
    let mut memo = REFRESHED.lock().unwrap_or_else(|p| p.into_inner());
    if !force
        && let Some(cache) = memo.as_ref()
        && cache.render_node.as_deref() == Some(render_node)
    {
        return cache.clone();
    }
    let ffmpeg = ffmpeg_version();
    let previous = if force {
        None
    } else {
        metis_config::load_encode_gpu_cache()
    };
    let gpus: Vec<EncodeGpu> = enumerate_gpus()
        .iter()
        .map(|device| {
            let node = device.node.to_string_lossy();
            match previous
                .as_ref()
                .and_then(|c| c.find(&node, &device.key(&ffmpeg)))
            {
                Some(hit) => hit.clone(),
                None => probe_gpu(device, &ffmpeg),
            }
        })
        .collect();
    let cache = EncodeGpuCache::new(Some(render_node.to_string()), gpus);
    if let Err(err) = metis_config::save_encode_gpu_cache(&cache) {
        tracing::warn!(%err, "metis-encode: could not write encode-gpus.json");
    }
    *memo = Some(cache.clone());
    cache
}

/// The ladder the encode worker walks, and why it starts where it does.
#[derive(Debug, Clone)]
pub struct EncodePlan {
    pub ladder: Vec<EncodeAttempt>,
    /// Scored choice (first hardware rung), when probe data exists.
    pub ranking: EncodeRanking,
    /// `true` when the ladder came from probe data, `false` for the vendor
    /// fallback.
    pub scored: bool,
}

impl EncodePlan {
    pub fn best(&self) -> Option<&EncodeCandidate> {
        self.ranking.best()
    }
}

/// Plan the encode for `requested` / `preferred`: refresh the probe cache
/// (cheap when warm), score it, and build the ladder with today's software
/// rungs at the end. Soft stays CPU-only; explicit backends stay
/// hardware-only.
pub fn plan_encode(
    requested: EncoderBackend,
    preferred: RudpCodec,
    render_node: &str,
    preference: &EncodeGpuPreference,
) -> EncodePlan {
    if requested == EncoderBackend::Soft {
        return EncodePlan {
            ladder: encode_ladder(requested, preferred, render_node),
            ranking: EncodeRanking::default(),
            scored: false,
        };
    }
    let cache = refresh_encode_gpus(render_node, false);
    let suspended: Vec<String> = cache
        .gpus
        .iter()
        .filter(|g| metis_config::gpu_runtime_suspended(&g.node))
        .map(|g| g.node.clone())
        .collect();
    let ranking = metis_config::rank_encode_candidates(
        &cache.gpus,
        &EncodeScoreInput {
            backend: to_config_backend(requested),
            codec: to_config_codec(preferred),
            preference,
            render_node: Some(render_node),
            on_battery: metis_config::on_battery_power(),
            suspended: &suspended,
        },
    );
    if ranking.candidates.is_empty() {
        return EncodePlan {
            ladder: encode_ladder(requested, preferred, render_node),
            ranking,
            scored: false,
        };
    }
    EncodePlan {
        ladder: ladder_from_ranking(requested, preferred, render_node, &ranking),
        ranking,
        scored: true,
    }
}

/// Scored hardware rungs plus the software rungs of the vendor ladder:
/// Auto + AV1 → hardware AV1, software AV1, then the rest; Auto otherwise →
/// software H.264 last; explicit hardware backends → no software.
fn ladder_from_ranking(
    requested: EncoderBackend,
    preferred: RudpCodec,
    render_node: &str,
    ranking: &EncodeRanking,
) -> Vec<EncodeAttempt> {
    let rung = |c: &EncodeCandidate| EncodeAttempt {
        backend: from_config_backend(c.backend),
        codec: from_config_codec(c.codec),
        device: PathBuf::from(&c.node),
    };
    let soft = |codec| EncodeAttempt {
        backend: EncoderBackend::Soft,
        codec,
        device: PathBuf::from(render_node),
    };
    let auto = requested == EncoderBackend::Auto;
    let mut out = Vec::with_capacity(ranking.candidates.len() + 1);
    if auto && preferred == RudpCodec::Av1 {
        let (av1, rest): (Vec<_>, Vec<_>) = ranking
            .candidates
            .iter()
            .partition(|c| c.codec == RudpVideoCodec::Av1);
        out.extend(av1.into_iter().map(rung));
        out.push(soft(RudpCodec::Av1));
        out.extend(rest.into_iter().map(rung));
    } else {
        out.extend(ranking.candidates.iter().map(rung));
        if auto {
            out.push(soft(RudpCodec::H264));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use metis_config::{EncodeCopyPath, EncodeReason};

    use super::*;

    fn candidate(
        node: &str,
        backend: RudpEncoderBackend,
        codec: RudpVideoCodec,
    ) -> EncodeCandidate {
        EncodeCandidate {
            node: node.into(),
            gpu_name: "test".into(),
            integrated: false,
            backend,
            codec,
            path: EncodeCopyPath::Upload,
            score: 0,
            reasons: vec![EncodeReason::PreferredCodec],
        }
    }

    fn pairs(l: &[EncodeAttempt]) -> Vec<(EncoderBackend, RudpCodec)> {
        l.iter().map(|a| (a.backend, a.codec)).collect()
    }

    #[test]
    fn ladder_keeps_soft_rules() {
        let ranking = EncodeRanking {
            candidates: vec![
                candidate(
                    "/dev/dri/renderD129",
                    RudpEncoderBackend::Vaapi,
                    RudpVideoCodec::H264,
                ),
                candidate(
                    "/dev/dri/renderD128",
                    RudpEncoderBackend::Nvenc,
                    RudpVideoCodec::H264,
                ),
            ],
            preference_unmet: false,
        };
        let l = ladder_from_ranking(
            EncoderBackend::Auto,
            RudpCodec::H264,
            "/dev/dri/renderD129",
            &ranking,
        );
        assert_eq!(
            pairs(&l),
            vec![
                (EncoderBackend::Vaapi, RudpCodec::H264),
                (EncoderBackend::Nvenc, RudpCodec::H264),
                (EncoderBackend::Soft, RudpCodec::H264),
            ]
        );
        assert_eq!(l[1].device, PathBuf::from("/dev/dri/renderD128"));
        let explicit = ladder_from_ranking(
            EncoderBackend::Vaapi,
            RudpCodec::H264,
            "/dev/dri/renderD129",
            &ranking,
        );
        assert!(explicit.iter().all(|a| a.backend != EncoderBackend::Soft));
    }

    #[test]
    fn auto_av1_puts_soft_av1_after_hardware_av1() {
        let ranking = EncodeRanking {
            candidates: vec![
                candidate(
                    "/dev/dri/renderD128",
                    RudpEncoderBackend::Vaapi,
                    RudpVideoCodec::Av1,
                ),
                candidate(
                    "/dev/dri/renderD128",
                    RudpEncoderBackend::Vaapi,
                    RudpVideoCodec::H264,
                ),
            ],
            preference_unmet: false,
        };
        let l = ladder_from_ranking(
            EncoderBackend::Auto,
            RudpCodec::Av1,
            "/dev/dri/renderD128",
            &ranking,
        );
        assert_eq!(
            pairs(&l),
            vec![
                (EncoderBackend::Vaapi, RudpCodec::Av1),
                (EncoderBackend::Soft, RudpCodec::Av1),
                (EncoderBackend::Vaapi, RudpCodec::H264),
            ]
        );
    }

    #[test]
    fn integrated_heuristics() {
        assert!(is_integrated(0x8086, Some(0), None));
        assert!(
            !is_integrated(0x8086, Some(3), None),
            "Intel Arc sits behind a bridge"
        );
        assert!(!is_integrated(0x10de, Some(0), None));
        assert!(is_integrated(0x1002, Some(5), Some(512 << 20)));
        assert!(!is_integrated(0x1002, Some(3), Some(16 << 30)));
        assert_eq!(pci_bus("0000:00:02.0"), Some(0));
        assert_eq!(pci_bus("0000:01:00.0"), Some(1));
        assert_eq!(pci_bus("garbage"), None);
    }

    #[test]
    fn pci_ids_lookup() {
        let ids = PciIds(Some(
            "# comment\n8086  Intel Corporation\n\t9bc4  CometLake-H GT2 [UHD Graphics]\n\
             10de  NVIDIA Corporation\n\t1f99  TU117M\n"
                .into(),
        ));
        assert_eq!(
            ids.device_name(0x8086, 0x9bc4).as_deref(),
            Some("CometLake-H GT2 [UHD Graphics]")
        );
        assert_eq!(ids.device_name(0x10de, 0x1f99).as_deref(), Some("TU117M"));
        assert_eq!(ids.device_name(0x8086, 0x1f99), None);
    }

    /// Probes this machine's GPUs for real (wakes a sleeping dGPU).
    #[test]
    #[ignore = "probes real GPUs; run with --ignored --nocapture"]
    fn probe_this_machine() {
        for device in enumerate_gpus() {
            let gpu = probe_gpu(&device, &ffmpeg_version());
            eprintln!("{gpu:#?}");
            assert_eq!(gpu.node, device.node.to_string_lossy());
        }
    }
}
