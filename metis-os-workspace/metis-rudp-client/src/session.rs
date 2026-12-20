//! Quinn session: auth, control, video pump, input.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use metis_config::{
    fingerprint_cert_der, known_hosts_lookup, known_hosts_pin, normalize_fingerprint,
};
use metis_protocol::{
    DatagramHeader, RUDP_DATAGRAM_HEADER_LEN, RUDP_PROTOCOL_VERSION, ReassembleParams,
    ReliableAccessUnit, RudpControlMsg, RudpMonitorInfo, encode_rudp_frame, is_audio_datagram,
    try_decode_audio_datagram, try_decode_rudp_frame, try_reassemble_media,
};
use quinn::{ClientConfig, Connection, Endpoint, RecvStream, SendStream};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::sync::mpsc;

use crate::tofu::ClientError;

/// How to handle an unknown / mismatched host certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TofuMode {
    /// Pin unknown hosts automatically; fail on mismatch (smoke CLI).
    #[default]
    Auto,
    /// Do not pin: return [`ClientError::TofuUnknown`] / [`ClientError::TofuMismatch`].
    Interactive,
}

#[derive(Debug, Clone)]
pub struct RudpClientConfig {
    pub addr: SocketAddr,
    /// Key used in known_hosts (usually `host:port` as given by the user).
    pub host_key: String,
    pub username: String,
    pub password: String,
    pub tofu: TofuMode,
}

#[derive(Debug, Clone)]
pub struct AccessUnitEvent {
    /// Demux key from [`SessionEvent::VideoReady::stream_id`].
    pub stream_id: u8,
    pub data: Vec<u8>,
    pub codec: String,
    pub keyframe: bool,
    pub damage_full: bool,
    pub pts_us: i64,
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// Host virtual-desktop topology (after auth and whenever it changes).
    /// Callers may answer with [`RudpControlMsg::SubscribeOutputs`] via
    /// [`RudpSession::send_input`] (see also [`RudpSession::subscribe_outputs`]).
    DesktopLayout {
        monitors: Vec<RudpMonitorInfo>,
    },
    /// One encode stream is ready (one per subscribed output).
    VideoReady {
        width: u32,
        height: u32,
        codec: String,
        /// Demux key carried by video datagrams / reliable AUs.
        stream_id: u8,
        /// Output id from [`RudpMonitorInfo::id`].
        output_id: String,
    },
    AudioReady {
        sample_rate: u32,
        channels: u8,
        codec: String,
    },
    AudioPacket {
        seq: u32,
        pts_us: i64,
        data: Vec<u8>,
    },
    PointerLock {
        locked: bool,
    },
    ClipboardSet {
        mime: String,
        text: String,
        serial: u64,
    },
    /// Host advertised encode quality (`performance` / `high` / `medium` / `low`).
    StreamQuality {
        quality: String,
    },
    /// Host → client (protocol ≥ 5): Pulse inject ready; send `MRUM` datagrams.
    MicReady {
        sample_rate: u32,
        channels: u8,
        codec: String,
    },
    /// Host denied / revoked mic uplink (lock, policy, or soft-fail).
    MicEnable {
        enabled: bool,
    },
    AccessUnit(AccessUnitEvent),
    Disconnected,
}

/// Authenticated RUDP session. Drive with [`Self::recv_event`] / [`Self::send_input`].
pub struct RudpSession {
    events: mpsc::Receiver<SessionEvent>,
    input_tx: mpsc::Sender<RudpControlMsg>,
    session_id: String,
    _endpoint: Endpoint,
    conn: Connection,
}

impl RudpSession {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub async fn recv_event(&mut self) -> Option<SessionEvent> {
        self.events.recv().await
    }

    pub fn try_recv_event(&mut self) -> Option<SessionEvent> {
        self.events.try_recv().ok()
    }

    pub async fn send_input(&self, msg: RudpControlMsg) -> Result<(), ClientError> {
        self.input_tx
            .send(msg)
            .await
            .map_err(|_| ClientError::msg("input channel closed"))
    }

