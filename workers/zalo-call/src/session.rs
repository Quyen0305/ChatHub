//! ZRTC UDP transport, relay prober, P2P tunnel state machine, and 1:1 audio media loop.

use crate::audio::AudioEngine;
use crate::codec::{AudioCodec, CodecKind, FRAME_SAMPLES_48K};
use crate::h264::{
    H264Depacketizer, H264VideoCodec, encode_rgb_to_jpeg, is_keyframe_annex_b,
    is_plausible_h264_rtp_payload, packetize_zalo_annex_b, unwrap_red_payload,
};
use crate::ipc::{CallRole, EngineEvent, EventEmitter, RelayEndpoint, RelayProbeResult};
use crate::rtp::{
    JitterBuffer, JitterPop, RtcpReportBlock, RtcpSenderReport, RtpPacket,
    encode_compound_video_rtcp,
};
use crate::srtp::{SrtpContext, SrtpMode};
use crate::video_capture::{CameraCapturer, ScreenCaptureSpec, ScreenCapturer};
use crate::video_http::VideoFrameHub;
use crate::zrtc::{
    self, CMD_CONTROL, CMD_END_CALL, CMD_INIT_ZRTP_CALLEE, CMD_INIT_ZRTP_CALLER, CMD_RELAY_ECHO,
    CMD_ZRTP_PING, InitZrtpParams, MAX_ZRTC_PACKET_SIZE, MSG_TYPE_RESPONSE, P2P_CMD_ACK_BIND,
    P2P_CMD_AUDIO_RTCP, P2P_CMD_AUDIO_RTP, P2P_CMD_ECHO, P2P_CMD_REQ_BIND, P2P_CMD_RESP_BIND,
    P2P_CMD_START_STOP, P2pHeader, P2pPayload, ZrtcPacket,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::collections::{BTreeSet, HashMap};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(not(test))]
fn diag_log(event: &str, fields: serde_json::Value) {
    use std::io::Write;
    let dir = std::env::var("CHATHUB_DATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("LOCALAPPDATA")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|p| format!("{p}\\ChatHub"))
        });
    let Some(dir) = dir else {
        return;
    };
    let path = std::path::PathBuf::from(dir).join("zcall-diag.log");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, r#"{{"ts_ms":{ts},"src":"zcall","ev":"{event}","data":{fields}}}"#);
    }
}

#[cfg(test)]
fn diag_log(_event: &str, _fields: serde_json::Value) {}

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
    fn timeEndPeriod(uperiod: u32) -> u32;
}

/// RAII guard requesting 1 ms Windows multimedia timer resolution during an active call.
/// Without this, `thread::sleep(2ms)` defaults to 15.6 ms granularity and causes audio jitter/glitches.
struct HighResTimerGuard {
    #[cfg(windows)]
    active: bool,
}

impl HighResTimerGuard {
    fn acquire() -> Self {
        #[cfg(windows)]
        {
            let active = unsafe { timeBeginPeriod(1) == 0 };
            Self { active }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.active {
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }
}

const MEDIA_TICK: Duration = Duration::from_millis(20);
const INIT_ZRTP_RETRY_INTERVAL: Duration = Duration::from_millis(500);
const INIT_ZRTP_MAX_ATTEMPTS: u32 = 10;
const ZRTP_PING_INTERVAL: Duration = Duration::from_secs(2);
const RTCP_SR_INTERVAL: Duration = Duration::from_secs(2);
const VIDEO_RTCP_INTERVAL: Duration = Duration::from_millis(500);
const VIDEO_REMB_BITRATE_BPS: u64 = 4_000_000;
const STATS_INTERVAL: Duration = Duration::from_secs(2);
const P2P_PROBE_INTERVAL: Duration = Duration::from_millis(400);
const P2P_IDLE_FALLBACK: Duration = Duration::from_secs(3);

/// Generates a non-zero cryptographically random u32 (for SSRC / initial sequence / timestamp).
pub fn random_u32_nonzero() -> u32 {
    let mut bytes = [0u8; 4];
    let _ = getrandom::fill(&mut bytes);
    let v = u32::from_le_bytes(bytes);
    if v == 0 { 0x5A41_4C4F } else { v }
}

pub fn random_u16() -> u16 {
    let mut bytes = [0u8; 2];
    let _ = getrandom::fill(&mut bytes);
    u16::from_le_bytes(bytes)
}

fn resolve_endpoint(ep: &RelayEndpoint) -> Option<SocketAddr> {
    (ep.ip.as_str(), ep.port)
        .to_socket_addrs()
        .ok()?
        .find(|a| a.is_ipv4())
        .or_else(|| (ep.ip.as_str(), ep.port).to_socket_addrs().ok()?.next())
}

fn parse_candidate_addr(spec: &str) -> Option<SocketAddr> {
    let s = spec.trim();
    if let Some((ip, port_str)) = s.split_once('|') {
        let port: u16 = port_str.trim().parse().ok()?;
        return resolve_endpoint(&RelayEndpoint {
            ip: ip.trim().to_string(),
            port,
        });
    }
    s.to_socket_addrs().ok()?.next()
}

/// Probes candidate ZRTC relay endpoints using `cmd = 0x05` Relay Echo.
/// Returns results sorted with fastest `ok == true` first, followed by failed endpoints.
pub fn probe_relays(servers: &[RelayEndpoint], timeout_ms: u64) -> Vec<RelayProbeResult> {
    if servers.is_empty() {
        return Vec::new();
    }
    let timeout = Duration::from_millis(timeout_ms.clamp(150, 10_000));
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        return servers
            .iter()
            .map(|s| RelayProbeResult {
                ip: s.ip.clone(),
                port: s.port,
                rtt_ms: 0,
                ok: false,
            })
            .collect();
    };
    let _ = socket.set_nonblocking(true);

    struct Entry {
        ep: RelayEndpoint,
        addr: Option<SocketAddr>,
        seq: u32,
        sent_at: Option<Instant>,
        rtt_ms: Option<u32>,
    }

    let mut entries: Vec<Entry> = servers
        .iter()
        .enumerate()
        .map(|(idx, ep)| Entry {
            ep: ep.clone(),
            addr: resolve_endpoint(ep),
            seq: (idx as u32) + 1,
            sent_at: None,
            rtt_ms: None,
        })
        .collect();

    let send_all_pending = |entries: &mut [Entry]| {
        let now = Instant::now();
        for e in entries.iter_mut() {
            if e.rtt_ms.is_some() {
                continue;
            }
            if let Some(addr) = e.addr {
                let tag = format!("zcall-probe-{}", e.seq);
                let pkt = zrtc::encode_relay_echo(e.seq, tag.as_bytes());
                if socket.send_to(&pkt, addr).is_ok() {
                    e.sent_at.get_or_insert(now);
                }
            }
        }
    };

    let started = Instant::now();
    let retry_at = started + (timeout / 3).min(Duration::from_millis(350));
    let mut retried = false;
    send_all_pending(&mut entries);

    let mut buf = [0u8; MAX_ZRTC_PACKET_SIZE + 64];
    let deadline = started + timeout;

    while Instant::now() < deadline {
        if !retried && Instant::now() >= retry_at {
            retried = true;
            send_all_pending(&mut entries);
        }

        let mut received_any = false;
        while let Ok((n, src)) = socket.recv_from(&mut buf) {
            received_any = true;
            if let Ok(ZrtcPacket::Signaling { header, .. }) = zrtc::decode_packet(&buf[..n]) {
                if header.cmd == CMD_RELAY_ECHO {
                    let now = Instant::now();
                    for e in entries.iter_mut() {
                        if e.rtt_ms.is_none() && (e.seq == header.seq || e.addr == Some(src)) {
                            let rtt = e
                                .sent_at
                                .map(|t| now.saturating_duration_since(t).as_millis() as u32)
                                .unwrap_or(0);
                            e.rtt_ms = Some(rtt);
                            break;
                        }
                    }
                }
            }
        }

        let all_done = entries
            .iter()
            .all(|e| e.addr.is_none() || e.rtt_ms.is_some());
        if all_done {
            break;
        }
        if !received_any {
            thread::sleep(Duration::from_millis(5));
        }
    }

    let mut results: Vec<RelayProbeResult> = entries
        .into_iter()
        .map(|e| RelayProbeResult {
            ip: e.ep.ip,
            port: e.ep.port,
            rtt_ms: e.rtt_ms.unwrap_or(0),
            ok: e.rtt_ms.is_some(),
        })
        .collect();

    results.sort_by(|a, b| match (a.ok, b.ok) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (true, true) => a.rtt_ms.cmp(&b.rtt_ms),
        (false, false) => std::cmp::Ordering::Equal,
    });
    results
}

pub struct SessionConfig {
    pub req_id: Option<String>,
    pub role: CallRole,
    pub call_id: String,
    pub user_id: u32,
    pub partner_id: u32,
    pub session: String,
    pub server: RelayEndpoint,
    pub codec: String,
    pub payload_type: Option<u8>,
    pub srtp_mode: u8,
    pub srtcp: Option<bool>,
    pub local_srtp_key: Option<String>,
    pub remote_srtp_key: Option<String>,
    pub local_ssrc: Option<u32>,
    pub extra: Option<String>,
    pub sub_cmd: Option<u8>,
    pub p2p_candidates: Vec<String>,
    pub start_media: Option<bool>,
    pub muted: bool,
    pub video: bool,
    pub video_codec: Option<String>,
    pub video_payload_type: Option<u8>,
    pub camera_enabled: Option<bool>,
    pub screen_share: Option<bool>,
    pub screen_source: Option<String>,
    #[cfg(test)]
    pub headless_audio: bool,
}

pub struct RemoteUpdate {
    pub video: Option<bool>,
    pub video_codec: Option<String>,
    pub video_payload_type: Option<u8>,
    pub req_id: Option<String>,
    pub codec: Option<String>,
    pub payload_type: Option<u8>,
    pub srtp_mode: Option<u8>,
    pub srtcp: Option<bool>,
    pub remote_srtp_key: Option<String>,
    pub server: Option<RelayEndpoint>,
    pub extra: Option<String>,
    pub p2p_candidates: Option<Vec<String>>,
    pub start_media: Option<bool>,
}

enum SessionControl {
    SetRemote(RemoteUpdate),
    SetMute(bool),
    SetCamera(bool),
    SetScreenShare {
        enabled: bool,
        source: Option<String>,
    },
    RequestKeyframe,
    End { reason: String },
}

/// Handle to a running 1:1 ZRTC call session.
pub struct CallSessionHandle {
    pub call_id: String,
    ctrl_tx: Sender<SessionControl>,
    muted: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl CallSessionHandle {
    pub fn spawn(cfg: SessionConfig, emitter: EventEmitter) -> Result<Self, String> {
        validate_video(cfg.video_codec.as_deref(), cfg.video_payload_type)?;
        let relay_addr = resolve_endpoint(&cfg.server)
            .ok_or_else(|| format!("cannot resolve relay {}:{}", cfg.server.ip, cfg.server.port))?;
        let mode = SrtpMode::from_u8(cfg.srtp_mode).map_err(|e| e.to_string())?;
        let tx_srtp = match (mode, cfg.local_srtp_key.as_deref()) {
            (SrtpMode::Disabled, _) => SrtpContext::disabled(),
            (m, Some(k)) if !k.is_empty() => {
                SrtpContext::from_encoded(m, k).map_err(|e| format!("local_srtp_key: {e}"))?
            }
            _ => {
                return Err(
                    "local_srtp_key (30 bytes raw/base64/hex) is required when srtp_mode > 0"
                        .into(),
                );
            }
        };
        // Verified against ZaloCall.exe: zrtc_config.srtpKey is shared symmetrically for TX & RX.
        // Accept explicit remote_srtp_key if provided, otherwise fall back to local_srtp_key.
        let rx_key_opt = cfg
            .remote_srtp_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .or_else(|| cfg.local_srtp_key.as_deref().filter(|k| !k.is_empty()));
        let rx_srtp = match (mode, rx_key_opt) {
            (SrtpMode::Disabled, _) => Some(SrtpContext::disabled()),
            (m, Some(k)) => {
                Some(SrtpContext::from_encoded(m, k).map_err(|e| format!("remote_srtp_key: {e}"))?)
            }
            _ => None,
        };

        let (codec_kind, pt) = CodecKind::parse(&cfg.codec, cfg.payload_type);
        let codec = AudioCodec::new(codec_kind, pt).map_err(|e| e.to_string())?;
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("UDP bind failed: {e}"))?;
        socket
            .set_nonblocking(true)
            .map_err(|e| format!("UDP set_nonblocking failed: {e}"))?;

        // Verified against ZaloCall.exe (0x86eef3 -> 0x8c8f96 setLocalSSRC) and real Zalo 1:1
        // video pcapng: local RTP SSRC for both audio (0x03) and video (0x0D) equals user_id.
        let local_ssrc = cfg
            .local_ssrc
            .filter(|&v| v != 0)
            .or_else(|| (cfg.user_id != 0).then_some(cfg.user_id))
            .unwrap_or_else(random_u32_nonzero);

        let muted = Arc::new(AtomicBool::new(cfg.muted));
        let (ctrl_tx, ctrl_rx) = unbounded::<SessionControl>();
        let call_id = cfg.call_id.clone();

        let muted_worker = Arc::clone(&muted);
        let join = thread::Builder::new()
            .name("zcall-session".into())
            .spawn(move || {
                run_session_loop(
                    cfg,
                    relay_addr,
                    socket,
                    local_ssrc,
                    codec,
                    tx_srtp,
                    rx_srtp,
                    muted_worker,
                    ctrl_rx,
                    emitter,
                );
            })
            .map_err(|e| format!("failed to spawn session thread: {e}"))?;

        Ok(Self {
            call_id,
            ctrl_tx,
            muted,
            join: Some(join),
        })
    }

