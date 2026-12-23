//! Metis Remote (RUDP) host preferences — `~/.config/metis/rudp.json`.
//!
//! Primary low-latency streaming path. Classic RDP/GRD stays in `remote.json`.
//! Credentials are never stored here; `allowed_users` are local PAM account names.
//! Host TLS identity lives under `~/.config/metis/rudp/` (`host.crt` / `host.key`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Default Quinn / RUDP listen port (must match compositor `DEFAULT_RUDP_PORT`).
pub const DEFAULT_RUDP_PORT: u16 = 7843;
/// Default target bitrate for hardware encode (kbps) — Medium preset.
pub const DEFAULT_RUDP_BITRATE_KBPS: u32 = 25_000;

/// Stream quality preset (Phase 24). Controls bitrate / GOP / encode path bias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RudpStreamQuality {
    /// Weak uplink / battery / slow iGPU.
    Low,
    /// Default day-to-day remote desktop.
    #[default]
    Medium,
    /// Sharp everyday desktop / light creative.
    High,
    /// Gaming, CAD, Blender, movies — max quality + min latency.
    Performance,
}

impl RudpStreamQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Performance => "performance",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "performance" => Some(Self::Performance),
            _ => None,
        }
    }

    /// Target bitrate for this preset (kbps).
    pub fn bitrate_kbps(self) -> u32 {
        match self {
            Self::Low => 8_000,
            Self::Medium => DEFAULT_RUDP_BITRATE_KBPS,
            Self::High => 50_000,
            Self::Performance => 80_000,
        }
    }

    /// Keyframe interval hint in seconds (encoder GOP ≈ fps × this).
    pub fn gop_secs(self) -> u32 {
        match self {
            Self::Low => 4,
            Self::Medium => 2,
            Self::High => 1,
            Self::Performance => 1,
        }
    }

    /// In-process (non-isolated) encode for this preset. `false` for every
    /// preset: the isolated worker returns packets through a sealed
    /// shared-memory ring with pipelined submits, within ~0.2 ms p95 of
    /// in-process (docs/PERF_AUDIT.md), so a driver crash never takes the
    /// desktop down. `METIS_RUDP_NATIVE_ENCODE=1` is the in-process escape
    /// hatch. Kept so a future preset can opt in without a contract change.
    pub fn prefer_native_encode(self) -> bool {
        false
    }

    /// Phase 24 G: hold display-rate capture while damage stays full-ish
    /// (Performance / High). Medium / Low keep idle-skip.
    pub fn full_rate_capture(self) -> bool {
        matches!(self, Self::Performance | Self::High)
    }

    pub fn is_default(&self) -> bool {
        *self == Self::Medium
    }
}

/// Encode backend preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RudpEncoderBackend {
    #[default]
    Auto,
    Vaapi,
    Nvenc,
    /// CPU software AV1 (`libsvtav1` / `libaom-av1`). CPU-heavy; forces AV1.
    Soft,
}

impl RudpEncoderBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Vaapi => "vaapi",
            Self::Nvenc => "nvenc",
            Self::Soft => "soft",
        }
    }
}

/// Preferred video codec (open ladder may fall back to the other).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RudpVideoCodec {
    /// Default: H.264 — HEVC VAAPI encode is missing on many Intel iGPUs and
    /// libva/ffmpeg have aborted the DRM session when opening `hevc_vaapi`.
    #[default]
    H264,
    Hevc,
    /// Requires FFmpeg `av1_vaapi` / `av1_nvenc` and a capable GPU, or software
    /// `libsvtav1` / `libaom-av1` (Auto falls through to CPU AV1 before H.264/HEVC
    /// when HW AV1 is missing); ladder falls back to H.264/HEVC when open fails.
    Av1,
}