    /// Ask the host to encode `output_ids` (empty → primary only). The host caps
    /// the list at [`metis_protocol::RUDP_MAX_SUBSCRIBED_OUTPUTS`]; the list is
    /// trimmed here too so an over-long request still gets the leading outputs.
    pub async fn subscribe_outputs(&self, output_ids: Vec<String>) -> Result<(), ClientError> {
        let mut output_ids = output_ids;
        output_ids.truncate(metis_protocol::RUDP_MAX_SUBSCRIBED_OUTPUTS);
        self.send_input(RudpControlMsg::SubscribeOutputs { output_ids })
            .await
    }

    /// Ask the host to apply a stream-quality preset (protocol ≥ 4).
    pub async fn set_stream_quality(&self, quality: &str) -> Result<(), ClientError> {
        self.send_input(RudpControlMsg::SetStreamQuality {
            quality: quality.to_string(),
        })
        .await
    }

    /// Ask the host to enable/disable mic uplink (protocol ≥ 5).
    pub async fn set_mic_enabled(&self, enabled: bool) -> Result<(), ClientError> {
        self.send_input(RudpControlMsg::MicEnable { enabled }).await
    }

    /// Send one pre-built Quinn datagram (e.g. `MRUM` mic uplink).
    pub fn send_datagram(&self, data: bytes::Bytes) -> Result<(), ClientError> {
        self.conn
            .send_datagram(data)
            .map_err(|e| ClientError::msg(format!("send datagram: {e}")))
    }
}

/// Connect, authenticate, and spawn media/control pumps.
pub async fn connect(cfg: RudpClientConfig) -> Result<RudpSession, ClientError> {
    ensure_rustls_provider();

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(TofuVerifier {
        host_key: cfg.host_key.clone(),
        mode: cfg.tofu,
        provider: provider.clone(),
        seen: std::sync::Mutex::new(None),
    });
    let mut crypto = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| ClientError::msg(format!("tls config: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_no_client_auth();
    crypto.alpn_protocols.clear();

    let mut client_config = ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(crypto)
            .map_err(|e| ClientError::msg(format!("quic client config: {e}")))?,
    ));
    let mut transport = quinn::TransportConfig::default();
    transport.datagram_receive_buffer_size(Some(2 * 1024 * 1024));
    client_config.transport_config(Arc::new(transport));

    let mut endpoint = Endpoint::client(
        "0.0.0.0:0"
            .parse()
            .map_err(|e| ClientError::msg(format!("bind: {e}")))?,
    )
    .map_err(|e| ClientError::msg(format!("client endpoint: {e}")))?;
    endpoint.set_default_client_config(client_config);

    // Bound handshake so a host with Metis Remote disabled fails fast instead of
    // hanging on Quinn's default idle timeout with no Viewer feedback.
    const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
    let connecting = endpoint
        .connect(cfg.addr, "localhost")
        .map_err(|e| ClientError::msg(format!("connect: {e}")))?;
    let conn = match tokio::time::timeout(HANDSHAKE_TIMEOUT, connecting).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => return Err(map_handshake_err(e, &verifier)),
        Err(_) => {
            return Err(ClientError::msg(format!(
                "timed out after {}s — is Metis Remote enabled on the host?",
                HANDSHAKE_TIMEOUT.as_secs()
            )));
        }
    };

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| ClientError::msg(format!("open_bi: {e}")))?;

    write_msg(
        &mut send,
        &RudpControlMsg::Hello {
            protocol: RUDP_PROTOCOL_VERSION,
            username: cfg.username.clone(),
        },
    )
    .await?;

    match read_msg(&mut recv).await? {
        RudpControlMsg::AuthChallenge { .. } => {}
        RudpControlMsg::Reject { reason, detail } => {
            return Err(ClientError::Rejected {
                reason: format!(
                    "{}{}",
                    reason.as_str(),
                    detail.map(|d| format!(" ({d})")).unwrap_or_default()
                ),
            });
        }
        other => {
            return Err(ClientError::msg(format!(
                "unexpected after hello: {other:?}"
            )));
        }
    }

    write_msg(
        &mut send,
        &RudpControlMsg::AuthResponse {
            password: cfg.password.clone(),
        },
    )
    .await?;

    let session_id = match read_msg(&mut recv).await? {
        RudpControlMsg::SessionOk { session_id } => session_id,
        RudpControlMsg::Reject { reason, detail } => {
            return Err(ClientError::Rejected {
                reason: format!(
                    "{}{}",
                    reason.as_str(),
                    detail.map(|d| format!(" ({d})")).unwrap_or_default()
                ),
            });
        }
        other => {
            return Err(ClientError::msg(format!(
                "unexpected after auth: {other:?}"
            )));
        }
    };

    let (event_tx, event_rx) = mpsc::channel(64);
    let (input_tx, input_rx) = mpsc::channel::<RudpControlMsg>(256);

    let conn_pump = conn.clone();
    tokio::spawn(async move {
        session_pump(conn_pump, send, recv, event_tx, input_rx).await;
    });

    Ok(RudpSession {
        events: event_rx,
        input_tx,
        session_id,
        _endpoint: endpoint,
        conn,
    })
}