    pub fn set_camera(&self, enabled: bool) {
        let _ = self.ctrl_tx.send(SessionControl::SetCamera(enabled));
    }
    pub fn set_screen_share(&self, enabled: bool, source: Option<String>) {
        let _ = self
            .ctrl_tx
            .send(SessionControl::SetScreenShare { enabled, source });
    }
    pub fn request_keyframe(&self) {
        let _ = self.ctrl_tx.send(SessionControl::RequestKeyframe);
    }
    pub fn set_remote(&self, update: RemoteUpdate) {
        let _ = self.ctrl_tx.send(SessionControl::SetRemote(update));
    }

    pub fn set_mute(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
        let _ = self.ctrl_tx.send(SessionControl::SetMute(muted));
    }

    pub fn end(mut self, reason: String) {
        let _ = self.ctrl_tx.send(SessionControl::End { reason });
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for CallSessionHandle {
    fn drop(&mut self) {
        let _ = self.ctrl_tx.send(SessionControl::End {
            reason: "shutdown".into(),
        });
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

struct P2pState {
    is_caller: bool,
    candidates: Vec<(u8, SocketAddr)>,
    active_peer: Option<SocketAddr>,
    last_rx: Option<Instant>,
    last_probe: Instant,
    seq: u32,
    f34: u32,
}

impl P2pState {
    fn new(is_caller: bool, raw: &[String], f34: u32) -> Self {
        let candidates = raw
            .iter()
            .enumerate()
            .filter_map(|(i, s)| parse_candidate_addr(s).map(|a| ((i as u8) + 1, a)))
            .collect();
        Self {
            is_caller,
            candidates,
            active_peer: None,
            last_rx: None,
            last_probe: Instant::now() - P2P_PROBE_INTERVAL,
            seq: 1,
            f34,
        }
    }

    fn update_candidates(&mut self, raw: &[String]) {
        self.candidates = raw
            .iter()
            .enumerate()
            .filter_map(|(i, s)| parse_candidate_addr(s).map(|a| ((i as u8) + 1, a)))
            .collect();
    }

    fn is_active(&self) -> bool {
        self.active_peer.is_some()
            && self
                .last_rx
                .is_some_and(|t| t.elapsed() < P2P_IDLE_FALLBACK)
    }

    fn header(&self, cmd: u16) -> P2pHeader {
        P2pHeader {
            f05: 0,
            f668: if self.is_caller { 0 } else { 1 },
            f34: self.f34,
            cmd,
        }
    }

    fn maybe_probe(&mut self, socket: &UdpSocket) {
        if self.candidates.is_empty() || self.is_active() {
            return;
        }
        if self.last_probe.elapsed() < P2P_PROBE_INTERVAL {
            return;
        }
        self.last_probe = Instant::now();
        for &(cand_id, addr) in &self.candidates {
            let seq = self.seq;
            self.seq = self.seq.wrapping_add(1);
            if let Ok(pkt) = zrtc::encode_p2p(
                self.header(P2P_CMD_REQ_BIND),
                &P2pPayload::ReqBind {
                    sub: 1,
                    seq,
                    cand_id,
                },
            ) {
                let _ = socket.send_to(&pkt, addr);
            }
        }
    }

    fn handle_packet(
        &mut self,
        socket: &UdpSocket,
        src: SocketAddr,
        payload: P2pPayload,
    ) -> Option<P2pMedia> {
        self.last_rx = Some(Instant::now());
        match payload {
            P2pPayload::ReqBind { sub, seq, cand_id } => {
                let addr_str = format!("{}|{}", src.ip(), src.port());
                if let Ok(resp) = zrtc::encode_p2p(
                    self.header(P2P_CMD_RESP_BIND),
                    &P2pPayload::RespBind {
                        sub,
                        seq,
                        cand_id,
                        addr: addr_str,
                    },
                ) {
                    let _ = socket.send_to(&resp, src);
                }
                None
            }
            P2pPayload::RespBind {
                sub,
                seq,
                cand_id,
                addr,
            } => {
                if let Ok(ack) = zrtc::encode_p2p(
                    self.header(P2P_CMD_ACK_BIND),
                    &P2pPayload::AckBind {
                        sub,
                        seq,
                        cand_id,
                        addr,
                    },
                ) {
                    let _ = socket.send_to(&ack, src);
                }
                if let Ok(start) = zrtc::encode_p2p(
                    self.header(P2P_CMD_START_STOP),
                    &P2pPayload::StartStop { sub: 1, seq },
                ) {
                    let _ = socket.send_to(&start, src);
                }
                self.active_peer = Some(src);
                None
            }
            P2pPayload::AckBind { .. } => {
                self.active_peer = Some(src);
                None
            }
            P2pPayload::Echo { sub, seq, data } => {
                let reply_sub = if sub == 1 { 2 } else { sub };
                if let Ok(resp) = zrtc::encode_p2p(
                    self.header(P2P_CMD_ECHO),
                    &P2pPayload::Echo {
                        sub: reply_sub,
                        seq,
                        data,
                    },
                ) {
                    let _ = socket.send_to(&resp, src);
                }
                None
            }
            P2pPayload::StartStop { sub, .. } => {
                if sub == 1 {
                    self.active_peer = Some(src);
                } else if sub == 2 && self.active_peer == Some(src) {
                    self.active_peer = None;
                }
                None
            }
            P2pPayload::AudioRtp(data) => {
                self.active_peer = Some(src);
                Some(P2pMedia::AudioRtp(data))
            }
            P2pPayload::AudioRtcp(data) => Some(P2pMedia::AudioRtcp(data)),
            P2pPayload::VideoRtp(data) => {
                self.active_peer = Some(src);
                Some(P2pMedia::VideoRtp(data))
            }
            P2pPayload::VideoRtcp(data) => Some(P2pMedia::VideoRtcp(data)),
            _ => None,
        }
    }

    fn send_stop(&mut self, socket: &UdpSocket) {
        if let Some(peer) = self.active_peer.take() {
            let seq = self.seq;
            self.seq = self.seq.wrapping_add(1);
            if let Ok(pkt) = zrtc::encode_p2p(
                self.header(P2P_CMD_START_STOP),
                &P2pPayload::StartStop { sub: 2, seq },
            ) {
                let _ = socket.send_to(&pkt, peer);
            }
        }
    }
}

enum P2pMedia {
    VideoRtp(Vec<u8>),
    VideoRtcp(Vec<u8>),
    AudioRtp(Vec<u8>),
    AudioRtcp(Vec<u8>),
}

#[allow(clippy::too_many_arguments)]
fn run_session_loop(
    cfg: SessionConfig,
    mut relay_addr: SocketAddr,
    socket: UdpSocket,
    local_ssrc: u32,
    mut codec: AudioCodec,
    mut tx_srtp: SrtpContext,
    mut rx_srtp: Option<SrtpContext>,
    muted: Arc<AtomicBool>,
    ctrl_rx: Receiver<SessionControl>,
    emitter: EventEmitter,
) {
    let _timer_guard = HighResTimerGuard::acquire();
    let is_caller = cfg.role == CallRole::Caller;
    let call_id_u32 = cfg.call_id.trim().parse::<u32>().unwrap_or(0);
    let init_cmd = if is_caller {
        CMD_INIT_ZRTP_CALLER
    } else {
        CMD_INIT_ZRTP_CALLEE
    };
    let mut srtp_mode = tx_srtp.mode();
    let mut srtcp_enabled = cfg.srtcp.unwrap_or(false);
    let mut last_rx_key: Option<String> = cfg
        .remote_srtp_key
        .as_deref()
        .filter(|k| !k.is_empty())
        .or_else(|| cfg.local_srtp_key.as_deref().filter(|k| !k.is_empty()))
        .map(str::to_owned);
    let mut video = SessionVideo::new(&cfg, local_ssrc);
    let mut extra = cfg.extra.clone();
    // Verified against ZaloCall.exe (0xc9f596 / 0xce6c84): default 1:1 relay Init ZRTP uses subCmd = 2.
    let sub_cmd_base = cfg.sub_cmd.unwrap_or(2);

    let mut media_wanted = cfg.start_media.unwrap_or_else(|| {
        // Callee starts media immediately after ZRTP ready; caller waits for set_remote unless start_media=true.
        !is_caller
    });

    let mut zrtp_ready = false;
    let mut assigned_token: u32 = 0;
    let mut zrtc_seq: u32 = 1;
    let mut init_attempts: u32 = 0;
    let mut last_init_sent = Instant::now() - INIT_ZRTP_RETRY_INTERVAL;

    let mut pending_pings: HashMap<u32, Instant> = HashMap::new();
    let mut last_ping_sent = Instant::now();
    let mut last_rtt_ms: u32 = 0;

    let mut media_started = false;
    let mut audio: Option<AudioEngine> = None;
    let mut jitter = JitterBuffer::new(3, 24);
    let mut rtp_seq: u16 = random_u16();
    let mut rtp_ts: u32 = random_u32_nonzero();
    let mut tx_packets: u64 = 0;
    let mut tx_octets: u64 = 0;
    let mut rx_packets: u64 = 0;
    let mut rx_fec_count: u64 = 0;
    let mut rx_plc_count: u64 = 0;
    let mut consecutive_plc: u32 = 0;
    let mut rx_ever_received = false;
    let mut remote_audio_ssrc: Option<u32> = None;

    let mut next_media_tick = Instant::now() + MEDIA_TICK;
    let mut last_rtcp_sent = Instant::now();
    let mut last_stats_sent = Instant::now();
    let mut p2p = P2pState::new(is_caller, &cfg.p2p_candidates, 0);

    emitter.emit(&EngineEvent::State {
        call_id: cfg.call_id.clone(),
        state: "connecting",
        camera_enabled: video.hub.as_ref().map(|_| video.camera()),
        screen_sharing: video.hub.as_ref().map(|_| video.screen()),
        muted: muted.load(Ordering::Relaxed),
        detail: "initializing ZRTC session".into(),
    });

    if cfg.video || video.camera() || video.screen() {
        video.start(&cfg, &socket, &emitter);
    }
    let mut end_reason: Option<String> = None;
    let mut rx_buf = [0u8; MAX_ZRTC_PACKET_SIZE + 64];

    while end_reason.is_none() {
        // 1. Drain control commands
        while let Ok(cmd) = ctrl_rx.try_recv() {
            match cmd {
                SessionControl::SetMute(m) => {
                    muted.store(m, Ordering::Relaxed);
                    emitter.emit(&EngineEvent::State {
                        call_id: cfg.call_id.clone(),
                        state: if media_started { "open" } else { "connecting" },
                        camera_enabled: video.hub.as_ref().map(|_| video.camera()),
                        screen_sharing: video.hub.as_ref().map(|_| video.screen()),
                        muted: m,
                        detail: if m { "muted" } else { "unmuted" }.into(),
                    });
                }
                SessionControl::SetCamera(enabled) => {
                    video.camera.store(enabled, Ordering::Relaxed);
                    if enabled {
                        video.start(&cfg, &socket, &emitter);
                    }
                    video.force_idr.store(true, Ordering::Relaxed);
                    if let Some(hub) = &video.hub {
                        hub.clear_local();
                    }
                    emitter.emit(&EngineEvent::State {
                        call_id: cfg.call_id.clone(),
                        state: if media_started { "open" } else { "connecting" },
                        camera_enabled: Some(video.camera()),
                        screen_sharing: Some(video.screen()),
                        muted: muted.load(Ordering::Relaxed),
                        detail: "video source updated".into(),
                    });
                }
                SessionControl::SetScreenShare { enabled, source } => {
                    if let Some(src) = source {
                        *video.screen_source.lock().unwrap() = src;
                    }
                    video.screen.store(enabled, Ordering::Relaxed);
                    video.screen_source_gen.fetch_add(1, Ordering::Release);
                    if enabled {
                        video.start(&cfg, &socket, &emitter);
                    }
                    video.force_idr.store(true, Ordering::Relaxed);
                    if let Some(hub) = &video.hub {
                        hub.clear_screen();
                    }
                    emitter.emit(&EngineEvent::State {
                        call_id: cfg.call_id.clone(),
                        state: if media_started { "open" } else { "connecting" },
                        camera_enabled: Some(video.camera()),
                        screen_sharing: Some(video.screen()),
                        muted: muted.load(Ordering::Relaxed),
                        detail: "video source updated".into(),
                    });
                }
                SessionControl::RequestKeyframe => {
                    video.pli_pending = true;
                    emitter.emit(&EngineEvent::State {
                        call_id: cfg.call_id.clone(),
                        state: if media_started { "open" } else { "connecting" },
                        muted: muted.load(Ordering::Relaxed),
                        camera_enabled: video.hub.as_ref().map(|_| video.camera()),
                        screen_sharing: video.hub.as_ref().map(|_| video.screen()),
                        detail: "keyframe requested".into(),
                    });
                }
                SessionControl::End { reason } => {
                    end_reason = Some(reason);
                    break;
                }
                SessionControl::SetRemote(upd) => {
                    if let Err(message) =
                        validate_video(upd.video_codec.as_deref(), upd.video_payload_type)
                    {
                        emitter.emit(&EngineEvent::Error {
                            req_id: upd.req_id.clone(),
                            call_id: Some(cfg.call_id.clone()),
                            code: "invalid_video_config",
                            message,
                        });
                        continue;
                    }
                    if let Some(pt) = upd.video_payload_type {
                        video.payload_type = pt;
                    }
                    if upd.video == Some(true) {
                        video.start(&cfg, &socket, &emitter);
                    }
                    if upd.video == Some(false) {
                        video.camera.store(false, Ordering::Relaxed);
                        video.screen.store(false, Ordering::Relaxed);
                        video.stop();
                    }
                    let mut mode_changed = false;
                    if let Some(m_raw) = upd.srtp_mode {
                        match SrtpMode::from_u8(m_raw) {
                            Ok(m) => {
                                if m != srtp_mode {
                                    srtp_mode = m;
                                    mode_changed = true;
                                }
                            }
                            Err(e) => {
                                emitter.emit(&EngineEvent::Error {
                                    req_id: upd.req_id.clone(),
                                    call_id: Some(cfg.call_id.clone()),
                                    code: "invalid_srtp_mode",
                                    message: e.to_string(),
                                });
                            }
                        }
                    }
                    if let Some(flag) = upd.srtcp {
                        srtcp_enabled = flag;
                    }

                    let mut rx_key_changed = false;
                    if let Some(ref key_str) = upd.remote_srtp_key {
                        if !key_str.is_empty() {
                            last_rx_key = Some(key_str.clone());
                            rx_key_changed = true;
                        }
                    }

                    if mode_changed {
                        if srtp_mode == SrtpMode::Disabled {
                            tx_srtp = SrtpContext::disabled();
                        } else if let Some(local_key) =
                            cfg.local_srtp_key.as_deref().filter(|k| !k.is_empty())
                        {
                            match SrtpContext::from_encoded(srtp_mode, local_key) {
                                Ok(ctx) => tx_srtp = ctx,
                                Err(e) => {
                                    emitter.emit(&EngineEvent::Error {
                                        req_id: upd.req_id.clone(),
                                        call_id: Some(cfg.call_id.clone()),
                                        code: "invalid_local_srtp_key",
                                        message: e.to_string(),
                                    });
                                }
                            }
                        } else {
                            emitter.emit(&EngineEvent::Error {
                                req_id: upd.req_id.clone(),
                                call_id: Some(cfg.call_id.clone()),
                                code: "missing_local_srtp_key",
                                message: "local_srtp_key required when enabling srtp_mode".into(),
                            });
                        }
                    }

                    if mode_changed || rx_key_changed {
                        if srtp_mode == SrtpMode::Disabled {
                            rx_srtp = Some(SrtpContext::disabled());
                        } else if let Some(ref key_str) = last_rx_key {
                            match SrtpContext::from_encoded(srtp_mode, key_str) {
                                Ok(ctx) => rx_srtp = Some(ctx),
                                Err(e) => {
                                    emitter.emit(&EngineEvent::Error {
                                        req_id: upd.req_id.clone(),
                                        call_id: Some(cfg.call_id.clone()),
                                        code: "invalid_remote_srtp_key",
                                        message: e.to_string(),
                                    });
                                }
                            }
                        }
                    }

                    if mode_changed || rx_key_changed {
                        video.update_crypto(
                            srtp_mode,
                            cfg.local_srtp_key.as_deref(),
                            last_rx_key.as_deref(),
                            mode_changed,
                        );
                    }
                    if upd.codec.is_some() || upd.payload_type.is_some() {
                        let spec = upd.codec.as_deref().unwrap_or(codec.kind().name());
                        let (new_kind, new_pt) = CodecKind::parse(spec, upd.payload_type);
                        if new_kind != codec.kind() || new_pt != codec.payload_type() {
                            if let Ok(new_codec) = AudioCodec::new(new_kind, new_pt) {
                                codec = new_codec;
                                jitter.reset();
                            }
                        }
                    }

                    if let Some(ep) = upd.server {
                        if let Some(addr) = resolve_endpoint(&ep) {
                            if addr != relay_addr {
                                relay_addr = addr;
                                if zrtp_ready {
                                    let seq = zrtc_seq;
                                    zrtc_seq = zrtc_seq.wrapping_add(1);
                                    let chg = zrtc::encode_change_address(
                                        seq,
                                        cfg.user_id,
                                        assigned_token,
                                        &cfg.session,
                                    );
                                    let _ = socket.send_to(&chg, relay_addr);
                                }
                            }
                        }
                    }
                    if upd.extra.is_some() {
                        extra = upd.extra;
                    }
                    if let Some(cands) = upd.p2p_candidates {
                        p2p.update_candidates(&cands);
                    }
                    if upd.video.is_some() {
                        emitter.emit(&EngineEvent::State {
                            call_id: cfg.call_id.clone(),
                            state: if media_started { "open" } else { "connecting" },
                            muted: muted.load(Ordering::Relaxed),
                            camera_enabled: Some(video.camera()),
                            screen_sharing: Some(video.screen()),
                            detail: "video negotiation updated".into(),
                        });
                    }
                    if upd.start_media.unwrap_or(true) {
                        media_wanted = true;
                    }
                }
            }
        }
        if end_reason.is_some() {
            break;
        }

        video.configure_transport(relay_addr, assigned_token, zrtp_ready && media_wanted);
        if zrtp_ready && media_started && video.hub.is_some() {
            if video.rx_frames.load(Ordering::Relaxed) == 0
                && video.last_pli.elapsed() >= Duration::from_millis(1500)
            {
                video.pli_pending = true;
            }
            if video.rx_pli_req.swap(false, Ordering::Relaxed) {
                video.pli_pending = true;
            }
            if video.last_video_sr.elapsed() >= VIDEO_RTCP_INTERVAL {
                video.send_video_sr(&socket, relay_addr, assigned_token, srtcp_enabled);
            }
        }
        if video.pli_pending && zrtp_ready {
            let fallback_remote = remote_audio_ssrc
                .or_else(|| (cfg.partner_id != 0).then_some(cfg.partner_id));
            video.send_pli(
                &socket,
                relay_addr,
                assigned_token,
                srtcp_enabled,
                fallback_remote,
            );
        }
        // 2. Init ZRTP handshake + retries
        if !zrtp_ready && last_init_sent.elapsed() >= INIT_ZRTP_RETRY_INTERVAL {
            if init_attempts >= INIT_ZRTP_MAX_ATTEMPTS {
                emitter.emit(&EngineEvent::Error {
                    req_id: cfg.req_id.clone(),
                    call_id: Some(cfg.call_id.clone()),
                    code: "zrtp_timeout",
                    message: "Init ZRTP handshake timed out".into(),
                });
                emitter.emit(&EngineEvent::State {
                    call_id: cfg.call_id.clone(),
                    state: "failed",
                    camera_enabled: video.hub.as_ref().map(|_| video.camera()),
                    screen_sharing: video.hub.as_ref().map(|_| video.screen()),
                    muted: muted.load(Ordering::Relaxed),
                    detail: "Init ZRTP handshake timed out".into(),
                });
                end_reason = Some("zrtp_timeout".into());
                break;
            }
            init_attempts += 1;
            last_init_sent = Instant::now();
            // Verified against ZaloCall.exe (0xc9f596 / 0xce6f52): Init ZRTP puts
            // user_id in header.f10 and (call_id, partner_id, session) in the body.
            let params = InitZrtpParams {
                is_caller,
                f08: 0,
                seq: 0,
                user_id: cfg.user_id,
                token: 0,
                sub_cmd: sub_cmd_base,
                call_id: call_id_u32,
                partner_id: cfg.partner_id,
                session: &cfg.session,
                extra: extra.as_deref(),
            };
            if let Ok(pkt) = zrtc::encode_init_zrtp(&params) {
                let _ = socket.send_to(&pkt, relay_addr);
            }
        }

        // 3. Start audio/media once ZRTP is ready and remote media is enabled
        if zrtp_ready && media_wanted && !media_started {
            media_started = true;
            #[cfg(test)]
            let eng = if cfg.headless_audio {
                AudioEngine::headless(Arc::clone(&muted))
            } else {
                AudioEngine::start(Arc::clone(&muted))
            };
            #[cfg(not(test))]
            let eng = AudioEngine::start(Arc::clone(&muted));

            let detail = match (eng.capture_active, eng.playback_active) {
                (true, true) => "audio active (relay)".to_string(),
                (false, true) => "playback active, no microphone".to_string(),
                (true, false) => "microphone active, no playback device".to_string(),
                (false, false) => "media active (no local audio device)".to_string(),
            };
            audio = Some(eng);
            next_media_tick = Instant::now() + MEDIA_TICK;
            emitter.emit(&EngineEvent::State {
                call_id: cfg.call_id.clone(),
                state: "open",
                camera_enabled: video.hub.as_ref().map(|_| video.camera()),
                screen_sharing: video.hub.as_ref().map(|_| video.screen()),
                muted: muted.load(Ordering::Relaxed),
                detail,
            });
        }

        // 4. Receive all pending UDP packets
        while let Ok((n, src)) = socket.recv_from(&mut rx_buf) {
            let Ok(pkt) = zrtc::decode_packet(&rx_buf[..n]) else {
                continue;
            };
            match pkt {
                ZrtcPacket::Signaling { header, body } => {
                    if header.msg_type == MSG_TYPE_RESPONSE && header.cmd == init_cmd && !zrtp_ready
                    {
                        if let Ok(resp) = zrtc::decode_init_zrtp_response(&body) {
                            emitter.emit(&EngineEvent::ZrtpReady {
                                req_id: cfg.req_id.clone(),
                                call_id: cfg.call_id.clone(),
                                res_code: resp.res_code,
                                assigned_token: resp.assigned_token,
                                param: resp.param.clone(),
                                local_ssrc,
                            });
                            if resp.res_code == 0 {
                                zrtp_ready = true;
                                assigned_token = resp.assigned_token;
                                p2p.f34 = resp.f34;
                                // Send an immediate ZRTP Ping to prime relay RTT
                                let seq = zrtc_seq;
                                zrtc_seq = zrtc_seq.wrapping_add(1);
                                let ping = zrtc::encode_zrtp_ping(
                                    seq,
                                    cfg.user_id,
                                    assigned_token,
                                    &cfg.session,
                                );
                                if socket.send_to(&ping, relay_addr).is_ok() {
                                    pending_pings.insert(seq, Instant::now());
                                    last_ping_sent = Instant::now();
                                }
                            } else {
                                emitter.emit(&EngineEvent::Error {
                                    req_id: cfg.req_id.clone(),
                                    call_id: Some(cfg.call_id.clone()),
                                    code: "zrtp_rejected",
                                    message: format!(
                                        "Init ZRTP failed with res_code={}",
                                        resp.res_code
                                    ),
                                });
                                emitter.emit(&EngineEvent::State {
                                    call_id: cfg.call_id.clone(),
                                    state: "failed",
                                    camera_enabled: video.hub.as_ref().map(|_| video.camera()),
                                    screen_sharing: video.hub.as_ref().map(|_| video.screen()),
                                    muted: muted.load(Ordering::Relaxed),
                                    detail: format!("Init ZRTP rejected (code {})", resp.res_code),
                                });
                                end_reason = Some("zrtp_rejected".into());
                                break;
                            }
                        }
                    } else if header.cmd == CMD_ZRTP_PING {
                        if let Some(sent_at) = pending_pings.remove(&header.seq) {
                            last_rtt_ms = sent_at.elapsed().as_millis() as u32;
                        }
                    } else if header.cmd == CMD_CONTROL {
                        // Control commands (e.g. subCmd=0x02 stop P2P, 0x03 restart P2P)
                        if header.sub_cmd == 0x02 {
                            p2p.send_stop(&socket);
                        }
                    } else if header.cmd == CMD_END_CALL {
                        end_reason = Some("remote_end".into());
                        break;
                    }
                }
                ZrtcPacket::VideoRtpIn { payload } => {
                    video.receive(&payload);
                }
                ZrtcPacket::VideoRtcp { payload, .. } => {
                    video.receive_rtcp(&payload, srtcp_enabled);
                }
                ZrtcPacket::AudioRtpIn { payload } => {
                    handle_inbound_audio_rtp(
                        &payload,
                        &mut rx_srtp,
                        &mut jitter,
                        &mut rx_packets,
                        &mut rx_ever_received,
                        &mut remote_audio_ssrc,
                    );
                }
                ZrtcPacket::AudioRtcp { payload, .. } => {
                    handle_inbound_audio_rtcp(&payload, srtcp_enabled, &mut rx_srtp);
                }
                ZrtcPacket::P2p { payload, .. } => {
                    if let Some(media) = p2p.handle_packet(&socket, src, payload) {
                        match media {
                            P2pMedia::VideoRtp(data) => video.receive(&data),
                            P2pMedia::VideoRtcp(data) => video.receive_rtcp(&data, srtcp_enabled),
                            P2pMedia::AudioRtp(data) => {
                                handle_inbound_audio_rtp(
                                    &data,
                                    &mut rx_srtp,
                                    &mut jitter,
                                    &mut rx_packets,
                                    &mut rx_ever_received,
                                    &mut remote_audio_ssrc,
                                );
                            }
                            P2pMedia::AudioRtcp(data) => {
                                handle_inbound_audio_rtcp(&data, srtcp_enabled, &mut rx_srtp);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if end_reason.is_some() {
            break;
        }

        // 5. Periodic ZRTP Ping keepalive
        if zrtp_ready && last_ping_sent.elapsed() >= ZRTP_PING_INTERVAL {
            let seq = zrtc_seq;
            zrtc_seq = zrtc_seq.wrapping_add(1);
            let ping = zrtc::encode_zrtp_ping(seq, cfg.user_id, assigned_token, &cfg.session);
            if socket.send_to(&ping, relay_addr).is_ok() {
                pending_pings.insert(seq, Instant::now());
                if pending_pings.len() > 16 {
                    pending_pings.retain(|_, t| t.elapsed() < Duration::from_secs(10));
                }
            }
            last_ping_sent = Instant::now();
        }

        // 6. Optional P2P candidate bind probing
        if zrtp_ready && media_started {
            p2p.maybe_probe(&socket);
        }

        // 7a. Hardware-paced TX audio: transmit each 20 ms WASAPI mic frame immediately when ready
        // (eliminates artificial zero-silence gaps caused by OS timer slip against hardware audio clock).
        if media_started {
            if let Some(ref eng) = audio {
                if eng.capture_active {
                    // Trim excessive backlog (>3 frames = 60 ms) so voice latency stays tight
                    while eng.capture_backlog() > 3 {
                        let _ = eng.try_recv_capture();
                    }
                    let mut sent_this_iter = 0u32;
                    while sent_this_iter < 2 {
                        let Some(pcm_cap) = eng.try_recv_capture() else {
                            break;
                        };
                        sent_this_iter += 1;
                        let pcm_tx = if muted.load(Ordering::Relaxed) {
                            vec![0i16; FRAME_SAMPLES_48K]
                        } else {
                            pcm_cap
                        };
                        if let Ok(encoded) = codec.encode_frame(&pcm_tx) {
                            let rtp = RtpPacket {
                                marker: tx_packets == 0,
                                payload_type: codec.payload_type(),
                                sequence_number: rtp_seq,
                                timestamp: rtp_ts,
                                ssrc: local_ssrc,
                                payload: encoded,
                            };
                            rtp_seq = rtp_seq.wrapping_add(1);
                            rtp_ts = rtp_ts.wrapping_add(codec.rtp_timestamp_step());

                            let raw_rtp = rtp.encode();
                            if let Ok(protected) = tx_srtp.protect_rtp(&raw_rtp) {
                                let sent_ok = if p2p.is_active() {
                                    if let Some(peer) = p2p.active_peer {
                                        zrtc::encode_p2p(
                                            p2p.header(P2P_CMD_AUDIO_RTP),
                                            &P2pPayload::AudioRtp(protected),
                                        )
                                        .ok()
                                        .is_some_and(|wire| socket.send_to(&wire, peer).is_ok())
                                    } else {
                                        false
                                    }
                                } else {
                                    zrtc::encode_audio_rtp_out(assigned_token, &protected)
                                        .ok()
                                        .is_some_and(|wire| {
                                            socket.send_to(&wire, relay_addr).is_ok()
                                        })
                                };
                                if sent_ok {
                                    tx_packets += 1;
                                    tx_octets += rtp.payload.len() as u64;
                                }
                            }
                        }
                    }
                }
            }
        }

        // 7b. 20 ms media tick (fallback silence TX when no mic, jitter -> FEC/PLC -> playback)
        let now = Instant::now();
        if media_started && now >= next_media_tick {
            // Preserve exact 20 ms cadence without drifting; cap catch-up if stalled > 80 ms
            next_media_tick += MEDIA_TICK;
            if now.saturating_duration_since(next_media_tick) > Duration::from_millis(80) {
                next_media_tick = now + MEDIA_TICK;
            }

            // Fallback TX silence frame only when no live hardware microphone is active
            let mic_live = audio.as_ref().is_some_and(|a| a.capture_active);
            if !mic_live {
                let pcm_tx = vec![0i16; FRAME_SAMPLES_48K];
                if let Ok(encoded) = codec.encode_frame(&pcm_tx) {
                    let rtp = RtpPacket {
                        marker: tx_packets == 0,
                        payload_type: codec.payload_type(),
                        sequence_number: rtp_seq,
                        timestamp: rtp_ts,
                        ssrc: local_ssrc,
                        payload: encoded,
                    };
                    rtp_seq = rtp_seq.wrapping_add(1);
                    rtp_ts = rtp_ts.wrapping_add(codec.rtp_timestamp_step());

                    let raw_rtp = rtp.encode();
                    if let Ok(protected) = tx_srtp.protect_rtp(&raw_rtp) {
                        let sent_ok = if p2p.is_active() {
                            if let Some(peer) = p2p.active_peer {
                                zrtc::encode_p2p(
                                    p2p.header(P2P_CMD_AUDIO_RTP),
                                    &P2pPayload::AudioRtp(protected),
                                )
                                .ok()
                                .is_some_and(|wire| socket.send_to(&wire, peer).is_ok())
                            } else {
                                false
                            }
                        } else {
                            zrtc::encode_audio_rtp_out(assigned_token, &protected)
                                .ok()
                                .is_some_and(|wire| socket.send_to(&wire, relay_addr).is_ok())
                        };
                        if sent_ok {
                            tx_packets += 1;
                            tx_octets += rtp.payload.len() as u64;
                        }
                    }
                }
            }

            // RX audio playout (in-order decode, Opus in-band FEC recovery, or bounded PLC)
            if let Some(ref eng) = audio {
                match jitter.pop_with_fec() {
                    JitterPop::Packet(pkt) => {
                        consecutive_plc = 0;
                        if let Ok(pcm) =
                            codec.decode_frame(Some(&pkt.payload), Some(pkt.payload_type))
                        {
                            eng.push_playback(&pcm);
                        }
                    }
                    JitterPop::MissingWithNext {
                        next_pt,
                        next_payload,
                    } => {
                        consecutive_plc = 0;
                        rx_fec_count += 1;
                        if let Ok(pcm) = codec.decode_fec_frame(&next_payload, Some(next_pt)) {
                            eng.push_playback(&pcm);
                        }
                    }
                    JitterPop::Missing if rx_ever_received && consecutive_plc < 3 => {
                        let atten = match consecutive_plc {
                            0 => 1.0f32,
                            1 => 0.72f32,
                            _ => 0.40f32,
                        };
                        consecutive_plc += 1;
                        rx_plc_count += 1;
                        if let Ok(mut pcm) = codec.decode_frame(None, None) {
                            if atten < 0.99 {
                                for s in &mut pcm {
                                    *s = (*s as f32 * atten).round() as i16;
                                }
                            }
                            eng.push_playback(&pcm);
                        }
                    }
                    JitterPop::Missing | JitterPop::NotPrimed => {}
                }
            }

            // Periodic RTCP Sender Report (PT=200)
            if last_rtcp_sent.elapsed() >= RTCP_SR_INTERVAL {
                last_rtcp_sent = Instant::now();
                let (ntp_sec, ntp_frac) = RtcpSenderReport::now_ntp();
                let sr = RtcpSenderReport {
                    ssrc: local_ssrc,
                    ntp_sec,
                    ntp_frac,
                    rtp_timestamp: rtp_ts,
                    sender_packet_count: tx_packets as u32,
                    sender_octet_count: tx_octets as u32,
                };
                let raw_sr = sr.encode();
                let rtcp_wire_body = if srtcp_enabled {
                    tx_srtp.protect_rtcp(&raw_sr).ok()
                } else {
                    Some(raw_sr)
                };
                if let Some(rtcp_body) = rtcp_wire_body {
                    if p2p.is_active() {
                        if let Some(peer) = p2p.active_peer {
                            if let Ok(wire) = zrtc::encode_p2p(
                                p2p.header(P2P_CMD_AUDIO_RTCP),
                                &P2pPayload::AudioRtcp(rtcp_body),
                            ) {
                                let _ = socket.send_to(&wire, peer);
                            }
                        }
                    } else if let Ok(wire) = zrtc::encode_audio_rtcp_out(assigned_token, &rtcp_body)
                    {
                        let _ = socket.send_to(&wire, relay_addr);
                    }
                }
            }

            // Periodic Stats event
            if last_stats_sent.elapsed() >= STATS_INTERVAL {
                last_stats_sent = Instant::now();
                let video_active = video.hub.is_some();
                let a_cap_rate = audio.as_ref().map_or(0, |a| a.capture_sample_rate);
                let a_play_rate = audio.as_ref().map_or(0, |a| a.playback_sample_rate);
                let a_play_underrun = audio.as_ref().map_or(0, |a| a.playback_underruns());
                let a_mic_rms = audio.as_ref().map_or(0, |a| a.mic_rms_x1000());
                if video_active {
                    video.emit_diag_stats(
                        &cfg.call_id,
                        tx_packets,
                        rx_packets,
                        srtcp_enabled,
                        a_cap_rate,
                        a_play_rate,
                        a_play_underrun,
                        rx_fec_count,
                        rx_plc_count,
                        a_mic_rms,
                    );
                } else {
                    diag_log(
                        "audio_stats",
                        serde_json::json!({
                            "call_id": cfg.call_id,
                            "a_tx": tx_packets,
                            "a_rx": rx_packets,
                            "a_cap_rate": a_cap_rate,
                            "a_play_rate": a_play_rate,
                            "a_play_underrun": a_play_underrun,
                            "a_rx_fec": rx_fec_count,
                            "a_rx_plc": rx_plc_count,
                            "a_mic_rms": a_mic_rms,
                            "rtt_ms": last_rtt_ms,
                        }),
                    );
                }
                emitter.emit(&EngineEvent::Stats {
                    call_id: cfg.call_id.clone(),
                    tx_packets,
                    rx_packets,
                    rtt_ms: last_rtt_ms,
                    muted: muted.load(Ordering::Relaxed),
                    video_tx_packets: video_active
                        .then(|| video.tx_packets.load(Ordering::Relaxed)),
                    video_rx_packets: video_active.then_some(video.rx_packets),
                    video_rx_frames: video_active.then(|| video.rx_frames.load(Ordering::Relaxed)),
                });
            }
        }

        // Sleep briefly (1 ms timer resolution active) to keep audio pacing tight without busy spin.
        thread::sleep(Duration::from_millis(2));
    }

    // Teardown: stop audio devices first, notify P2P & relay EndCall, emit Ended.
    video.stop();
    drop(audio);
    if p2p.active_peer.is_some() {
        p2p.send_stop(&socket);
        if zrtp_ready {
            if let Ok(ctrl) = zrtc::encode_control(zrtc_seq, cfg.user_id, assigned_token, 0x02, "")
            {
                let _ = socket.send_to(&ctrl, relay_addr);
            }
        }
    }
    if zrtp_ready {
        for _ in 0..2 {
            let end_pkt = zrtc::encode_end_call(0, cfg.user_id, assigned_token, call_id_u32);
            let _ = socket.send_to(&end_pkt, relay_addr);
        }
    }

    emitter.emit(&EngineEvent::Ended {
        call_id: cfg.call_id,
        reason: end_reason.unwrap_or_else(|| "ended".into()),
    });
}

fn handle_inbound_audio_rtcp(
    payload: &[u8],
    srtcp_enabled: bool,
    rx_srtp: &mut Option<SrtpContext>,
) {
    let cleartext = if srtcp_enabled {
        let Some(ctx) = rx_srtp.as_mut() else {
            return;
        };
        match ctx.unprotect_rtcp(payload) {
            Ok(plain) => plain,
            Err(_) => return,
        }
    } else {
        payload.to_vec()
    };
    let _sr = RtcpSenderReport::decode(&cleartext);
}

fn handle_inbound_audio_rtp(
    payload: &[u8],
    rx_srtp: &mut Option<SrtpContext>,
    jitter: &mut JitterBuffer,
    rx_packets: &mut u64,
    rx_ever_received: &mut bool,
    remote_audio_ssrc: &mut Option<u32>,
) {
    let Some(ctx) = rx_srtp.as_mut() else {
        return;
    };
    let Ok(rtp_bytes) = ctx.unprotect_rtp(payload) else {
        return;
    };
    if let Some(pkt) = RtpPacket::decode(&rtp_bytes) {
        *rx_packets += 1;
        *rx_ever_received = true;
        *remote_audio_ssrc = Some(pkt.ssrc);
        jitter.push(pkt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl CaptureWriter {
        fn events(&self) -> Vec<serde_json::Value> {
            let bytes = self.0.lock().unwrap().clone();
            String::from_utf8_lossy(&bytes)
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect()
        }
    }

    #[test]
    fn relay_echo_prober_loopback() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let srv = thread::spawn(move || {
            let mut buf = [0u8; 1500];
            if let Ok((n, src)) = server.recv_from(&mut buf) {
                let _ = server.send_to(&buf[..n], src);
            }
        });

        let results = probe_relays(
            &[RelayEndpoint {
                ip: "127.0.0.1".into(),
                port,
            }],
            1000,
        );
        srv.join().unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].ok);
        assert!(results[0].rtt_ms < 500);
    }

    #[test]
    fn full_session_init_zrtp_srtp_loopback_and_end_call() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        server.set_nonblocking(true).unwrap();

        let got_rtp = Arc::new(AtomicBool::new(false));
        let got_end = Arc::new(AtomicBool::new(false));
        let got_rtp_srv = Arc::clone(&got_rtp);
        let got_end_srv = Arc::clone(&got_end);

        let srv = thread::spawn(move || {
            let mut buf = [0u8; 1500];
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                if let Ok((n, src)) = server.recv_from(&mut buf) {
                    if let Ok(pkt) = zrtc::decode_packet(&buf[..n]) {
                        match pkt {
                            ZrtcPacket::Signaling { header, .. }
                                if header.cmd == CMD_INIT_ZRTP_CALLER =>
                            {
                                let mut resp = Vec::new();
                                zrtc::SignalingHeader {
                                    msg_type: MSG_TYPE_RESPONSE,
                                    ver: header.ver,
                                    f08: 0,
                                    seq: header.seq,
                                    ssrc_f10: header.ssrc_f10,
                                    token: 0x1234_5678,
                                    cmd: CMD_INIT_ZRTP_CALLER,
                                    sub_cmd: header.sub_cmd,
                                }
                                .encode(&mut resp);
                                resp.extend_from_slice(&0u32.to_le_bytes()); // resCode = 0
                                resp.extend_from_slice(&0x0000_0001u32.to_le_bytes()); // f34
                                resp.extend_from_slice(&0x1234_5678u32.to_le_bytes()); // assignedToken
                                zrtc::write_str_u16(&mut resp, "relay-ok");
                                let _ = server.send_to(&resp, src);
                            }
                            ZrtcPacket::AudioRtpOut { token, payload } => {
                                assert_eq!(token, 0x1234_5678);
                                got_rtp_srv.store(true, Ordering::SeqCst);
                                // Echo back as AudioRtpIn (0x04)
                                let mut inbound = Vec::with_capacity(1 + payload.len());
                                inbound.push(zrtc::MSG_TYPE_AUDIO_RTP_IN);
                                inbound.extend_from_slice(&payload);
                                let _ = server.send_to(&inbound, src);
                            }
                            ZrtcPacket::Signaling { header, .. } if header.cmd == CMD_END_CALL => {
                                got_end_srv.store(true, Ordering::SeqCst);
                                break;
                            }
                            _ => {}
                        }
                    }
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });

        let capture = CaptureWriter::default();
        let emitter = EventEmitter::with_writer(capture.clone());

        let handle = CallSessionHandle::spawn(
            SessionConfig {
                video: false,
                video_codec: None,
                video_payload_type: None,
                camera_enabled: None,
                screen_share: None,
                screen_source: None,
                req_id: Some("req-1".into()),
                role: CallRole::Caller,
                call_id: "call-42".into(),
                user_id: 1001,
                partner_id: 2002,
                session: "sess-xyz".into(),
                server: RelayEndpoint {
                    ip: "127.0.0.1".into(),
                    port,
                },
                codec: r#"[{"name":"opus/48000/1","payload":113,"frmPtime":20,"dynamicFptime":0}]"#
                    .into(),
                payload_type: None,
                srtp_mode: 2,
                srtcp: Some(false),
                local_srtp_key: Some("0123456789abcdefABCDEFGHIJKLMN".into()),
                remote_srtp_key: None,
                local_ssrc: Some(0x1111_2222),
                extra: None,
                sub_cmd: None,
                p2p_candidates: Vec::new(),
                start_media: Some(true),
                muted: false,
                headless_audio: true,
            },
            emitter,
        )
        .unwrap();

        let wait_until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait_until && !got_rtp.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(15));
        }
        assert!(
            got_rtp.load(Ordering::SeqCst),
            "expected outbound SRTP RTP packet"
        );

        handle.set_mute(true);
        thread::sleep(Duration::from_millis(30));
        handle.end("hangup".into());
        srv.join().unwrap();
        assert!(got_end.load(Ordering::SeqCst), "expected EndCall packet");

        let events = capture.events();
        assert!(events.iter().any(|e| {
            e["event"] == "zrtp_ready"
                && e["assigned_token"] == 0x1234_5678u32
                && e["res_code"] == 0
        }));
        assert!(
            events
                .iter()
                .any(|e| e["event"] == "state" && e["state"] == "open")
        );
        assert!(
            events
                .iter()
                .any(|e| e["event"] == "ended" && e["reason"] == "hangup")
        );
        // Verify no secret leaked in any emitted event
        let dumped = format!("{events:?}");
        assert!(!dumped.contains("sess-xyz"));
    }

    #[test]
    fn set_remote_renegotiates_both_tx_and_rx_srtp_mode() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        server.set_nonblocking(true).unwrap();

        let shared_key = "0123456789abcdefABCDEFGHIJKLMN";
        let verified_mode1_tx = Arc::new(AtomicBool::new(false));
        let verified_mode0_tx = Arc::new(AtomicBool::new(false));
        let v1_srv = Arc::clone(&verified_mode1_tx);
        let v0_srv = Arc::clone(&verified_mode0_tx);

        let srv = thread::spawn(move || {
            let mut peer_rx_mode1 =
                SrtpContext::from_encoded(SrtpMode::AesCm128HmacSha1_80, shared_key).unwrap();
            let mut buf = [0u8; 1500];
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                if let Ok((n, src)) = server.recv_from(&mut buf) {
                    if let Ok(pkt) = zrtc::decode_packet(&buf[..n]) {
                        match pkt {
                            ZrtcPacket::Signaling { header, .. }
                                if header.cmd == CMD_INIT_ZRTP_CALLER =>
                            {
                                let mut resp = Vec::new();
                                zrtc::SignalingHeader {
                                    msg_type: MSG_TYPE_RESPONSE,
                                    ver: header.ver,
                                    f08: 0,
                                    seq: header.seq,
                                    ssrc_f10: header.ssrc_f10,
                                    token: 0x2222_3333,
                                    cmd: CMD_INIT_ZRTP_CALLER,
                                    sub_cmd: header.sub_cmd,
                                }
                                .encode(&mut resp);
                                resp.extend_from_slice(&0u32.to_le_bytes());
                                resp.extend_from_slice(&1u32.to_le_bytes());
                                resp.extend_from_slice(&0x2222_3333u32.to_le_bytes());
                                zrtc::write_str_u16(&mut resp, "ok");
                                let _ = server.send_to(&resp, src);
                            }
                            ZrtcPacket::AudioRtpOut { payload, .. } => {
                                if !v1_srv.load(Ordering::SeqCst) {
                                    // Must decrypt cleanly with Mode 1 (10B HMAC tag), proving TX renegotiated from Mode 2 -> Mode 1
                                    if peer_rx_mode1.unprotect_rtp(&payload).is_ok() {
                                        v1_srv.store(true, Ordering::SeqCst);
                                    }
                                } else if !v0_srv.load(Ordering::SeqCst) {
                                    // After downgrade to Mode 0, raw cleartext RTP decodes directly
                                    if let Some(rtp) = RtpPacket::decode(&payload) {
                                        if rtp.payload_type == 113 {
                                            // Echo plaintext RTP back to verify RX also downgraded to Mode 0
                                            let mut inbound = Vec::with_capacity(1 + payload.len());
                                            inbound.push(zrtc::MSG_TYPE_AUDIO_RTP_IN);
                                            inbound.extend_from_slice(&payload);
                                            let _ = server.send_to(&inbound, src);
                                            v0_srv.store(true, Ordering::SeqCst);
                                        }
                                    }
                                }
                            }
                            ZrtcPacket::Signaling { header, .. } if header.cmd == CMD_END_CALL => {
                                break;
                            }
                            _ => {}
                        }
                    }
                } else {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });

        let capture = CaptureWriter::default();
        let emitter = EventEmitter::with_writer(capture.clone());

        // Start caller with srtp_mode=2 (HMAC-SHA1-32) and start_media=false
        let handle = CallSessionHandle::spawn(
            SessionConfig {
                video: false,
                video_codec: None,
                video_payload_type: None,
                camera_enabled: None,
                screen_share: None,
                screen_source: None,
                req_id: Some("req-reneg".into()),
                role: CallRole::Caller,
                call_id: "call-reneg".into(),
                user_id: 1001,
                partner_id: 2002,
                session: "sess-reneg".into(),
                server: RelayEndpoint {
                    ip: "127.0.0.1".into(),
                    port,
                },
                codec: "opus/48000/1".into(),
                payload_type: Some(113),
                srtp_mode: 2,
                srtcp: Some(false),
                local_srtp_key: Some(shared_key.into()),
                remote_srtp_key: None,
                local_ssrc: Some(0x3333_4444),
                extra: None,
                sub_cmd: None,
                p2p_candidates: Vec::new(),
                start_media: Some(false),
                muted: false,
                headless_audio: true,
            },
            emitter,
        )
        .unwrap();

        // Renegotiate to srtp_mode=1 (HMAC-SHA1-80) WITHOUT resending remote_srtp_key
        handle.set_remote(RemoteUpdate {
            video: None,
            video_codec: None,
            video_payload_type: None,
            req_id: Some("rem-1".into()),
            codec: None,
            payload_type: None,
            srtp_mode: Some(1),
            srtcp: Some(false),
            remote_srtp_key: None,
            server: None,
            extra: None,
            p2p_candidates: None,
            start_media: Some(true),
        });

        let wait1 = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait1 && !verified_mode1_tx.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(15));
        }
        assert!(
            verified_mode1_tx.load(Ordering::SeqCst),
            "expected TX SRTP to renegotiate from mode 2 to mode 1"
        );

        // Renegotiate down to srtp_mode=0 (plaintext)
        handle.set_remote(RemoteUpdate {
            video: None,
            video_codec: None,
            video_payload_type: None,
            req_id: Some("rem-2".into()),
            codec: None,
            payload_type: None,
            srtp_mode: Some(0),
            srtcp: Some(false),
            remote_srtp_key: None,
            server: None,
            extra: None,
            p2p_candidates: None,
            start_media: Some(true),
        });

        let wait2 = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait2 && !verified_mode0_tx.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(15));
        }
        assert!(
            verified_mode0_tx.load(Ordering::SeqCst),
            "expected TX/RX SRTP to renegotiate to mode 0 plaintext"
        );

        handle.end("hangup".into());
        srv.join().unwrap();
    }
}

/// Maps Zalo's negotiated delta H.264 RTP payload type to its paired keyframe payload type.
/// Verified against ZaloCall.exe RtpVideoStreamReceiver (0xa7e78c..0xa7e7ca), real Zalo 1:1
/// pcapng (`PT=98` keyframe / `PT=97` delta), and live mobile RX logs (`v_rx_pts: [97, 98]`).
fn zalo_video_tx_pt(base_pt: u8, is_keyframe: bool) -> u8 {
    if !is_keyframe {
        return base_pt;
    }
    match base_pt {
        97 => 98,
        122 => 121,
        125 => 126,
        other => other,
    }
}

fn validate_video(codec: Option<&str>, pt: Option<u8>) -> Result<(), String> {
    if codec.is_some_and(|c| !c.eq_ignore_ascii_case("h264")) {
        return Err("video codec must be h264".into());
    }
    if pt.is_some_and(|p| p > 127) {
        return Err("video payload type must be <= 127".into());
    }
    Ok(())
}
fn video_crypto(mode: SrtpMode, key: Option<&str>) -> Option<SrtpContext> {
    if mode == SrtpMode::Disabled {
        Some(SrtpContext::disabled())
    } else {
        key.and_then(|k| SrtpContext::from_encoded(mode, k).ok())
    }
}
struct VideoTransport {
    relay: Option<SocketAddr>,
    token: u32,
    ready: bool,
    payload_type: u8,
    crypto: Option<SrtpContext>,
    sequence: u16,
    timestamp_base: u32,
    epoch: Instant,
}
struct SessionVideo {
    hub: Option<Arc<VideoFrameHub>>,
    worker: Option<JoinHandle<()>>,
    rx_worker: Option<JoinHandle<()>>,
    rx_au_tx: Option<Sender<Vec<u8>>>,
    stop_flag: Arc<AtomicBool>,
    camera: Arc<AtomicBool>,
    screen: Arc<AtomicBool>,
    screen_source: Arc<Mutex<String>>,
    screen_source_gen: Arc<AtomicU64>,
    force_idr: Arc<AtomicBool>,
    transport: Arc<Mutex<VideoTransport>>,
    tx_packets: Arc<AtomicU64>,
    tx_octets: Arc<AtomicU64>,
    tx_cap_ok: Arc<AtomicU64>,
    tx_cap_err: Arc<AtomicU64>,
    tx_enc_ok: Arc<AtomicU64>,
    tx_enc_err: Arc<AtomicU64>,
    tx_first_hex: Arc<Mutex<Option<String>>>,
    tx_dim: Arc<Mutex<Option<(u32, u32)>>>,
    payload_type: u8,
    ssrc: u32,
    remote_ssrc: Option<u32>,
    rx: Option<SrtpContext>,
    rx_key: Option<zeroize::Zeroizing<String>>,
    mode: SrtpMode,
    depacketizer: H264Depacketizer,
    #[cfg(test)]
    decoder: Option<H264VideoCodec>,
    rx_raw: u64,
    rx_octets: u64,
    rx_srtp_err: u64,
    rx_h264_reject: u64,
    rx_depack_ok: u64,
    rx_dec_err: Arc<AtomicU64>,
    rx_rtcp_count: u64,
    rx_pts: BTreeSet<u8>,
    rx_first_hex: Option<String>,
    rx_dim: Arc<Mutex<Option<(u32, u32)>>>,
    rx_packets: u64,
    rx_frames: Arc<AtomicU64>,
    rx_pli_req: Arc<AtomicBool>,
    rx_seq_init: bool,
    rx_base_ext_seq: u32,
    rx_max_ext_seq: u32,
    rx_cycles: u32,
    rx_last_seq: u16,
    rx_last_rr_expected: u32,
    rx_last_rr_received: u64,
    rx_last_sr_ntp_mid: u32,
    rx_last_sr_at: Option<Instant>,
    pli_pending: bool,
    last_pli: Instant,
    last_video_sr: Instant,
}
impl SessionVideo {
    fn new(cfg: &SessionConfig, audio_ssrc: u32) -> Self {
        let mode = SrtpMode::from_u8(cfg.srtp_mode).unwrap_or(SrtpMode::Disabled);
        let key = cfg
            .remote_srtp_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .or(cfg.local_srtp_key.as_deref());
        Self {
            hub: None,
            worker: None,
            rx_worker: None,
            rx_au_tx: None,
            stop_flag: Arc::new(AtomicBool::new(false)),
            camera: Arc::new(AtomicBool::new(cfg.camera_enabled.unwrap_or(cfg.video))),
            screen: Arc::new(AtomicBool::new(cfg.screen_share.unwrap_or(false))),
            screen_source: Arc::new(Mutex::new(
                cfg.screen_source.clone().unwrap_or_default(),
            )),
            screen_source_gen: Arc::new(AtomicU64::new(0)),
            force_idr: Arc::new(AtomicBool::new(true)),
            transport: Arc::new(Mutex::new(VideoTransport {
                relay: None,
                token: 0,
                ready: false,
                payload_type: cfg.video_payload_type.unwrap_or(97),
                crypto: video_crypto(mode, cfg.local_srtp_key.as_deref()),
                sequence: random_u16(),
                timestamp_base: random_u32_nonzero(),
                epoch: Instant::now(),
            })),
            tx_packets: Arc::new(AtomicU64::new(0)),
            tx_octets: Arc::new(AtomicU64::new(0)),
            tx_cap_ok: Arc::new(AtomicU64::new(0)),
            tx_cap_err: Arc::new(AtomicU64::new(0)),
            tx_enc_ok: Arc::new(AtomicU64::new(0)),
            tx_enc_err: Arc::new(AtomicU64::new(0)),
            tx_first_hex: Arc::new(Mutex::new(None)),
            tx_dim: Arc::new(Mutex::new(None)),
            payload_type: cfg.video_payload_type.unwrap_or(97),
            // Verified against real Zalo 1:1 video pcapng: audio (0x03/0x04) and video (0x0D/0x0E)
            // share the same session SSRC registered during ZRTP init.
            ssrc: audio_ssrc,
            remote_ssrc: None,
            rx: video_crypto(mode, key),
            rx_key: key.map(|k| zeroize::Zeroizing::new(k.to_owned())),
            mode,
            depacketizer: H264Depacketizer::default(),
            #[cfg(test)]
            decoder: None,
            rx_raw: 0,
            rx_octets: 0,
            rx_srtp_err: 0,
            rx_h264_reject: 0,
            rx_depack_ok: 0,
            rx_dec_err: Arc::new(AtomicU64::new(0)),
            rx_rtcp_count: 0,
            rx_pts: BTreeSet::new(),
            rx_first_hex: None,
            rx_dim: Arc::new(Mutex::new(None)),
            rx_packets: 0,
            rx_frames: Arc::new(AtomicU64::new(0)),
            rx_pli_req: Arc::new(AtomicBool::new(false)),
            rx_seq_init: false,
            rx_base_ext_seq: 0,
            rx_max_ext_seq: 0,
            rx_cycles: 0,
            rx_last_seq: 0,
            rx_last_rr_expected: 0,
            rx_last_rr_received: 0,
            rx_last_sr_ntp_mid: 0,
            rx_last_sr_at: None,
            pli_pending: false,
            last_pli: Instant::now() - Duration::from_secs(2),
            last_video_sr: Instant::now() - Duration::from_secs(2),
        }
    }
    fn reset_rx_stats(&mut self) {
        self.rx_seq_init = false;
        self.rx_base_ext_seq = 0;
        self.rx_max_ext_seq = 0;
        self.rx_cycles = 0;
        self.rx_last_seq = 0;
        self.rx_last_rr_expected = 0;
        self.rx_last_rr_received = self.rx_packets;
        self.rx_last_sr_ntp_mid = 0;
        self.rx_last_sr_at = None;
    }
    fn record_rx_seq(&mut self, seq: u16) {
        if !self.rx_seq_init {
            self.rx_seq_init = true;
            self.rx_last_seq = seq;
            self.rx_cycles = 0;
            self.rx_base_ext_seq = seq as u32;
            self.rx_max_ext_seq = seq as u32;
            self.rx_last_rr_expected = 0;
            self.rx_last_rr_received = self.rx_packets.saturating_sub(1);
            return;
        }
        let delta = seq.wrapping_sub(self.rx_last_seq) as i16;
        if delta > 0 {
            if seq < self.rx_last_seq {
                self.rx_cycles = self.rx_cycles.wrapping_add(1);
            }
            self.rx_last_seq = seq;
            let ext = (self.rx_cycles << 16) | (seq as u32);
            if ext > self.rx_max_ext_seq {
                self.rx_max_ext_seq = ext;
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn emit_diag_stats(
        &self,
        call_id: &str,
        a_tx: u64,
        a_rx: u64,
        srtcp: bool,
        a_cap_rate: u32,
        a_play_rate: u32,
        a_play_underrun: u64,
        a_rx_fec: u64,
        a_rx_plc: u64,
        a_mic_rms: u32,
    ) {
        let pts: Vec<u8> = self.rx_pts.iter().copied().collect();
        let tx_dim = self
            .tx_dim
            .lock()
            .unwrap()
            .map(|(w, h)| format!("{w}x{h}"));
        let rx_dim = self
            .rx_dim
            .lock()
            .unwrap()
            .map(|(w, h)| format!("{w}x{h}"));
        diag_log(
            "video_stats",
            serde_json::json!({
                "call_id": call_id,
                "ssrc": self.ssrc,
                "remote_ssrc": self.remote_ssrc,
                "srtp_mode": format!("{:?}", self.mode),
                "srtcp": srtcp,
                "v_pt": self.payload_type,
                "cam": self.camera(),
                "screen": self.screen(),
                "tx_dim": tx_dim,
                "rx_dim": rx_dim,
                "a_tx": a_tx,
                "a_rx": a_rx,
                "a_cap_rate": a_cap_rate,
                "a_play_rate": a_play_rate,
                "a_play_underrun": a_play_underrun,
                "a_rx_fec": a_rx_fec,
                "a_rx_plc": a_rx_plc,
                "a_mic_rms": a_mic_rms,
                "v_tx_cap_ok": self.tx_cap_ok.load(Ordering::Relaxed),
                "v_tx_cap_err": self.tx_cap_err.load(Ordering::Relaxed),
                "v_tx_enc_ok": self.tx_enc_ok.load(Ordering::Relaxed),
                "v_tx_enc_err": self.tx_enc_err.load(Ordering::Relaxed),
                "v_tx_pkts": self.tx_packets.load(Ordering::Relaxed),
                "v_tx_octets": self.tx_octets.load(Ordering::Relaxed),
                "v_tx_first_hex": self.tx_first_hex.lock().unwrap().clone(),
                "v_rx_raw": self.rx_raw,
                "v_rx_octets": self.rx_octets,
                "v_rx_srtp_ok": self.rx_packets,
                "v_rx_srtp_err": self.rx_srtp_err,
                "v_rx_pts": pts,
                "v_rx_first_hex": self.rx_first_hex,
                "v_rx_h264_reject": self.rx_h264_reject,
                "v_rx_depack_ok": self.rx_depack_ok,
                "v_rx_frames": self.rx_frames.load(Ordering::Relaxed),
                "v_rx_dec_err": self.rx_dec_err.load(Ordering::Relaxed),
                "v_rtcp_rx": self.rx_rtcp_count,
            }),
        );
    }
    fn camera(&self) -> bool {
        self.camera.load(Ordering::Relaxed)
    }
    fn screen(&self) -> bool {
        self.screen.load(Ordering::Relaxed)
    }
    fn start(&mut self, cfg: &SessionConfig, socket: &UdpSocket, emitter: &EventEmitter) {
        if self.hub.is_some() {
            return;
        }
        let result = (|| {
            let hub = Arc::new(VideoFrameHub::new()?);
            let decoder = H264VideoCodec::new()?;
            let socket = socket
                .try_clone()
                .map_err(|_| "video socket clone failed")?;
            let stop = self.stop_flag.clone();
            stop.store(false, Ordering::Relaxed);
            let camera = self.camera.clone();
            let screen = self.screen.clone();
            let screen_source = self.screen_source.clone();
            let screen_source_gen = self.screen_source_gen.clone();
            let idr = self.force_idr.clone();
            let transport = self.transport.clone();
            let tx_packets = self.tx_packets.clone();
            let tx_octets = self.tx_octets.clone();
            let tx_cap_ok = self.tx_cap_ok.clone();
            let tx_cap_err = self.tx_cap_err.clone();
            let tx_enc_ok = self.tx_enc_ok.clone();
            let tx_enc_err = self.tx_enc_err.clone();
            let tx_first_hex = self.tx_first_hex.clone();
            let tx_dim = self.tx_dim.clone();
            let frames = hub.clone();
            let events = emitter.clone();
            let call_id = cfg.call_id.clone();
            let ssrc = self.ssrc;
            #[cfg(not(test))]
            let (rx_au_tx, rx_worker) = {
                let (au_tx, au_rx) = crossbeam_channel::bounded::<Vec<u8>>(8);
                let rx_hub = hub.clone();
                let rx_frames = self.rx_frames.clone();
                let rx_dec_err = self.rx_dec_err.clone();
                let rx_dim = self.rx_dim.clone();
                let rx_pli_req = self.rx_pli_req.clone();
                let mut rx_decoder = decoder;
                let j = thread::Builder::new()
                    .name("video-rx".into())
                    .spawn(move || {
                        let mut last_preview = Instant::now() - Duration::from_secs(1);
                        while let Ok(frame) = au_rx.recv() {
                            match rx_decoder.decode(&frame) {
                                Ok(Some((w, h, rgb))) => {
                                    rx_frames.fetch_add(1, Ordering::Relaxed);
                                    if let Ok(mut d) = rx_dim.try_lock() {
                                        *d = Some((w, h));
                                    }
                                    // Keep decoding reference frames under load. Only compress
                                    // the newest picture for the UI when frames queue up.
                                    if (au_rx.is_empty() || last_preview.elapsed() >= Duration::from_millis(100))
                                        && let Ok(jpeg) =
                                        encode_rgb_to_jpeg(&rgb, w as u16, h as u16, 96)
                                    {
                                        rx_hub.push_remote_jpeg(jpeg);
                                        last_preview = Instant::now();
                                    }
                                }
                                Ok(None) => {}
                                Err(_) => {
                                    rx_dec_err.fetch_add(1, Ordering::Relaxed);
                                    rx_pli_req.store(true, Ordering::Relaxed);
                                }
                            }
                        }
                    })
                    .map_err(|_| "video rx worker spawn failed")?;
                (Some(au_tx), Some(j))
            };
            let worker = thread::Builder::new()
                .name("video-tx".into())
                .spawn(move || {
                    let Ok(mut codec) = H264VideoCodec::new() else {
                        return;
                    };
                    let mut webcam = None;
                    let mut desktop = None;
                    let mut camera_retry = Instant::now();
                    let mut screen_retry = Instant::now();
                    let mut camera_frame = None;
                    let mut reported = false;
                    let mut last_screen_gen = u64::MAX;
                    let mut screen_fps = 30;
                    let mut last_camera_preview = Instant::now() - Duration::from_secs(1);
                    let mut last_screen_preview = last_camera_preview;
                    let mut ready_since: Option<Instant> = None;
                    let mut idr_burst_stage: u8 = 0;
                    let mut next = Instant::now();
                    while !stop.load(Ordering::Relaxed) {
                        if Instant::now() < next {
                            thread::sleep((next - Instant::now()).min(Duration::from_millis(4)));
                            continue;
                        }
                        let generation = screen_source_gen.load(Ordering::Acquire);
                        let sharing = screen.load(Ordering::Relaxed);
                        let cam_on = camera.load(Ordering::Relaxed);
                        if generation != last_screen_gen {
                            desktop = None;
                            screen_retry = Instant::now();
                            last_screen_gen = generation;
                            screen_fps = ScreenCaptureSpec::parse(&screen_source.lock().unwrap()).fps;
                            frames.clear_screen();
                            reported = false;
                            idr.store(true, Ordering::Relaxed);
                        }
                        let target_fps = if sharing { screen_fps } else { 30 };
                        next = Instant::now() + Duration::from_nanos(1_000_000_000 / target_fps as u64);
                        if !cam_on {
                            webcam = None;
                            camera_frame = None;
                            camera_retry = Instant::now();
                        } else if Instant::now() >= camera_retry {
                            // The webcam callback must not stall desktop capture.
                            let wait = if sharing { Duration::ZERO } else { Duration::from_millis(20) };
                            let captured = (|| {
                                if webcam.is_none() { webcam = Some(CameraCapturer::new()?); }
                                webcam.as_mut().unwrap().capture(wait)
                            })();
                            match captured {
                                Ok(Some(frame)) if camera.load(Ordering::Relaxed) => {
                                    if last_camera_preview.elapsed() >= Duration::from_millis(50) {
                                        last_camera_preview = Instant::now();
                                        if let Ok(jpeg) = encode_rgb_to_jpeg(&frame.rgb24,
                                            frame.width as u16, frame.height as u16, 86)
                                            && camera.load(Ordering::Relaxed) {
                                            frames.push_local_jpeg(jpeg);
                                        }
                                    }
                                    camera_frame = Some(frame);
                                }
                                Ok(_) => {}
                                Err(message) => {
                                    tx_cap_err.fetch_add(1, Ordering::Relaxed);
                                    webcam = None;
                                    camera_frame = None;
                                    frames.clear_local();
                                    camera_retry = Instant::now() + Duration::from_secs(2);
                                    events.emit(&EngineEvent::Error {
                                        req_id: None, call_id: Some(call_id.clone()),
                                        code: "video_capture_failed", message,
                                    });
                                }
                            }
                        }
                        let current = || !stop.load(Ordering::Relaxed)
                            && screen_source_gen.load(Ordering::Acquire) == generation
                            && screen.load(Ordering::Relaxed) == sharing
                            && camera.load(Ordering::Relaxed) == cam_on;
                        if !current() { continue; }
                        let frame = if sharing {
                            if Instant::now() < screen_retry { continue; }
                            let captured = (|| {
                                if desktop.is_none() {
                                    let spec = ScreenCaptureSpec::parse(&screen_source.lock().unwrap());
                                    desktop = Some(ScreenCapturer::new(spec)?);
                                }
                                desktop.as_mut().unwrap().capture(camera_frame.is_some())
                            })();
                            let mut frame = match captured {
                                Ok(frame) => frame,
                                Err(message) => {
                                    tx_cap_err.fetch_add(1, Ordering::Relaxed);
                                    desktop = None;
                                    if !current() { continue; }
                                    screen_retry = Instant::now() + Duration::from_secs(2);
                                    frames.clear_screen();
                                    events.emit(&EngineEvent::Error {
                                        req_id: None, call_id: Some(call_id.clone()),
                                        code: "screen_capture_failed", message,
                                    });
                                    continue;
                                }
                            };
                            if last_screen_preview.elapsed() >= Duration::from_millis(80) {
                                last_screen_preview = Instant::now();
                                if let Ok(jpeg) = encode_rgb_to_jpeg(&frame.rgb24,
                                    frame.width as u16, frame.height as u16, 86)
                                    && current() {
                                    frames.push_screen_jpeg(jpeg);
                                }
                            }
                            if let Some(cam) = &camera_frame {
                                frame.append_camera(cam, (frame.width / 5 & !1).max(2));
                            }
                            frame
                        } else if let Some(frame) = camera_frame.take() {
                            frame
                        } else {
                            continue;
                        };
                        if !current() { continue; }
                        tx_cap_ok.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut d) = tx_dim.try_lock() {
                            *d = Some((frame.width, frame.height));
                        }
                        if !transport.lock().unwrap().ready {
                            ready_since = None;
                            idr_burst_stage = 0;
                            continue;
                        }
                        let elapsed_ready = ready_since.get_or_insert_with(Instant::now).elapsed();
                        let burst_idr = match idr_burst_stage {
                            0 => {
                                idr_burst_stage = 1;
                                true
                            }
                            1 if elapsed_ready >= Duration::from_millis(500) => {
                                idr_burst_stage = 2;
                                true
                            }
                            2 if elapsed_ready >= Duration::from_millis(1500) => {
                                idr_burst_stage = 3;
                                true
                            }
                            3 if elapsed_ready >= Duration::from_millis(3000) => {
                                idr_burst_stage = 4;
                                true
                            }
                            _ => false,
                        };
                        let want_idr = idr.swap(false, Ordering::Relaxed) || burst_idr;
                        match codec.encode_with_profile(
                            &frame.yuv420,
                            frame.width,
                            frame.height,
                            want_idr,
                            sharing,
                            target_fps,
                        ) {
                            Ok(annex_b) => {
                                tx_enc_ok.fetch_add(1, Ordering::Relaxed);
                                let mut net = transport.lock().unwrap();
                                if !net.ready || !current() {
                                    continue;
                                }
                                let Some(relay) = net.relay else { continue };
                                let timestamp = net.timestamp_base.wrapping_add(
                                    (net.epoch.elapsed().as_micros() * 90_000 / 1_000_000) as u32,
                                );
                                let is_key = is_keyframe_annex_b(&annex_b);
                                let tx_pt = zalo_video_tx_pt(net.payload_type, is_key);
                                for (payload, marker) in packetize_zalo_annex_b(&annex_b, 1180) {
                                    if let Ok(mut first) = tx_first_hex.try_lock() {
                                        if first.is_none() && !payload.is_empty() {
                                            let prefix: String = payload
                                                .iter()
                                                .take(12)
                                                .map(|b| format!("{b:02x}"))
                                                .collect();
                                            *first = Some(format!("pt{tx_pt}:{prefix}"));
                                        }
                                    }
                                    let payload_len = payload.len() as u64;
                                    let rtp = RtpPacket {
                                        marker,
                                        payload_type: tx_pt,
                                        sequence_number: net.sequence,
                                        timestamp,
                                        ssrc,
                                        payload,
                                    }
                                    .encode();
                                    net.sequence = net.sequence.wrapping_add(1);
                                    if let Some(crypto) = net.crypto.as_mut() {
                                        if let Ok(encrypted) = crypto.protect_rtp(&rtp) {
                                            if let Ok(packet) =
                                                zrtc::encode_video_rtp_out(net.token, &encrypted)
                                            {
                                                if socket.send_to(&packet, relay).is_ok() {
                                                    tx_packets.fetch_add(1, Ordering::Relaxed);
                                                    tx_octets
                                                        .fetch_add(payload_len, Ordering::Relaxed);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            Err(enc_err) => {
                                tx_enc_err.fetch_add(1, Ordering::Relaxed);
                                idr.store(true, Ordering::Relaxed);
                                if !reported {
                                    diag_log(
                                        "video_encode_err",
                                        serde_json::json!({
                                            "call_id": call_id,
                                            "w": frame.width,
                                            "h": frame.height,
                                            "err": enc_err,
                                        }),
                                    );
                                    events.emit(&EngineEvent::Error {
                                        req_id: None,
                                        call_id: Some(call_id.clone()),
                                        code: "video_encode_failed",
                                        message: "H.264 encoding failed".into(),
                                    });
                                    reported = true;
                                }
                            }
                        }
                    }
                })
                .map_err(|_| "video worker spawn failed")?;
            #[cfg(not(test))]
            let out = Ok::<_, String>((hub, worker, rx_au_tx, rx_worker));
            #[cfg(test)]
            let out = Ok::<_, String>((hub, decoder, worker));
            out
        })();
        match result {
            #[cfg(not(test))]
            Ok((hub, worker, rx_au_tx, rx_worker)) => {
                emitter.emit(&EngineEvent::VideoStreamReady {
                    call_id: cfg.call_id.clone(),
                    remote_video_url: hub.remote_url(),
                    local_video_url: hub.local_url(),
                    screen_video_url: hub.screen_url(),
                    camera_enabled: self.camera(),
                    screen_sharing: self.screen(),
                });
                self.hub = Some(hub);
                self.worker = Some(worker);
                self.rx_au_tx = rx_au_tx;
                self.rx_worker = rx_worker;
            }
            #[cfg(test)]
            Ok((hub, decoder, worker)) => {
                emitter.emit(&EngineEvent::VideoStreamReady {
                    call_id: cfg.call_id.clone(),
                    remote_video_url: hub.remote_url(),
                    local_video_url: hub.local_url(),
                    screen_video_url: hub.screen_url(),
                    camera_enabled: self.camera(),
                    screen_sharing: self.screen(),
                });
                self.hub = Some(hub);
                self.decoder = Some(decoder);
                self.worker = Some(worker);
            }
            Err(message) => emitter.emit(&EngineEvent::Error {
                req_id: None,
                call_id: Some(cfg.call_id.clone()),
                code: "video_start_failed",
                message,
            }),
        }
    }
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.rx_au_tx = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some(rx_worker) = self.rx_worker.take() {
            let _ = rx_worker.join();
        }
        if let Some(hub) = self.hub.take() {
            hub.clear_local();
            hub.clear_remote();
            hub.shutdown();
        }
        #[cfg(test)]
        {
            self.decoder = None;
        }
        self.depacketizer = H264Depacketizer::default();
        self.remote_ssrc = None;
        self.reset_rx_stats();
    }
    fn configure_transport(&self, relay: SocketAddr, token: u32, ready: bool) {
        let mut net = self.transport.lock().unwrap();
        net.relay = Some(relay);
        net.token = token;
        net.ready = ready;
        net.payload_type = self.payload_type;
    }
    fn update_crypto(
        &mut self,
        mode: SrtpMode,
        local: Option<&str>,
        remote: Option<&str>,
        tx_changed: bool,
    ) {
        self.mode = mode;
        self.rx_key = remote.map(|s| zeroize::Zeroizing::new(s.to_owned()));
        self.rx = video_crypto(mode, remote);
        self.remote_ssrc = None;
        self.depacketizer = H264Depacketizer::default();
        self.pli_pending = true;
        if tx_changed {
            self.transport.lock().unwrap().crypto = video_crypto(mode, local);
            self.force_idr.store(true, Ordering::Relaxed);
        }
    }
    fn receive(&mut self, payload: &[u8]) {
        if self.hub.is_none() || payload.len() < 12 {
            return;
        }
        self.rx_raw += 1;
        let ssrc = u32::from_be_bytes(payload[8..12].try_into().unwrap());
        let clear = if self.remote_ssrc != Some(ssrc) {
            let Some(mut candidate) =
                video_crypto(self.mode, self.rx_key.as_deref().map(|s| s.as_str()))
            else {
                self.rx_srtp_err += 1;
                return;
            };
            let Ok(clear) = candidate.unprotect_rtp(payload) else {
                self.rx_srtp_err += 1;
                return;
            };
            self.rx = Some(candidate);
            self.remote_ssrc = Some(ssrc);
            self.depacketizer = H264Depacketizer::default();
            self.reset_rx_stats();
            self.pli_pending = true;
            clear
        } else {
            let Some(rx) = self.rx.as_mut() else {
                self.rx_srtp_err += 1;
                return;
            };
            let Ok(clear) = rx.unprotect_rtp(payload) else {
                self.rx_srtp_err += 1;
                return;
            };
            clear
        };
        let Some(packet) = RtpPacket::decode(&clear) else {
            self.rx_srtp_err += 1;
            return;
        };
        self.rx_packets += 1;
        self.rx_octets += packet.payload.len() as u64;
        self.record_rx_seq(packet.sequence_number);
        self.rx_pts.insert(packet.payload_type);
        if self.rx_first_hex.is_none() && !packet.payload.is_empty() {
            let prefix: String = packet
                .payload
                .iter()
                .take(12)
                .map(|b| format!("{b:02x}"))
                .collect();
            self.rx_first_hex = Some(format!("pt{}:{}", packet.payload_type, prefix));
        }
        // ZaloCall.exe registers ULPFEC=119 and RED=118; phones also emit keyframes/delta frames
        // across dynamic PTs (e.g. PT=121/122 in real Zalo captures) and occasional padding packets.
        const ZALO_RED_PT: u8 = 118;
        const ZALO_ULPFEC_PT: u8 = 119;
        if packet.payload_type == ZALO_ULPFEC_PT || packet.payload.is_empty() {
            return;
        }
        let h264_payload: &[u8] = if packet.payload_type == ZALO_RED_PT {
            let Some((inner_pt, inner_payload)) = unwrap_red_payload(&packet.payload) else {
                self.rx_h264_reject += 1;
                return;
            };
            if inner_pt == ZALO_ULPFEC_PT || inner_payload.is_empty() {
                return;
            }
            inner_payload
        } else {
            &packet.payload
        };
        if !is_plausible_h264_rtp_payload(h264_payload) {
            self.rx_h264_reject += 1;
            return;
        }
        for frame in self.depacketizer.push(
            packet.sequence_number,
            packet.timestamp,
            packet.marker,
            h264_payload,
        ) {
            self.rx_depack_ok += 1;
            #[cfg(not(test))]
            if let Some(tx) = &self.rx_au_tx {
                if tx.try_send(frame).is_err() {
                    // Lost a reference picture. Ask for a fresh keyframe.
                    self.pli_pending = true;
                }
            }
            #[cfg(test)]
            {
                let Some(decoder) = self.decoder.as_mut() else {
                    return;
                };
                match decoder.decode(&frame) {
                    Ok(Some((w, h, rgb))) => {
                        self.rx_frames.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut d) = self.rx_dim.try_lock() {
                            *d = Some((w, h));
                        }
                        if let Ok(jpeg) = encode_rgb_to_jpeg(&rgb, w as u16, h as u16, 96) {
                            if let Some(hub) = &self.hub {
                                hub.push_remote_jpeg(jpeg);
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.rx_dec_err.fetch_add(1, Ordering::Relaxed);
                        self.pli_pending = true;
                    }
                }
            }
        }
    }
    fn send_video_sr(&mut self, socket: &UdpSocket, relay: SocketAddr, token: u32, srtcp: bool) {
        let (ntp_sec, ntp_frac) = RtcpSenderReport::now_ntp();
        let report_block = self.remote_ssrc.map(|source_ssrc| {
            let expected = if self.rx_seq_init {
                self.rx_max_ext_seq
                    .wrapping_sub(self.rx_base_ext_seq)
                    .wrapping_add(1)
            } else {
                0
            };
            let expected_interval = expected.saturating_sub(self.rx_last_rr_expected);
            let received_interval = self
                .rx_packets
                .saturating_sub(self.rx_last_rr_received)
                .min(u32::MAX as u64) as u32;
            let lost_interval = expected_interval.saturating_sub(received_interval);
            let fraction_lost = if expected_interval == 0 || lost_interval == 0 {
                0
            } else {
                ((lost_interval as u64 * 256) / expected_interval as u64).min(255) as u8
            };
            let cumulative_lost = (expected as i64 - self.rx_packets as i64)
                .clamp(-(1 << 23), (1 << 23) - 1) as i32;
            self.rx_last_rr_expected = expected;
            self.rx_last_rr_received = self.rx_packets;
            let dlsr = self
                .rx_last_sr_at
                .map(|t| (t.elapsed().as_secs_f64() * 65536.0).min(u32::MAX as f64) as u32)
                .unwrap_or(0);
            RtcpReportBlock {
                source_ssrc,
                fraction_lost,
                cumulative_lost,
                extended_highest_seq: self.rx_max_ext_seq,
                interarrival_jitter: 0,
                last_sr_ntp_mid: self.rx_last_sr_ntp_mid,
                delay_since_last_sr: dlsr,
            }
        });
        let remb = self
            .remote_ssrc
            .map(|media_ssrc| (VIDEO_REMB_BITRATE_BPS, media_ssrc));
        let protected = {
            let mut net = self.transport.lock().unwrap();
            let rtp_ts = net.timestamp_base.wrapping_add(
                (net.epoch.elapsed().as_micros() * 90_000 / 1_000_000) as u32,
            );
            let sr = RtcpSenderReport {
                ssrc: self.ssrc,
                ntp_sec,
                ntp_frac,
                rtp_timestamp: rtp_ts,
                sender_packet_count: self.tx_packets.load(Ordering::Relaxed) as u32,
                sender_octet_count: self.tx_octets.load(Ordering::Relaxed) as u32,
            };
            let raw = encode_compound_video_rtcp(&sr, report_block.as_ref(), "zcall", remb);
            if srtcp {
                net.crypto
                    .as_mut()
                    .and_then(|ctx| ctx.protect_rtcp(&raw).ok())
            } else {
                Some(raw)
            }
        };
        if let Some(body) = protected {
            if let Ok(packet) = zrtc::encode_video_rtcp_out(token, &body) {
                let _ = socket.send_to(&packet, relay);
            }
        }
        self.last_video_sr = Instant::now();
    }
    fn send_pli(
        &mut self,
        socket: &UdpSocket,
        relay: SocketAddr,
        token: u32,
        srtcp: bool,
        fallback_remote_ssrc: Option<u32>,
    ) {
        if self.last_pli.elapsed() < Duration::from_millis(500) {
            return;
        }
        // RFC 4585 PSFB PLI: sender SSRC followed by media source SSRC.
        let media_ssrc = self.remote_ssrc.or(fallback_remote_ssrc).unwrap_or(0);
        let mut pli = vec![0x81, 206, 0, 2];
        pli.extend_from_slice(&self.ssrc.to_be_bytes());
        pli.extend_from_slice(&media_ssrc.to_be_bytes());
        let protected = if srtcp {
            self.transport
                .lock()
                .unwrap()
                .crypto
                .as_mut()
                .and_then(|ctx| ctx.protect_rtcp(&pli).ok())
        } else {
            Some(pli)
        };
        if let Some(body) = protected {
            if let Ok(packet) = zrtc::encode_video_rtcp_out(token, &body) {
                let _ = socket.send_to(&packet, relay);
            }
        }
        self.last_pli = Instant::now();
        self.pli_pending = false;
    }
    fn receive_rtcp(&mut self, payload: &[u8], srtcp: bool) {
        self.rx_rtcp_count += 1;
        let clear = if srtcp {
            let Some(rx) = self.rx.as_mut() else { return };
            let Ok(p) = rx.unprotect_rtcp(payload) else {
                return;
            };
            p
        } else {
            payload.to_vec()
        };
        let mut offset = 0;
        while offset + 4 <= clear.len() {
            let p = &clear[offset..];
            let len = (u16::from_be_bytes([p[2], p[3]]) as usize + 1) * 4;
            if len < 4 || len > p.len() || p[0] >> 6 != 2 {
                break;
            }
            if p[1] == 200 && len >= 28 {
                if let Some(sr) = RtcpSenderReport::decode(&p[..len]) {
                    self.rx_last_sr_ntp_mid =
                        ((sr.ntp_sec & 0xFFFF) << 16) | (sr.ntp_frac >> 16);
                    self.rx_last_sr_at = Some(Instant::now());
                }
            } else if p[1] == 206 && p[0] & 31 == 1 && len >= 12 {
                let target = u32::from_be_bytes(p[8..12].try_into().unwrap());
                if target == 0 || target == self.ssrc {
                    self.force_idr.store(true, Ordering::Relaxed);
                }
            }
            offset += len;
        }
    }
}
impl Drop for SessionVideo {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod video_tests {
    use super::*;
    use crate::h264::packetize_annex_b;
    use std::io::{Read, Write};
    fn config() -> SessionConfig {
        SessionConfig {
            req_id: None,
            role: CallRole::Caller,
            call_id: "video-test".into(),
            user_id: 1,
            partner_id: 2,
            session: "private-session".into(),
            server: RelayEndpoint {
                ip: "127.0.0.1".into(),
                port: 9,
            },
            codec: "opus".into(),
            payload_type: None,
            srtp_mode: 1,
            srtcp: Some(true),
            local_srtp_key: Some("0123456789abcdefABCDEFGHIJKLMN".into()),
            remote_srtp_key: None,
            local_ssrc: Some(100),
            extra: None,
            sub_cmd: None,
            p2p_candidates: Vec::new(),
            start_media: Some(true),
            muted: false,
            video: true,
            video_codec: Some("h264".into()),
            video_payload_type: None,
            camera_enabled: Some(false),
            screen_share: Some(false),
            screen_source: None,
            headless_audio: true,
        }
    }
    #[test]
    fn video_srtp_decode_http_snapshot_and_srtcp_pli() {
        let cfg = config();
        let emitter = EventEmitter::with_writer(Vec::<u8>::new());
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut video = SessionVideo::new(&cfg, 100);
        video.start(&cfg, &socket, &emitter);
        assert_eq!(video.ssrc, 100);
        assert_eq!(video.payload_type, 97);
        assert!(video.hub.is_some());
        let mut encoder = H264VideoCodec::new().unwrap();
        let mut keyframe = vec![128; 64 * 48 * 3 / 2];
        keyframe[..64 * 48].fill(100);
        let encoded = encoder.encode(&keyframe, 64, 48, true).unwrap();
        let mut peer_tx = SrtpContext::from_encoded(
            SrtpMode::AesCm128HmacSha1_80,
            cfg.local_srtp_key.as_deref().unwrap(),
        )
        .unwrap();
        let mut seq = 65534u16;
        for (payload, marker) in packetize_annex_b(&encoded, 80) {
            let rtp = RtpPacket {
                marker,
                payload_type: 97,
                sequence_number: seq,
                timestamp: 90000,
                ssrc: 200,
                payload,
            }
            .encode();
            seq = seq.wrapping_add(1);
            let protected = peer_tx.protect_rtp(&rtp).unwrap();
            let inbound = [vec![zrtc::MSG_TYPE_VIDEO_RTP_IN], protected].concat();
            match zrtc::decode_packet(&inbound).unwrap() {
                ZrtcPacket::VideoRtpIn { payload } => video.receive(&payload),
                _ => panic!("expected video"),
            }
        }
        assert_eq!(video.remote_ssrc, Some(200));
        assert!(video.pli_pending);
        let hub = video.hub.as_ref().unwrap();
        let url = hub.remote_url().replace("/remote?", "/snapshot/remote?");
        let (addr, path) = url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(stream, "GET /{path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        assert!(response.starts_with(b"HTTP/1.1 200 OK"));
        assert!(response.ends_with(&[0xff, 0xd9]));
        video.send_pli(&socket, peer.local_addr().unwrap(), 42, true, None);
        let mut buf = [0; 1400];
        let (n, _) = peer.recv_from(&mut buf).unwrap();
        let ZrtcPacket::VideoRtcp { token, payload } = zrtc::decode_packet(&buf[..n]).unwrap()
        else {
            panic!("expected RTCP")
        };
        assert_eq!(token, 42);
        let mut peer_rx = SrtpContext::from_encoded(
            SrtpMode::AesCm128HmacSha1_80,
            cfg.local_srtp_key.as_deref().unwrap(),
        )
        .unwrap();
        let pli = peer_rx.unprotect_rtcp(&payload).unwrap();
        assert_eq!(&pli[..4], &[0x81, 206, 0, 2]);
        assert_eq!(&pli[4..8], &100u32.to_be_bytes());
        assert_eq!(&pli[8..12], &200u32.to_be_bytes());
        video.force_idr.store(false, Ordering::Relaxed);
        let mut incoming = vec![0x81, 206, 0, 2];
        incoming.extend_from_slice(&200u32.to_be_bytes());
        incoming.extend_from_slice(&100u32.to_be_bytes());
        video.receive_rtcp(&peer_tx.protect_rtcp(&incoming).unwrap(), true);
        assert!(video.force_idr.load(Ordering::Relaxed));
        video.stop();
        assert!(video.hub.is_none());
        assert!(video.worker.is_none());
    }

    #[test]
    fn video_rx_decodes_phone_pt121_pt122_red_and_skips_ulpfec_padding() {
        let cfg = config();
        let emitter = EventEmitter::with_writer(Vec::<u8>::new());
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut video = SessionVideo::new(&cfg, 100);
        video.start(&cfg, &socket, &emitter);
        let mut encoder = H264VideoCodec::new().unwrap();
        let mut frame1 = vec![128; 64 * 48 * 3 / 2];
        frame1[..64 * 48].fill(90);
        let idr = encoder.encode(&frame1, 64, 48, true).unwrap();
        let mut frame2 = vec![128; 64 * 48 * 3 / 2];
        frame2[..64 * 48].fill(140);
        let delta = encoder.encode(&frame2, 64, 48, false).unwrap();

        let mut peer_tx = SrtpContext::from_encoded(
            SrtpMode::AesCm128HmacSha1_80,
            cfg.local_srtp_key.as_deref().unwrap(),
        )
        .unwrap();
        let mut seq = 1560u16;
        // Keyframe sent on PT=121 (matching real Zalo mobile pcapng)
        for (payload, marker) in packetize_annex_b(&idr, 80) {
            let rtp = RtpPacket {
                marker,
                payload_type: 121,
                sequence_number: seq,
                timestamp: 90000,
                ssrc: 0x1beb_c37f,
                payload,
            }
            .encode();
            seq = seq.wrapping_add(1);
            video.receive(&peer_tx.protect_rtp(&rtp).unwrap());
        }
        assert_eq!(video.rx_frames.load(Ordering::Relaxed), 1);

        // Interleaved ULPFEC (PT=119) and non-H.264 padding (PT=100) must be ignored cleanly.
        for (pt, bad_payload) in [(119u8, vec![0x00, 0x01, 0x02]), (100u8, vec![0x80, 0x00, 0x00])]
        {
            let rtp = RtpPacket {
                marker: false,
                payload_type: pt,
                sequence_number: seq,
                timestamp: 90000,
                ssrc: 0x1beb_c37f,
                payload: bad_payload,
            }
            .encode();
            seq = seq.wrapping_add(1);
            video.receive(&peer_tx.protect_rtp(&rtp).unwrap());
        }

        // Delta frame wrapped in RED (PT=118) with inner PT=122 must decode cleanly too.
        for (payload, marker) in packetize_annex_b(&delta, 1000) {
            let mut red = vec![122u8];
            red.extend_from_slice(&payload);
            let rtp = RtpPacket {
                marker,
                payload_type: 118,
                sequence_number: seq,
                timestamp: 93000,
                ssrc: 0x1beb_c37f,
                payload: red,
            }
            .encode();
            seq = seq.wrapping_add(1);
            video.receive(&peer_tx.protect_rtp(&rtp).unwrap());
        }
        assert_eq!(video.rx_frames.load(Ordering::Relaxed), 2);
        video.stop();
    }
    #[test]
    fn p2p_video_and_independent_audio_video_crypto() {
        let cfg = config();
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = socket.local_addr().unwrap();
        let mut p2p = P2pState::new(true, &[], 0);
        assert!(matches!(
            p2p.handle_packet(&socket, peer, P2pPayload::VideoRtp(vec![1])),
            Some(P2pMedia::VideoRtp(_))
        ));
        assert!(matches!(
            p2p.handle_packet(&socket, peer, P2pPayload::VideoRtcp(vec![2])),
            Some(P2pMedia::VideoRtcp(_))
        ));
        let mut video = SessionVideo::new(&cfg, 100);
        let mut audio = SrtpContext::from_encoded(
            SrtpMode::AesCm128HmacSha1_80,
            cfg.local_srtp_key.as_deref().unwrap(),
        )
        .unwrap();
        let mut audio_peer = SrtpContext::from_encoded(
            SrtpMode::AesCm128HmacSha1_80,
            cfg.local_srtp_key.as_deref().unwrap(),
        )
        .unwrap();
        let mut video_peer = SrtpContext::from_encoded(
            SrtpMode::AesCm128HmacSha1_80,
            cfg.local_srtp_key.as_deref().unwrap(),
        )
        .unwrap();
        for (seq, ssrc) in [(65535, 100), (2, 101), (0, 100), (3, 101)] {
            let rtp = RtpPacket {
                marker: true,
                payload_type: if ssrc == 100 { 113 } else { 97 },
                sequence_number: seq,
                timestamp: 1,
                ssrc,
                payload: vec![1],
            }
            .encode();
            if ssrc == 100 {
                assert_eq!(
                    audio_peer
                        .unprotect_rtp(&audio.protect_rtp(&rtp).unwrap())
                        .unwrap(),
                    rtp
                );
            } else {
                let encrypted = video
                    .transport
                    .lock()
                    .unwrap()
                    .crypto
                    .as_mut()
                    .unwrap()
                    .protect_rtp(&rtp)
                    .unwrap();
                assert_eq!(video_peer.unprotect_rtp(&encrypted).unwrap(), rtp);
            }
        }
        video.update_crypto(SrtpMode::Disabled, None, None, true);
        assert_eq!(video.rx.as_ref().unwrap().mode(), SrtpMode::Disabled);
        assert_eq!(
            video
                .transport
                .lock()
                .unwrap()
                .crypto
                .as_ref()
                .unwrap()
                .mode(),
            SrtpMode::Disabled
        );
        assert!(validate_video(Some("vp8"), None).is_err());
        assert!(validate_video(None, Some(128)).is_err());
    }
    #[test]
    fn hub_starts_lazily_and_restarts_cleanly() {
        let mut cfg = config();
        cfg.video = false;
        let emitter = EventEmitter::with_writer(Vec::<u8>::new());
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut video = SessionVideo::new(&cfg, 100);
        assert!(video.hub.is_none());
        video.start(&cfg, &socket, &emitter);
        let url = video.hub.as_ref().unwrap().remote_url();
        video.start(&cfg, &socket, &emitter);
        assert_eq!(video.hub.as_ref().unwrap().remote_url(), url);
        video.stop();
        video.start(&cfg, &socket, &emitter);
        assert_ne!(video.hub.as_ref().unwrap().remote_url(), url);
        video.stop();
    }

    #[test]
    fn zalo_video_tx_pt_maps_keyframes_and_rx_decodes_pt98_pt97_raw_annex_b() {
        assert_eq!(zalo_video_tx_pt(97, true), 98);
        assert_eq!(zalo_video_tx_pt(97, false), 97);
        assert_eq!(zalo_video_tx_pt(122, true), 121);
        assert_eq!(zalo_video_tx_pt(122, false), 122);
        assert_eq!(zalo_video_tx_pt(125, true), 126);
        assert_eq!(zalo_video_tx_pt(125, false), 125);

        let cfg = config();
        let emitter = EventEmitter::with_writer(Vec::<u8>::new());
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut video = SessionVideo::new(&cfg, 100);
        video.start(&cfg, &socket, &emitter);

        let mut encoder = H264VideoCodec::new().unwrap();
        let mut f1 = vec![128; 64 * 48 * 3 / 2];
        f1[..64 * 48].fill(85);
        let idr = encoder.encode(&f1, 64, 48, true).unwrap();
        let mut f2 = vec![128; 64 * 48 * 3 / 2];
        f2[..64 * 48].fill(150);
        let delta = encoder.encode(&f2, 64, 48, false).unwrap();

        let mut peer_tx = SrtpContext::from_encoded(
            SrtpMode::AesCm128HmacSha1_80,
            cfg.local_srtp_key.as_deref().unwrap(),
        )
        .unwrap();
        let mut seq = 500u16;
        // Phone keyframe: PT=98 + Zalo raw-Annex-B FU-A (1c 80 00 00 01 ...)
        let idr_pkts = packetize_zalo_annex_b(&idr, 24);
        assert!(idr_pkts.len() >= 2);
        for (payload, marker) in idr_pkts {
            let rtp = RtpPacket {
                marker,
                payload_type: 98,
                sequence_number: seq,
                timestamp: 90000,
                ssrc: 313_120_077,
                payload,
            }
            .encode();
            seq = seq.wrapping_add(1);
            video.receive(&peer_tx.protect_rtp(&rtp).unwrap());
        }
        assert_eq!(video.rx_frames.load(Ordering::Relaxed), 1);
        assert_eq!(video.rx_h264_reject, 0);
        assert!(
            video
                .rx_first_hex
                .as_deref()
                .is_some_and(|s| s.starts_with("pt98:1c80000001"))
        );

        // Phone delta frame: PT=97 + Zalo single-packet raw Annex-B (00 00 00 01 ...)
        for (payload, marker) in packetize_zalo_annex_b(&delta, 1180) {
            let rtp = RtpPacket {
                marker,
                payload_type: 97,
                sequence_number: seq,
                timestamp: 96000,
                ssrc: 313_120_077,
                payload,
            }
            .encode();
            seq = seq.wrapping_add(1);
            video.receive(&peer_tx.protect_rtp(&rtp).unwrap());
        }
        assert_eq!(video.rx_frames.load(Ordering::Relaxed), 2);
        assert_eq!(video.rx_h264_reject, 0);
        video.stop();
    }
}