impl RudpVideoCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hevc => "hevc",
            Self::H264 => "h264",
            Self::Av1 => "av1",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RudpConfig {
    /// Host should listen and arm compositor frame export.
    #[serde(default)]
    pub enabled: bool,
    /// UDP listen port (Quinn). Clamped to 1024–65535 on save/load.
    #[serde(default = "default_port")]
    pub port: u16,
    /// Prefer LAN-only exposure; Settings applies nft/ufw when true.
    #[serde(default = "default_true")]
    pub lan_only: bool,
    /// After successful PAM auth as the Metis session owner, unlock the Metis
    /// PAM lock. Default **off** (Phase 23 §B) — unlocking the physical lock
    /// screen lets anyone at the machine see the session. Does not clear
    /// `ext-session-lock` lockers.
    #[serde(default = "default_false")]
    pub unlock_session_on_auth: bool,
    /// Allow Viewer microphone uplink (Opus `MRUM` → host Pulse). Default
    /// **off** — more sensitive than clipboard; host must opt in explicitly.
    #[serde(default = "default_false")]
    pub allow_mic_uplink: bool,
    /// Local usernames allowed to authenticate (PAM). Empty while disabled is
    /// fine; on first enable Settings seeds `$USER`.
    #[serde(default)]
    pub allowed_users: Vec<String>,
    /// Encode backend: Auto (NVIDIA→NVENC else VAAPI; with an AV1 preference
    /// HW AV1 → software AV1 → HW H.264/HEVC), VAAPI, NVENC, or Soft (CPU AV1).
    #[serde(default)]
    pub encoder: RudpEncoderBackend,
    /// Preferred codec hint; VAAPI always probes H.264 before HEVC.
    #[serde(default)]
    pub codec: RudpVideoCodec,
    /// Which GPU encodes: `auto` (scored from the probe cache), `integrated`,
    /// `discrete`, or a render node path. Omitted from the file while `auto`.
    #[serde(
        default,
        skip_serializing_if = "crate::encode_gpus::EncodeGpuPreference::is_auto"
    )]
    pub encode_gpu: crate::encode_gpus::EncodeGpuPreference,
    /// Stream quality preset (bitrate / GOP / Performance encode path).
    #[serde(default)]
    pub stream_quality: RudpStreamQuality,
    /// Target encode bitrate in kbps. Selecting a stream-quality preset
    /// overwrites this; manual edits leave `stream_quality` as last picked.
    #[serde(default = "default_bitrate")]
    pub bitrate_kbps: u32,
    /// Whether Metis believes LAN-only UDP firewall rules are present.
    #[serde(default)]
    pub firewall_applied: bool,
    /// Backend that owns the rules: `nft`, `ufw`, or empty.
    #[serde(default)]
    pub firewall_backend: String,
    /// Last firewall error (shown in Settings).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firewall_last_error: Option<String>,
    /// Set by the compositor when it turned the host off after the previous
    /// session ended unexpectedly while Remote was starting / streaming
    /// (crash-loop guard). Settings shows it; re-enabling clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_disabled_reason: Option<String>,
}

fn default_port() -> u16 {
    DEFAULT_RUDP_PORT
}

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

fn default_bitrate() -> u32 {
    DEFAULT_RUDP_BITRATE_KBPS
}

impl Default for RudpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: default_port(),
            lan_only: default_true(),
            unlock_session_on_auth: default_false(),
            allow_mic_uplink: default_false(),
            allowed_users: Vec::new(),
            encoder: RudpEncoderBackend::default(),
            codec: RudpVideoCodec::default(),
            encode_gpu: crate::encode_gpus::EncodeGpuPreference::default(),
            stream_quality: RudpStreamQuality::default(),
            bitrate_kbps: default_bitrate(),
            firewall_applied: false,
            firewall_backend: String::new(),
            firewall_last_error: None,
            auto_disabled_reason: None,
        }
    }
}