async fn session_pump(
    conn: Connection,
    mut control_send: SendStream,
    mut control_recv: RecvStream,
    event_tx: mpsc::Sender<SessionEvent>,
    mut input_rx: mpsc::Receiver<RudpControlMsg>,
) {
    // Shard maps are per stream: `frame_seq` is only unique within one output.
    let mut pending: HashMap<u8, HashMap<u64, FrameAssembly>> = HashMap::new();
    let mut uni_buf = Vec::new();
    let mut video_recv: Option<RecvStream> = None;
    let mut control_buf = Vec::new();
    let mut ctrl_tmp = [0u8; 8192];
    let mut video_tmp = [0u8; 8192];
    let mut accepting = true;

    loop {
        tokio::select! {
            biased;
            msg = input_rx.recv() => {
                let Some(msg) = msg else { break; };
                if write_msg(&mut control_send, &msg).await.is_err() {
                    break;
                }
            }
            n = control_recv.read(&mut ctrl_tmp) => {
                match n {
                    Ok(Some(n)) => {
                        control_buf.extend_from_slice(&ctrl_tmp[..n]);
                        while let Ok(Some((msg, consumed))) = try_decode_rudp_frame(&control_buf) {
                            control_buf.drain(..consumed);
                            match msg {
                                RudpControlMsg::DesktopLayout { monitors } => {
                                    let _ = event_tx
                                        .send(SessionEvent::DesktopLayout { monitors })
                                        .await;
                                }
                                RudpControlMsg::VideoReady {
                                    width,
                                    height,
                                    codec,
                                    stream_id,
                                    output_id,
                                } => {
                                    // A (re)announced stream restarts its sequence space.
                                    pending.remove(&stream_id);
                                    let _ = event_tx.send(SessionEvent::VideoReady {
                                        width,
                                        height,
                                        codec,
                                        stream_id,
                                        output_id,
                                    }).await;
                                }
                                RudpControlMsg::AudioReady {
                                    sample_rate,
                                    channels,
                                    codec,
                                } => {
                                    let _ = event_tx
                                        .send(SessionEvent::AudioReady {
                                            sample_rate,
                                            channels,
                                            codec,
                                        })
                                        .await;
                                }
                                RudpControlMsg::PointerLock { locked } => {
                                    let _ = event_tx.send(SessionEvent::PointerLock { locked }).await;
                                }
                                RudpControlMsg::ClipboardSet { mime, text, serial } => {
                                    let _ = event_tx
                                        .send(SessionEvent::ClipboardSet { mime, text, serial })
                                        .await;
                                }
                                RudpControlMsg::StreamQuality { quality } => {
                                    let _ = event_tx
                                        .send(SessionEvent::StreamQuality { quality })
                                        .await;
                                }
                                RudpControlMsg::MicReady {
                                    sample_rate,
                                    channels,
                                    codec,
                                } => {
                                    let _ = event_tx
                                        .send(SessionEvent::MicReady {
                                            sample_rate,
                                            channels,
                                            codec,
                                        })
                                        .await;
                                }
                                RudpControlMsg::MicEnable { enabled } => {
                                    let _ = event_tx
                                        .send(SessionEvent::MicEnable { enabled })
                                        .await;
                                }
                                RudpControlMsg::Keepalive => {}
                                other => {
                                    tracing::debug!(?other, "rudp-client: ignore control");
                                }
                            }
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            dgram = conn.read_datagram() => {
                match dgram {
                    Ok(bytes_buf) => {
                        if is_audio_datagram(&bytes_buf) {
                            if let Ok(pkt) = try_decode_audio_datagram(&bytes_buf) {
                                let _ = event_tx
                                    .send(SessionEvent::AudioPacket {
                                        seq: pkt.seq,
                                        pts_us: pkt.pts_us,
                                        data: pkt.payload,
                                    })
                                    .await;
                            }
                        } else if let Ok((hdr, total)) = DatagramHeader::decode(&bytes_buf) {
                            let payload = bytes_buf[RUDP_DATAGRAM_HEADER_LEN..total].to_vec();
                            let stream_pending = pending.entry(hdr.stream_id).or_default();
                            let entry = stream_pending.entry(hdr.frame_seq).or_insert_with(|| FrameAssembly {
                                pts_us: hdr.pts_us,
                                codec: hdr.codec,
                                damage_full: (hdr.flags & metis_protocol::FLAG_DAMAGE_FULL) != 0,
                                shard_n: hdr.shard_n as usize,
                                fec_m: hdr.fec_m as usize,
                                slots: vec![None; hdr.shard_n as usize + hdr.fec_m as usize],
                            });
                            let idx = hdr.shard_i as usize;
                            if idx < entry.slots.len() {
                                entry.slots[idx] = Some(payload);
                            }
                            let reassembled = try_reassemble_media(
                                ReassembleParams {
                                    frame_seq: hdr.frame_seq,
                                    pts_us: entry.pts_us,
                                    codec: entry.codec,
                                    stream_id: hdr.stream_id,
                                    damage_full: entry.damage_full,
                                    shard_n: entry.shard_n,
                                    fec_m: entry.fec_m,
                                },
                                &entry.slots,
                            );
                            if let Ok(Some(frame)) = reassembled {
                                stream_pending.remove(&hdr.frame_seq);
                                let codec = metis_protocol::codec_to_str(frame.codec).to_string();
                                let _ = event_tx.send(SessionEvent::AccessUnit(AccessUnitEvent {
                                    stream_id: frame.stream_id,
                                    data: frame.data,
                                    codec,
                                    keyframe: false,
                                    damage_full: frame.damage_full,
                                    pts_us: frame.pts_us,
                                })).await;
                            }
                            prune_pending(stream_pending);
                        }
                    }
                    Err(_) => break,
                }
            }
            accept = conn.accept_uni(), if accepting => {
                match accept {
                    Ok(stream) => {
                        video_recv = Some(stream);
                        accepting = false;
                    }
                    Err(_) => accepting = false,
                }
            }
            n = async {
                match video_recv.as_mut() {
                    Some(stream) => stream.read(&mut video_tmp).await,
                    None => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        Ok(None)
                    }
                }
            } => {
                match n {
                    Ok(Some(n)) => {
                        uni_buf.extend_from_slice(&video_tmp[..n]);
                        while let Ok(Some((au, consumed))) =
                            ReliableAccessUnit::try_decode_framed(&uni_buf)
                        {
                            uni_buf.drain(..consumed);
                            let codec = metis_protocol::codec_to_str(au.codec).to_string();
                            let _ = event_tx.send(SessionEvent::AccessUnit(AccessUnitEvent {
                                stream_id: au.stream_id,
                                data: au.data,
                                codec,
                                keyframe: true,
                                damage_full: au.damage_full,
                                pts_us: au.pts_us,
                            })).await;
                        }
                    }
                    Ok(None) => {
                        if video_recv.is_some() {
                            video_recv = None;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }
    let _ = event_tx.send(SessionEvent::Disconnected).await;
}

/// Max incomplete frames kept per stream (lost shards never complete).
const MAX_PENDING_FRAMES: usize = 64;

/// Drop the oldest incomplete frames so lossy links can't grow the map forever.
fn prune_pending(pending: &mut HashMap<u64, FrameAssembly>) {
    while pending.len() > MAX_PENDING_FRAMES {
        let Some(oldest) = pending.keys().min().copied() else {
            break;
        };
        pending.remove(&oldest);
    }
}

struct FrameAssembly {
    pts_us: i64,
    codec: u8,
    damage_full: bool,
    shard_n: usize,
    fec_m: usize,
    slots: Vec<Option<Vec<u8>>>,
}

async fn write_msg(send: &mut SendStream, msg: &RudpControlMsg) -> Result<(), ClientError> {
    let bytes = encode_rudp_frame(msg).map_err(ClientError::msg)?;
    send.write_all(&bytes)
        .await
        .map_err(|e| ClientError::msg(format!("write: {e}")))
}

async fn read_msg(recv: &mut RecvStream) -> Result<RudpControlMsg, ClientError> {
    read_msg_timeout(recv, Duration::from_secs(30)).await
}

async fn read_msg_timeout(
    recv: &mut RecvStream,
    timeout: Duration,
) -> Result<RudpControlMsg, ClientError> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        if let Some((msg, n)) = try_decode_rudp_frame(&buf).map_err(ClientError::msg)? {
            buf.drain(..n);
            return Ok(msg);
        }
        let n = tokio::time::timeout(timeout, recv.read(&mut tmp))
            .await
            .map_err(|_| ClientError::msg("read timed out"))?
            .map_err(|e| ClientError::msg(format!("read: {e}")))?
            .ok_or_else(|| ClientError::msg("stream closed"))?;
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn ensure_rustls_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

fn map_handshake_err(err: quinn::ConnectionError, verifier: &TofuVerifier) -> ClientError {
    if let Ok(guard) = verifier.seen.lock()
        && let Some(err) = guard.as_ref()
    {
        return match err {
            TofuSeen::Unknown(fp) => ClientError::TofuUnknown {
                fingerprint: fp.clone(),
            },
            TofuSeen::Mismatch { got, pinned } => ClientError::TofuMismatch {
                got: got.clone(),
                pinned: pinned.clone(),
            },
        };
    }
    ClientError::msg(format!("handshake: {err}"))
}

#[derive(Debug, Clone)]
enum TofuSeen {
    Unknown(String),
    Mismatch { got: String, pinned: String },
}

#[derive(Debug)]
struct TofuVerifier {
    host_key: String,
    mode: TofuMode,
    provider: Arc<rustls::crypto::CryptoProvider>,
    seen: std::sync::Mutex<Option<TofuSeen>>,
}

impl ServerCertVerifier for TofuVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint_cert_der(end_entity.as_ref());
        match known_hosts_lookup(&self.host_key) {
            Some(pinned) if pinned == normalize_fingerprint(&fp) => {
                Ok(ServerCertVerified::assertion())
            }
            Some(pinned) => {
                if let Ok(mut g) = self.seen.lock() {
                    *g = Some(TofuSeen::Mismatch {
                        got: fp.clone(),
                        pinned: pinned.clone(),
                    });
                }
                Err(rustls::Error::General(format!(
                    "TOFU mismatch for {}: got {fp}, pinned {pinned}",
                    self.host_key
                )))
            }
            None => match self.mode {
                TofuMode::Auto => {
                    known_hosts_pin(&self.host_key, &fp).map_err(|e| {
                        rustls::Error::General(format!("TOFU pin write failed: {e}"))
                    })?;
                    tracing::info!(fingerprint = %fp, "TOFU: first connect — pinned");
                    Ok(ServerCertVerified::assertion())
                }
                TofuMode::Interactive => {
                    if let Ok(mut g) = self.seen.lock() {
                        *g = Some(TofuSeen::Unknown(fp.clone()));
                    }
                    Err(rustls::Error::General(format!(
                        "TOFU unknown host {}: {fp}",
                        self.host_key
                    )))
                }
            },
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