/// Vendor-only guess at what `Auto` prefers (PCI vendor of DRM render nodes).
///
/// Settings' "Encode plan" uses it only until the host has written the probe
/// cache ([`crate::encode_gpus`]); after that the plan comes from
/// [`crate::rank_encode_candidates`], the scoring the host itself runs.
pub fn detect_auto_encoder_backend() -> RudpEncoderBackend {
    if primary_render_node_is_nvidia() {
        RudpEncoderBackend::Nvenc
    } else {
        RudpEncoderBackend::Vaapi
    }
}

fn primary_render_node_is_nvidia() -> bool {
    const PCI_NVIDIA: &str = "0x10de";
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return false;
    };
    let mut nodes: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.starts_with("renderD").then_some(name)
        })
        .collect();
    nodes.sort();
    for name in nodes {
        let sys = Path::new("/sys/class/drm")
            .join(&name)
            .join("device/vendor");
        if let Ok(v) = std::fs::read_to_string(&sys)
            && v.trim().eq_ignore_ascii_case(PCI_NVIDIA)
        {
            return true;
        }
        let uevent = Path::new("/sys/class/drm")
            .join(&name)
            .join("device/uevent");
        if let Ok(t) = std::fs::read_to_string(uevent)
            && t.to_ascii_lowercase().contains("nvidia")
        {
            return true;
        }
    }
    false
}

impl RudpConfig {
    /// Apply a stream-quality preset: overwrite bitrate from the table.
    pub fn apply_stream_quality(&mut self, quality: RudpStreamQuality) {
        self.stream_quality = quality;
        self.bitrate_kbps = quality.bitrate_kbps();
    }

    /// Clamp port/bitrate and drop empty / duplicate usernames.
    pub fn sanitize(mut self) -> Self {
        if !(1024..=65535).contains(&self.port) {
            self.port = DEFAULT_RUDP_PORT;
        }
        if self.bitrate_kbps < 500 {
            self.bitrate_kbps = self.stream_quality.bitrate_kbps();
        }
        if self.bitrate_kbps > 200_000 {
            self.bitrate_kbps = 200_000;
        }
        let mut seen = std::collections::HashSet::new();
        self.allowed_users = self
            .allowed_users
            .into_iter()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty() && seen.insert(u.clone()))
            .collect();
        // The notice only describes why the host is off; it is stale once on.
        if self.enabled {
            self.auto_disabled_reason = None;
        }
        self
    }

    /// If enabling with an empty allowlist, insert `username` (typically `$USER`).
    pub fn seed_current_user_if_needed(&mut self, username: &str) {
        let name = username.trim();
        if name.is_empty() {
            return;
        }
        if self.enabled && self.allowed_users.is_empty() {
            self.allowed_users.push(name.to_string());
        }
    }
}

pub fn rudp_config_path() -> PathBuf {
    super::config_dir().join("rudp.json")
}

/// Directory for RUDP host cert, key, identity meta, and client known_hosts.
pub fn rudp_dir() -> PathBuf {
    super::config_dir().join("rudp")
}

pub fn rudp_host_cert_path() -> PathBuf {
    rudp_dir().join("host.crt")
}

pub fn rudp_host_key_path() -> PathBuf {
    rudp_dir().join("host.key")
}

pub fn rudp_identity_meta_path() -> PathBuf {
    rudp_dir().join("identity.json")
}

pub fn rudp_known_hosts_path() -> PathBuf {
    rudp_dir().join("known_hosts")
}

/// On-disk TOFU metadata written when the host cert is created/ensured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RudpIdentityMeta {
    /// SHA-256 of the certificate DER, colon-separated lowercase hex.
    pub fingerprint: String,
}

/// SHA-256 fingerprint of a certificate DER (colon-hex lowercase).
pub fn fingerprint_cert_der(der: &[u8]) -> String {
    let hash = Sha256::digest(der);
    hash.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Format a fingerprint for display (already colon-hex; no-op normalize).
pub fn normalize_fingerprint(fp: &str) -> String {
    fp.trim().to_ascii_lowercase()
}

pub fn load_rudp_identity_meta() -> Option<RudpIdentityMeta> {
    let path = rudp_identity_meta_path();
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_rudp_identity_meta(meta: &RudpIdentityMeta) -> std::io::Result<()> {
    super::ensure_config_dirs()?;
    std::fs::create_dir_all(rudp_dir())?;
    crate::persist::write_json_atomic(&rudp_identity_meta_path(), meta)
}

/// Read SHA-256 fingerprint from `identity.json`, or compute from `host.crt` PEM.
pub fn read_rudp_host_fingerprint() -> Option<String> {
    if let Some(meta) = load_rudp_identity_meta() {
        return Some(normalize_fingerprint(&meta.fingerprint));
    }
    let pem = std::fs::read_to_string(rudp_host_cert_path()).ok()?;
    let der = pem_cert_to_der(&pem)?;
    Some(fingerprint_cert_der(&der))
}

fn pem_cert_to_der(pem: &str) -> Option<Vec<u8>> {
    let mut b64 = String::new();
    let mut in_cert = false;
    for line in pem.lines() {
        let line = line.trim();
        if line.starts_with("-----BEGIN CERTIFICATE-----") {
            in_cert = true;
            continue;
        }
        if line.starts_with("-----END CERTIFICATE-----") {
            break;
        }
        if in_cert {
            b64.push_str(line);
        }
    }
    if b64.is_empty() {
        return None;
    }
    base64_decode(&b64)
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    // Minimal base64 (std alphabet) for PEM bodies — no extra crate.
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let (a, b, c, d) = (bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]);
        i += 4;
        let pad_c = a == b'=' || b == b'='; // invalid
        if pad_c {
            return None;
        }
        let va = val(a)?;
        let vb = val(b)?;
        out.push((va << 2) | (vb >> 4));
        if c == b'=' {
            break;
        }
        let vc = val(c)?;
        out.push(((vb & 0x0f) << 4) | (vc >> 2));
        if d == b'=' {
            break;
        }
        let vd = val(d)?;
        out.push(((vc & 0x03) << 6) | vd);
    }
    Some(out)
}

/// TOFU known_hosts helpers (smoke CLI / future Viewer).
pub fn known_hosts_lookup(host_port: &str) -> Option<String> {
    let path = rudp_known_hosts_path();
    let text = std::fs::read_to_string(path).ok()?;
    let key = host_port.trim().to_ascii_lowercase();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hp) = parts.next() else {
            continue;
        };
        let Some(fp) = parts.next() else {
            continue;
        };
        if hp.eq_ignore_ascii_case(&key) {
            return Some(normalize_fingerprint(fp));
        }
    }
    None
}

pub fn known_hosts_pin(host_port: &str, fingerprint: &str) -> std::io::Result<()> {
    super::ensure_config_dirs()?;
    std::fs::create_dir_all(rudp_dir())?;
    let path = rudp_known_hosts_path();
    let key = host_port.trim().to_ascii_lowercase();
    let fp = normalize_fingerprint(fingerprint);
    let mut lines: Vec<String> = if path.exists() {
        std::fs::read_to_string(&path)?
            .lines()
            .filter(|l| {
                let t = l.trim();
                if t.is_empty() || t.starts_with('#') {
                    return true;
                }
                let hp = t.split_whitespace().next().unwrap_or("");
                !hp.eq_ignore_ascii_case(&key)
            })
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };
    lines.push(format!("{key} {fp}"));
    crate::persist::write_bytes_atomic(&path, (lines.join("\n") + "\n").as_bytes())
}

pub fn known_hosts_remove(host_port: &str) -> std::io::Result<bool> {
    let path = rudp_known_hosts_path();
    if !path.exists() {
        return Ok(false);
    }
    let key = host_port.trim().to_ascii_lowercase();
    let text = std::fs::read_to_string(&path)?;
    let mut removed = false;
    let lines: Vec<String> = text
        .lines()
        .filter(|l| {
            let t = l.trim();
            if t.is_empty() || t.starts_with('#') {
                return true;
            }
            let hp = t.split_whitespace().next().unwrap_or("");
            if hp.eq_ignore_ascii_case(&key) {
                removed = true;
                false
            } else {
                true
            }
        })
        .map(str::to_string)
        .collect();
    if removed {
        crate::persist::write_bytes_atomic(&path, (lines.join("\n") + "\n").as_bytes())?;
    }
    Ok(removed)
}

/// Create `rudp/` (host TLS key, `known_hosts`) as `0700`, tightening an
/// existing directory left at the default `0755`.
pub fn ensure_rudp_dir() -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    super::ensure_config_dirs()?;
    let dir = rudp_dir();
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
}

pub fn load_rudp_config() -> RudpConfig {
    let path = rudp_config_path();
    if path.exists()
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        if let Ok(cfg) = serde_json::from_str::<RudpConfig>(&text) {
            return cfg.sanitize();
        }
        tracing::warn!("rudp.json parse failed — using defaults");
    }
    RudpConfig::default()
}

pub fn save_rudp_config(cfg: &RudpConfig) -> std::io::Result<()> {
    super::ensure_config_dirs()?;
    let cfg = cfg.clone().sanitize();
    crate::persist::write_json_atomic(&rudp_config_path(), &cfg)
}

/// True when `path` looks like an existing PEM certificate file.
pub fn host_cert_exists() -> bool {
    Path::new(&rudp_host_cert_path()).is_file() && Path::new(&rudp_host_key_path()).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_clamps_port() {
        let cfg = RudpConfig {
            port: 80,
            ..Default::default()
        }
        .sanitize();
        assert_eq!(cfg.port, DEFAULT_RUDP_PORT);
    }

    #[test]
    fn sanitize_clamps_bitrate() {
        let low = RudpConfig {
            bitrate_kbps: 100,
            ..Default::default()
        }
        .sanitize();
        assert_eq!(low.bitrate_kbps, DEFAULT_RUDP_BITRATE_KBPS);
        let high = RudpConfig {
            bitrate_kbps: 500_000,
            ..Default::default()
        }
        .sanitize();
        assert_eq!(high.bitrate_kbps, 200_000);
    }

    #[test]
    fn apply_stream_quality_sets_bitrate() {
        let mut cfg = RudpConfig::default();
        cfg.apply_stream_quality(RudpStreamQuality::Performance);
        assert_eq!(cfg.stream_quality, RudpStreamQuality::Performance);
        assert_eq!(cfg.bitrate_kbps, 80_000);
        cfg.apply_stream_quality(RudpStreamQuality::Low);
        assert_eq!(cfg.bitrate_kbps, 8_000);
    }

    #[test]
    fn full_rate_capture_perf_and_high_only() {
        assert!(RudpStreamQuality::Performance.full_rate_capture());
        assert!(RudpStreamQuality::High.full_rate_capture());
        assert!(!RudpStreamQuality::Medium.full_rate_capture());
        assert!(!RudpStreamQuality::Low.full_rate_capture());
    }

    #[test]
    fn stream_quality_serde() {
        let cfg: RudpConfig =
            serde_json::from_str(r#"{"stream_quality":"performance"}"#).expect("de");
        assert_eq!(cfg.stream_quality, RudpStreamQuality::Performance);
        assert_eq!(
            RudpStreamQuality::parse("HIGH"),
            Some(RudpStreamQuality::High)
        );
    }

    #[test]
    fn seed_only_when_enabled_and_empty() {
        let mut cfg = RudpConfig::default();
        cfg.seed_current_user_if_needed("alice");
        assert!(cfg.allowed_users.is_empty());
        cfg.enabled = true;
        cfg.seed_current_user_if_needed("alice");
        assert_eq!(cfg.allowed_users, vec!["alice".to_string()]);
        cfg.seed_current_user_if_needed("bob");
        assert_eq!(cfg.allowed_users, vec!["alice".to_string()]);
    }

    #[test]
    fn encode_defaults_roundtrip() {
        let json = serde_json::to_string(&RudpConfig::default()).expect("ser");
        let cfg: RudpConfig = serde_json::from_str(&json).expect("de");
        assert_eq!(cfg.encoder, RudpEncoderBackend::Auto);
        assert_eq!(cfg.codec, RudpVideoCodec::H264);
        assert_eq!(cfg.bitrate_kbps, DEFAULT_RUDP_BITRATE_KBPS);
        assert!(!cfg.unlock_session_on_auth);
        assert!(!cfg.allow_mic_uplink);
        assert!(cfg.lan_only);
    }

    #[test]
    fn encode_gpu_defaults_auto_and_converges() {
        use crate::encode_gpus::EncodeGpuPreference;
        // A pre-J5 file has no key: loads as auto and serialises without it,
        // so a load → save cycle never rewrites an untouched file.
        let old = r#"{"enabled":true,"port":47990,"codec":"hevc"}"#;
        let cfg: RudpConfig = serde_json::from_str(old).expect("de");
        assert_eq!(cfg.encode_gpu, EncodeGpuPreference::Auto);
        let once = serde_json::to_string(&cfg).expect("ser");
        assert!(!once.contains("encode_gpu"));
        let again: RudpConfig = serde_json::from_str(&once).expect("de again");
        assert_eq!(serde_json::to_string(&again).expect("ser again"), once);

        let picked = RudpConfig {
            encode_gpu: EncodeGpuPreference::Node("/dev/dri/renderD129".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&picked).expect("ser picked");
        assert!(json.contains(r#""encode_gpu":"/dev/dri/renderD129""#));
        let back: RudpConfig = serde_json::from_str(&json).expect("de picked");
        assert_eq!(back.encode_gpu, picked.encode_gpu);
    }

    #[test]
    fn encoder_backend_soft_serde_snake_case() {
        let json = serde_json::to_string(&RudpEncoderBackend::Soft).expect("ser");
        assert_eq!(json, "\"soft\"");
        let cfg: RudpConfig = serde_json::from_str(r#"{"encoder":"soft"}"#).expect("de");
        assert_eq!(cfg.encoder, RudpEncoderBackend::Soft);
        assert_eq!(cfg.encoder.as_str(), "soft");
    }

    #[test]
    fn unlock_session_on_auth_defaults_false_when_absent() {
        let cfg: RudpConfig = serde_json::from_str(r#"{"enabled":false}"#).expect("de");
        assert!(!cfg.unlock_session_on_auth);
        assert!(!cfg.allow_mic_uplink);
    }

    #[test]
    fn auto_disabled_reason_cleared_when_enabled() {
        let off = RudpConfig {
            auto_disabled_reason: Some("crash".into()),
            ..Default::default()
        }
        .sanitize();
        assert_eq!(off.auto_disabled_reason.as_deref(), Some("crash"));
        let on = RudpConfig {
            enabled: true,
            auto_disabled_reason: Some("crash".into()),
            ..Default::default()
        }
        .sanitize();
        assert!(on.auto_disabled_reason.is_none());
        // Absent field stays absent on disk (no rewrite churn for old configs).
        let json = serde_json::to_string(&RudpConfig::default()).expect("ser");
        assert!(!json.contains("auto_disabled_reason"));
    }

    #[test]
    fn fingerprint_stable() {
        let fp = fingerprint_cert_der(b"test-der");
        assert!(fp.contains(':'));
        assert_eq!(fp, fingerprint_cert_der(b"test-der"));
    }

    #[test]
    fn pem_roundtrip_decode() {
        // "hi" as base64 is aGkg (with padding aGk=)
        let pem = "-----BEGIN CERTIFICATE-----\naGk=\n-----END CERTIFICATE-----\n";
        let der = pem_cert_to_der(pem).expect("der");
        assert_eq!(der, b"hi");
    }
}
