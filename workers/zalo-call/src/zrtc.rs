//! ZRTC UDP wire protocol codec (clean-room implementation).
//!
//! All multi-byte integers in ZRTC headers and string length prefixes are
//! little-endian. Maximum UDP datagram payload is 1400 bytes.

use std::fmt;

pub const MAX_ZRTC_PACKET_SIZE: usize = 1400;

/// ZRTC message type tags (first byte of every UDP datagram).
pub const MSG_TYPE_REQUEST: u8 = 0x01;
pub const MSG_TYPE_RESPONSE: u8 = 0x02;
pub const MSG_TYPE_AUDIO_RTP_OUT: u8 = 0x03;
pub const MSG_TYPE_AUDIO_RTP_IN: u8 = 0x04;
pub const MSG_TYPE_AUDIO_RTCP: u8 = 0x05;
pub const MSG_TYPE_VIDEO_RTP_OUT: u8 = 0x0D;
pub const MSG_TYPE_VIDEO_RTP_IN: u8 = 0x0E;
pub const MSG_TYPE_VIDEO_RTCP: u8 = 0x0F;
pub const MSG_TYPE_P2P_TUNNEL: u8 = 0x7F;

/// ZRTC signaling commands (`msgType` = 0x01 / 0x02).
pub const CMD_ZRTP_PING: u16 = 0x0002;
pub const CMD_END_CALL: u16 = 0x0003;
pub const CMD_RELAY_ECHO: u16 = 0x0005;
pub const CMD_INIT_ZRTP_CALLER: u16 = 0x000B;
pub const CMD_INIT_ZRTP_CALLEE: u16 = 0x000C;
pub const CMD_CHANGE_ADDRESS: u16 = 0x000E;
pub const CMD_CONTROL: u16 = 0x0020;

/// Fixed constants for Relay Echo probe (`cmd = 0x05`).
pub const RELAY_ECHO_VER: u8 = 0x01;
pub const RELAY_ECHO_F10: u32 = 0x003E_9765;
pub const RELAY_ECHO_TOKEN: u32 = 0x012F_833C;
/// Total wire size of a Relay Echo UDP datagram (21B header + strU16 + zero padding = 40B).
pub const RELAY_ECHO_PACKET_LEN: usize = 40;
/// Total wire size of a P2P Echo UDP datagram (9B header + sub + seq + strU32 + zero padding = 33B).
pub const P2P_ECHO_PACKET_LEN: usize = 33;

/// Fixed header version values.
pub const VER_STANDARD: u8 = 0x01;
pub const VER_INIT_END: u8 = 0x7E;

/// P2P tunnel commands (`msgType` = 0x7F).
pub const P2P_CMD_REQ_BIND: u16 = 1;
pub const P2P_CMD_RESP_BIND: u16 = 2;
pub const P2P_CMD_ACK_BIND: u16 = 3;
pub const P2P_CMD_ECHO: u16 = 4;
pub const P2P_CMD_START_STOP: u16 = 5;
pub const P2P_CMD_AUDIO_RTP: u16 = 6;
pub const P2P_CMD_AUDIO_RTCP: u16 = 7;
pub const P2P_CMD_VIDEO_RTP: u16 = 8;
pub const P2P_CMD_VIDEO_RTCP: u16 = 9;

/// Signaling header size: 1 + 1 + 4 + 4 + 4 + 4 + 2 + 1 = 21 bytes.
pub const SIGNALING_HEADER_LEN: usize = 21;
/// P2P tunnel header size: 1 + 1 + 1 + 4 + 2 = 9 bytes.
pub const P2P_HEADER_LEN: usize = 9;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    EmptyPacket,
    PacketTooLarge(usize),
    Truncated { expected: usize, actual: usize },
    UnknownMsgType(u8),
    InvalidUtf8,
    InvalidControlSubCmd(u8),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPacket => write!(f, "empty ZRTC packet"),
            Self::PacketTooLarge(n) => write!(f, "ZRTC packet too large: {n} bytes"),
            Self::Truncated { expected, actual } => {
                write!(f, "truncated ZRTC packet: need {expected}B, got {actual}B")
            }
            Self::UnknownMsgType(t) => write!(f, "unknown ZRTC msgType: 0x{t:02X}"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in ZRTC string field"),
            Self::InvalidControlSubCmd(sc) => {
                write!(f, "unsupported cmd=0x20 subCmd: 0x{sc:02X}")
            }
        }
    }
}

impl std::error::Error for WireError {}

/// 21-byte ZRTC signaling header (`msgType` 0x01 or 0x02).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalingHeader {
    pub msg_type: u8,
    pub ver: u8,
    pub f08: u32,
    pub seq: u32,
    pub ssrc_f10: u32,
    pub token: u32,
    pub cmd: u16,
    pub sub_cmd: u8,
}

impl SignalingHeader {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.msg_type);
        out.push(self.ver);
        out.extend_from_slice(&self.f08.to_le_bytes());
        out.extend_from_slice(&self.seq.to_le_bytes());
        out.extend_from_slice(&self.ssrc_f10.to_le_bytes());
        out.extend_from_slice(&self.token.to_le_bytes());
        out.extend_from_slice(&self.cmd.to_le_bytes());
        out.push(self.sub_cmd);
    }

    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() < SIGNALING_HEADER_LEN {
            return Err(WireError::Truncated {
                expected: SIGNALING_HEADER_LEN,
                actual: buf.len(),
            });
        }
        Ok(Self {
            msg_type: buf[0],
            ver: buf[1],
            f08: u32::from_le_bytes([buf[2], buf[3], buf[4], buf[5]]),
            seq: u32::from_le_bytes([buf[6], buf[7], buf[8], buf[9]]),
            ssrc_f10: u32::from_le_bytes([buf[10], buf[11], buf[12], buf[13]]),
            token: u32::from_le_bytes([buf[14], buf[15], buf[16], buf[17]]),
            cmd: u16::from_le_bytes([buf[18], buf[19]]),
            sub_cmd: buf[20],
        })
    }
}

/// 9-byte P2P tunnel header (`msgType` = 0x7F).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct P2pHeader {
    pub f05: u8,
    pub f668: u8,
    pub f34: u32,
    pub cmd: u16,
}

impl P2pHeader {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(MSG_TYPE_P2P_TUNNEL);
        out.push(self.f05);
        out.push(self.f668);
        out.extend_from_slice(&self.f34.to_le_bytes());
        out.extend_from_slice(&self.cmd.to_le_bytes());
    }

    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        if buf.len() < P2P_HEADER_LEN {
            return Err(WireError::Truncated {
                expected: P2P_HEADER_LEN,
                actual: buf.len(),
            });
        }
        Ok(Self {
            f05: buf[1],
            f668: buf[2],
            f34: u32::from_le_bytes([buf[3], buf[4], buf[5], buf[6]]),
            cmd: u16::from_le_bytes([buf[7], buf[8]]),
        })
    }
}

/// Decoded Init ZRTP response (`msgType = 0x02`, `cmd = 0x0B | 0x0C`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitZrtpResponse {
    pub res_code: u32,
    pub f34: u32,
    pub assigned_token: u32,
    pub param: String,
}

/// Decoded P2P tunnel payload (`msgType = 0x7F`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum P2pPayload {
    ReqBind {
        sub: u8,
        seq: u32,
        cand_id: u8,
    },
    RespBind {
        sub: u8,
        seq: u32,
        cand_id: u8,
        addr: String,
    },
    AckBind {
        sub: u8,
        seq: u32,
        cand_id: u8,
        addr: String,
    },
    Echo {
        sub: u8,
        seq: u32,
        data: Vec<u8>,
    },
    StartStop {
        sub: u8,
        seq: u32,
    },
    AudioRtp(Vec<u8>),
    AudioRtcp(Vec<u8>),
    VideoRtp(Vec<u8>),
    VideoRtcp(Vec<u8>),
    Raw {
        cmd: u16,
        body: Vec<u8>,
    },
}

/// Top-level decoded ZRTC UDP datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZrtcPacket {
    Signaling {
        header: SignalingHeader,
        body: Vec<u8>,
    },
    AudioRtpOut {
        token: u32,
        payload: Vec<u8>,
    },
    AudioRtpIn {
        payload: Vec<u8>,
    },
    AudioRtcp {
        token: u32,
        payload: Vec<u8>,
    },
    VideoRtpOut {
        token: u32,
        payload: Vec<u8>,
    },
    VideoRtpIn {
        payload: Vec<u8>,
    },
    VideoRtcp {
        token: u32,
        payload: Vec<u8>,
    },
    P2p {
        header: P2pHeader,
        payload: P2pPayload,
    },
}

// --- Length-prefixed byte/string helpers ---

pub fn write_bytes_u16(out: &mut Vec<u8>, data: &[u8]) {
    let len = u16::try_from(data.len()).unwrap_or(u16::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&data[..len as usize]);
}

pub fn write_str_u16(out: &mut Vec<u8>, s: &str) {
    write_bytes_u16(out, s.as_bytes());
}

pub fn write_bytes_u32(out: &mut Vec<u8>, data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&data[..len as usize]);
}

pub fn write_str_u32(out: &mut Vec<u8>, s: &str) {
    write_bytes_u32(out, s.as_bytes());
}

pub fn read_bytes_u16<'a>(buf: &'a [u8], offset: &mut usize) -> Result<&'a [u8], WireError> {
    if buf.len() < *offset + 2 {
        return Err(WireError::Truncated {
            expected: *offset + 2,
            actual: buf.len(),
        });
    }
    let len = u16::from_le_bytes([buf[*offset], buf[*offset + 1]]) as usize;
    *offset += 2;
    if buf.len() < *offset + len {
        return Err(WireError::Truncated {
            expected: *offset + len,
            actual: buf.len(),
        });
    }
    let slice = &buf[*offset..*offset + len];
    *offset += len;
    Ok(slice)
}

pub fn read_str_u16(buf: &[u8], offset: &mut usize) -> Result<String, WireError> {
    let bytes = read_bytes_u16(buf, offset)?;
    std::str::from_utf8(bytes)
        .map(|s| s.to_owned())
        .map_err(|_| WireError::InvalidUtf8)
}

pub fn read_bytes_u32<'a>(buf: &'a [u8], offset: &mut usize) -> Result<&'a [u8], WireError> {
    if buf.len() < *offset + 4 {
        return Err(WireError::Truncated {
            expected: *offset + 4,
            actual: buf.len(),
        });
    }
    let len = u32::from_le_bytes([
        buf[*offset],
        buf[*offset + 1],
        buf[*offset + 2],
        buf[*offset + 3],
    ]) as usize;
    *offset += 4;
    if buf.len() < *offset + len {
        return Err(WireError::Truncated {
            expected: *offset + len,
            actual: buf.len(),
        });
    }
    let slice = &buf[*offset..*offset + len];
    *offset += len;
    Ok(slice)
}

pub fn read_str_u32(buf: &[u8], offset: &mut usize) -> Result<String, WireError> {
    let bytes = read_bytes_u32(buf, offset)?;
    std::str::from_utf8(bytes)
        .map(|s| s.to_owned())
        .map_err(|_| WireError::InvalidUtf8)
}

fn read_u32(buf: &[u8], offset: &mut usize) -> Result<u32, WireError> {
    if buf.len() < *offset + 4 {
        return Err(WireError::Truncated {
            expected: *offset + 4,
            actual: buf.len(),
        });
    }
    let val = u32::from_le_bytes([
        buf[*offset],
        buf[*offset + 1],
        buf[*offset + 2],
        buf[*offset + 3],
    ]);
    *offset += 4;
    Ok(val)
}

// --- Signaling builders ---

/// Builds a Relay Echo probe packet (`cmd = 0x05`, 40-byte zero-padded datagram:
/// 21B header + `strU16(tag)` + trailing zeros to 40 bytes total).
pub fn encode_relay_echo(seq: u32, tag: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(RELAY_ECHO_PACKET_LEN);
    let hdr = SignalingHeader {
        msg_type: MSG_TYPE_REQUEST,
        ver: RELAY_ECHO_VER,
        f08: 0,
        seq,
        ssrc_f10: RELAY_ECHO_F10,
        token: RELAY_ECHO_TOKEN,
        cmd: CMD_RELAY_ECHO,
        sub_cmd: 0,
    };
    hdr.encode(&mut out);

    let max_tag = RELAY_ECHO_PACKET_LEN - SIGNALING_HEADER_LEN - 2; // 17 bytes
    let take = tag.len().min(max_tag);
    write_bytes_u16(&mut out, &tag[..take]);
    if out.len() < RELAY_ECHO_PACKET_LEN {
        out.resize(RELAY_ECHO_PACKET_LEN, 0);
    }
    out
}

/// Parameters for building a 1:1 `Init ZRTP` (`cmd = 0x0B` caller / `0x0C` callee) datagram.
#[derive(Debug, Clone)]
pub struct InitZrtpParams<'a> {
    pub is_caller: bool,
    pub f08: u32,
    pub seq: u32,
    pub user_id: u32,
    pub token: u32,
    pub sub_cmd: u8,
    pub call_id: u32,
    pub partner_id: u32,
    pub session: &'a str,
    pub extra: Option<&'a str>,
}

/// Builds a 1:1 `Init ZRTP` packet (`cmd = 0x0B` for caller, `0x0C` for callee).
///
/// Exact layout verified against ZaloCall.exe (`0x00C9F596` / `0x00C9E4E6` / `0x00CE6F52`):
/// 21B header (`msgType=0x01, ver=0x7E, f10=user_id, cmd=0x0B|0x0C, subCmd`),
/// followed by `callId:u32, partnerId:u32, strU16(session)`, and optional
/// `strU16(extra)` written whenever `extra` is `Some` and non-empty.
pub fn encode_init_zrtp(params: &InitZrtpParams<'_>) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::with_capacity(128);
    let hdr = SignalingHeader {
        msg_type: MSG_TYPE_REQUEST,
        ver: VER_INIT_END,
        f08: params.f08,
        seq: params.seq,
        ssrc_f10: params.user_id,
        token: params.token,
        cmd: if params.is_caller {
            CMD_INIT_ZRTP_CALLER
        } else {
            CMD_INIT_ZRTP_CALLEE
        },
        sub_cmd: params.sub_cmd,
    };
    hdr.encode(&mut out);
    out.extend_from_slice(&params.call_id.to_le_bytes());
    out.extend_from_slice(&params.partner_id.to_le_bytes());
    write_str_u16(&mut out, params.session);
    if let Some(extra) = params.extra.filter(|s| !s.is_empty()) {
        write_str_u16(&mut out, extra);
    }

    if out.len() > MAX_ZRTC_PACKET_SIZE {
        return Err(WireError::PacketTooLarge(out.len()));
    }
    Ok(out)
}

/// Parses the body of an `Init ZRTP` response (`msgType = 0x02`, `cmd = 0x0B | 0x0C`).
pub fn decode_init_zrtp_response(body: &[u8]) -> Result<InitZrtpResponse, WireError> {
    let mut off = 0;
    let res_code = read_u32(body, &mut off)?;
    if res_code != 0 && body.len() == 4 {
        return Ok(InitZrtpResponse {
            res_code,
            f34: 0,
            assigned_token: 0,
            param: String::new(),
        });
    }
    let f34 = read_u32(body, &mut off)?;
    let assigned_token = read_u32(body, &mut off)?;
    let param = if off < body.len() {
        read_str_u16(body, &mut off)?
    } else {
        String::new()
    };
    Ok(InitZrtpResponse {
        res_code,
        f34,
        assigned_token,
        param,
    })
}

/// Builds a `ZRTP Ping` (`cmd = 0x02`, `ver = 1`, `subCmd = 1`) packet.
pub fn encode_zrtp_ping(seq: u32, local_ssrc: u32, token: u32, session: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(SIGNALING_HEADER_LEN + 2 + session.len());
    SignalingHeader {
        msg_type: MSG_TYPE_REQUEST,
        ver: VER_STANDARD,
        f08: 0,
        seq,
        ssrc_f10: local_ssrc,
        token,
        cmd: CMD_ZRTP_PING,
        sub_cmd: 1,
    }
    .encode(&mut out);
    write_str_u16(&mut out, session);
    out
}

/// Builds a `ChangeAddress` (`cmd = 0x0E`, `ver = 1`, `subCmd = 1`) packet.
pub fn encode_change_address(seq: u32, local_ssrc: u32, token: u32, session: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(SIGNALING_HEADER_LEN + 2 + session.len());
    SignalingHeader {
        msg_type: MSG_TYPE_REQUEST,
        ver: VER_STANDARD,
        f08: 0,
        seq,
        ssrc_f10: local_ssrc,
        token,
        cmd: CMD_CHANGE_ADDRESS,
        sub_cmd: 1,
    }
    .encode(&mut out);
    write_str_u16(&mut out, session);
    out
}

/// Builds an `EndCall` (`cmd = 0x03`, `ver = 0x7E`, `subCmd = 0`) packet.
pub fn encode_end_call(seq: u32, user_id: u32, token: u32, call_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(SIGNALING_HEADER_LEN + 4);
    SignalingHeader {
        msg_type: MSG_TYPE_REQUEST,
        ver: VER_INIT_END,
        f08: 0,
        seq,
        ssrc_f10: user_id,
        token,
        cmd: CMD_END_CALL,
        sub_cmd: 0,
    }
    .encode(&mut out);
    out.extend_from_slice(&call_id.to_le_bytes());
    out
}

/// Builds a `cmd = 0x20` Control packet.
/// `subCmd` in `{0x0C, 0x0D}` uses `strU16`; `{0x07..=0x0B, 0x10, 0x11}` uses `strU32`.
pub fn encode_control(
    seq: u32,
    local_ssrc: u32,
    token: u32,
    sub_cmd: u8,
    payload: &str,
) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::with_capacity(SIGNALING_HEADER_LEN + 4 + payload.len());
    SignalingHeader {
        msg_type: MSG_TYPE_REQUEST,
        ver: VER_STANDARD,
        f08: 0,
        seq,
        ssrc_f10: local_ssrc,
        token,
        cmd: CMD_CONTROL,
        sub_cmd,
    }
    .encode(&mut out);

    match sub_cmd {
        0x02 => {}
        0x0C | 0x0D => {
            if !payload.is_empty() {
                write_str_u16(&mut out, payload);
            }
        }
        0x03 | 0x07..=0x0B | 0x10 | 0x11 => {
            if !payload.is_empty() {
                write_str_u32(&mut out, payload);
            }
        }
        _ => return Err(WireError::InvalidControlSubCmd(sub_cmd)),
    }

    if out.len() > MAX_ZRTC_PACKET_SIZE {
        return Err(WireError::PacketTooLarge(out.len()));
    }
    Ok(out)
}

// --- Relay media builders ---

pub fn encode_audio_rtp_out(token: u32, rtp_bytes: &[u8]) -> Result<Vec<u8>, WireError> {
    encode_token_media(MSG_TYPE_AUDIO_RTP_OUT, token, rtp_bytes)
}

pub fn encode_audio_rtcp_out(token: u32, rtcp_bytes: &[u8]) -> Result<Vec<u8>, WireError> {
    encode_token_media(MSG_TYPE_AUDIO_RTCP, token, rtcp_bytes)
}

#[allow(dead_code)]
pub fn encode_video_rtp_out(token: u32, rtp_bytes: &[u8]) -> Result<Vec<u8>, WireError> {
    encode_token_media(MSG_TYPE_VIDEO_RTP_OUT, token, rtp_bytes)
}

#[allow(dead_code)]
pub fn encode_video_rtcp_out(token: u32, rtcp_bytes: &[u8]) -> Result<Vec<u8>, WireError> {
    encode_token_media(MSG_TYPE_VIDEO_RTCP, token, rtcp_bytes)
}

fn encode_token_media(msg_type: u8, token: u32, payload: &[u8]) -> Result<Vec<u8>, WireError> {
    let total = 5 + payload.len();
    if total > MAX_ZRTC_PACKET_SIZE {
        return Err(WireError::PacketTooLarge(total));
    }
    let mut out = Vec::with_capacity(total);
    out.push(msg_type);
    out.extend_from_slice(&token.to_le_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

// --- P2P tunnel builders ---

pub fn encode_p2p(header: P2pHeader, payload: &P2pPayload) -> Result<Vec<u8>, WireError> {
    let mut out = Vec::with_capacity(64);
    header.encode(&mut out);
    match payload {
        P2pPayload::ReqBind { sub, seq, cand_id } => {
            out.push(*sub);
            out.extend_from_slice(&seq.to_le_bytes());
            out.push(*cand_id);
        }
        P2pPayload::RespBind {
            sub,
            seq,
            cand_id,
            addr,
        }
        | P2pPayload::AckBind {
            sub,
            seq,
            cand_id,
            addr,
        } => {
            out.push(*sub);
            out.extend_from_slice(&seq.to_le_bytes());
            out.push(*cand_id);
            write_str_u32(&mut out, addr);
        }
        P2pPayload::Echo { sub, seq, data } => {
            out.push(*sub);
            out.extend_from_slice(&seq.to_le_bytes());
            write_bytes_u32(&mut out, data);
            if out.len() < P2P_ECHO_PACKET_LEN {
                out.resize(P2P_ECHO_PACKET_LEN, 0);
            }
        }
        P2pPayload::StartStop { sub, seq } => {
            out.push(*sub);
            out.extend_from_slice(&seq.to_le_bytes());
        }
        P2pPayload::AudioRtp(b)
        | P2pPayload::AudioRtcp(b)
        | P2pPayload::VideoRtp(b)
        | P2pPayload::VideoRtcp(b)
        | P2pPayload::Raw { body: b, .. } => {
            out.extend_from_slice(b);
        }
    }
    if out.len() > MAX_ZRTC_PACKET_SIZE {
        return Err(WireError::PacketTooLarge(out.len()));
    }
    Ok(out)
}

// --- Top-level decoder ---

pub fn decode_packet(buf: &[u8]) -> Result<ZrtcPacket, WireError> {
    if buf.is_empty() {
        return Err(WireError::EmptyPacket);
    }
    if buf.len() > MAX_ZRTC_PACKET_SIZE {
        return Err(WireError::PacketTooLarge(buf.len()));
    }

    match buf[0] {
        MSG_TYPE_REQUEST | MSG_TYPE_RESPONSE => {
            let header = SignalingHeader::decode(buf)?;
            Ok(ZrtcPacket::Signaling {
                header,
                body: buf[SIGNALING_HEADER_LEN..].to_vec(),
            })
        }
        MSG_TYPE_AUDIO_RTP_OUT => {
            let (token, payload) = decode_token_media(buf)?;
            Ok(ZrtcPacket::AudioRtpOut { token, payload })
        }
        MSG_TYPE_AUDIO_RTP_IN => Ok(ZrtcPacket::AudioRtpIn {
            payload: buf[1..].to_vec(),
        }),
        MSG_TYPE_AUDIO_RTCP => {
            let (token, payload) = decode_token_media(buf)?;
            Ok(ZrtcPacket::AudioRtcp { token, payload })
        }
        MSG_TYPE_VIDEO_RTP_OUT => {
            let (token, payload) = decode_token_media(buf)?;
            Ok(ZrtcPacket::VideoRtpOut { token, payload })
        }
        MSG_TYPE_VIDEO_RTP_IN => Ok(ZrtcPacket::VideoRtpIn {
            payload: buf[1..].to_vec(),
        }),
        MSG_TYPE_VIDEO_RTCP => {
            let (token, payload) = decode_token_media(buf)?;
            Ok(ZrtcPacket::VideoRtcp { token, payload })
        }
        MSG_TYPE_P2P_TUNNEL => {
            let header = P2pHeader::decode(buf)?;
            let body = &buf[P2P_HEADER_LEN..];
            let payload = decode_p2p_payload(header.cmd, body)?;
            Ok(ZrtcPacket::P2p { header, payload })
        }
        other => Err(WireError::UnknownMsgType(other)),
    }
}

fn decode_token_media(buf: &[u8]) -> Result<(u32, Vec<u8>), WireError> {
    if buf.len() < 5 {
        return Err(WireError::Truncated {
            expected: 5,
            actual: buf.len(),
        });
    }
    let token = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]);
    Ok((token, buf[5..].to_vec()))
}

fn decode_p2p_payload(cmd: u16, body: &[u8]) -> Result<P2pPayload, WireError> {
    match cmd {
        P2P_CMD_REQ_BIND => {
            if body.len() < 6 {
                return Err(WireError::Truncated {
                    expected: P2P_HEADER_LEN + 6,
                    actual: P2P_HEADER_LEN + body.len(),
                });
            }
            let sub = body[0];
            let seq = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
            let cand_id = body[5];
            Ok(P2pPayload::ReqBind { sub, seq, cand_id })
        }
        P2P_CMD_RESP_BIND | P2P_CMD_ACK_BIND => {
            if body.len() < 6 {
                return Err(WireError::Truncated {
                    expected: P2P_HEADER_LEN + 6,
                    actual: P2P_HEADER_LEN + body.len(),
                });
            }
            let sub = body[0];
            let seq = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
            let cand_id = body[5];
            let mut off = 6;
            let addr = read_str_u32(body, &mut off)?;
            if cmd == P2P_CMD_RESP_BIND {
                Ok(P2pPayload::RespBind {
                    sub,
                    seq,
                    cand_id,
                    addr,
                })
            } else {
                Ok(P2pPayload::AckBind {
                    sub,
                    seq,
                    cand_id,
                    addr,
                })
            }
        }
        P2P_CMD_ECHO => {
            if body.len() < 5 {
                return Err(WireError::Truncated {
                    expected: P2P_HEADER_LEN + 5,
                    actual: P2P_HEADER_LEN + body.len(),
                });
            }
            let sub = body[0];
            let seq = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
            let data = if body.len() >= 9 {
                let mut off = 5;
                read_bytes_u32(body, &mut off)
                    .map(|s| s.to_vec())
                    .unwrap_or_else(|_| body[5..].to_vec())
            } else {
                body[5..].to_vec()
            };
            Ok(P2pPayload::Echo { sub, seq, data })
        }
        P2P_CMD_START_STOP => {
            if body.len() < 5 {
                return Err(WireError::Truncated {
                    expected: P2P_HEADER_LEN + 5,
                    actual: P2P_HEADER_LEN + body.len(),
                });
            }
            let sub = body[0];
            let seq = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
            Ok(P2pPayload::StartStop { sub, seq })
        }
        P2P_CMD_AUDIO_RTP => Ok(P2pPayload::AudioRtp(body.to_vec())),
        P2P_CMD_AUDIO_RTCP => Ok(P2pPayload::AudioRtcp(body.to_vec())),
        P2P_CMD_VIDEO_RTP => Ok(P2pPayload::VideoRtp(body.to_vec())),
        P2P_CMD_VIDEO_RTCP => Ok(P2pPayload::VideoRtcp(body.to_vec())),
        other => Ok(P2pPayload::Raw {
            cmd: other,
            body: body.to_vec(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_echo_exact_wire_format() {
        let pkt = encode_relay_echo(7, b"7676");
        assert_eq!(pkt.len(), RELAY_ECHO_PACKET_LEN);
        assert_eq!(pkt[0], MSG_TYPE_REQUEST);
        assert_eq!(pkt[1], RELAY_ECHO_VER);
        let decoded = decode_packet(&pkt).unwrap();
        match decoded {
            ZrtcPacket::Signaling { header, body } => {
                assert_eq!(header.seq, 7);
                assert_eq!(header.ssrc_f10, RELAY_ECHO_F10);
                assert_eq!(header.token, RELAY_ECHO_TOKEN);
                assert_eq!(header.cmd, CMD_RELAY_ECHO);
                assert_eq!(header.sub_cmd, 0);
                assert_eq!(body.len(), RELAY_ECHO_PACKET_LEN - SIGNALING_HEADER_LEN);
                let mut off = 0;
                let inner = read_bytes_u16(&body, &mut off).unwrap();
                assert_eq!(inner, b"7676");
                assert!(body[off..].iter().all(|&b| b == 0));
            }
            _ => panic!("expected signaling packet"),
        }
    }

    #[test]
    fn init_zrtp_caller_and_callee_roundtrip() {
        let pkt = encode_init_zrtp(&InitZrtpParams {
            is_caller: true,
            f08: 0,
            seq: 0,
            user_id: 10001,
            token: 0,
            sub_cmd: 2,
            call_id: 0x1122_3344,
            partner_id: 20002,
            session: "sess-abc",
            extra: Some("ext-1"),
        })
        .unwrap();

        match decode_packet(&pkt).unwrap() {
            ZrtcPacket::Signaling { header, body } => {
                assert_eq!(header.msg_type, MSG_TYPE_REQUEST);
                assert_eq!(header.ver, VER_INIT_END);
                assert_eq!(header.cmd, CMD_INIT_ZRTP_CALLER);
                assert_eq!(header.sub_cmd, 2);
                assert_eq!(header.ssrc_f10, 10001);
                let mut off = 0;
                assert_eq!(read_u32(&body, &mut off).unwrap(), 0x1122_3344);
                assert_eq!(read_u32(&body, &mut off).unwrap(), 20002);
                assert_eq!(read_str_u16(&body, &mut off).unwrap(), "sess-abc");
                assert_eq!(read_str_u16(&body, &mut off).unwrap(), "ext-1");
                assert_eq!(off, body.len());
            }
            _ => panic!("expected signaling"),
        }

        // Response decode
        let mut resp_body = Vec::new();
        resp_body.extend_from_slice(&0u32.to_le_bytes());
        resp_body.extend_from_slice(&0x5566_7788u32.to_le_bytes());
        resp_body.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        write_str_u16(&mut resp_body, "ok-param");
        let resp = decode_init_zrtp_response(&resp_body).unwrap();
        assert_eq!(resp.res_code, 0);
        assert_eq!(resp.f34, 0x5566_7788);
        assert_eq!(resp.assigned_token, 0xDEAD_BEEF);
        assert_eq!(resp.param, "ok-param");
    }

    #[test]
    fn relay_media_audio_and_video_framing() {
        let out_audio = encode_audio_rtp_out(0xAABB_CCDD, &[0x80, 0x71, 1, 2]).unwrap();
        assert_eq!(out_audio.len(), 9);
        assert_eq!(
            decode_packet(&out_audio).unwrap(),
            ZrtcPacket::AudioRtpOut {
                token: 0xAABB_CCDD,
                payload: vec![0x80, 0x71, 1, 2],
            }
        );

        let in_audio = [MSG_TYPE_AUDIO_RTP_IN, 0x80, 0x71, 9, 8];
        assert_eq!(
            decode_packet(&in_audio).unwrap(),
            ZrtcPacket::AudioRtpIn {
                payload: vec![0x80, 0x71, 9, 8],
            }
        );

        let out_video = encode_video_rtp_out(0x1234, &[0x80, 0x60]).unwrap();
        assert_eq!(
            decode_packet(&out_video).unwrap(),
            ZrtcPacket::VideoRtpOut {
                token: 0x1234,
                payload: vec![0x80, 0x60],
            }
        );

        let in_video = [MSG_TYPE_VIDEO_RTP_IN, 0x80, 0x60, 0x01];
        assert_eq!(
            decode_packet(&in_video).unwrap(),
            ZrtcPacket::VideoRtpIn {
                payload: vec![0x80, 0x60, 0x01],
            }
        );

        let out_vrtcp = encode_video_rtcp_out(0x5678, &[0x80, 200, 0, 1]).unwrap();
        assert_eq!(
            decode_packet(&out_vrtcp).unwrap(),
            ZrtcPacket::VideoRtcp {
                token: 0x5678,
                payload: vec![0x80, 200, 0, 1],
            }
        );
    }

    #[test]
    fn p2p_tunnel_frames_roundtrip() {
        let hdr = P2pHeader {
            f05: 1,
            f668: 2,
            f34: 0x1020_3040,
            cmd: P2P_CMD_REQ_BIND,
        };
        let req = encode_p2p(
            hdr,
            &P2pPayload::ReqBind {
                sub: 1,
                seq: 42,
                cand_id: 3,
            },
        )
        .unwrap();
        assert_eq!(req.len(), 15);
        assert_eq!(
            decode_packet(&req).unwrap(),
            ZrtcPacket::P2p {
                header: hdr,
                payload: P2pPayload::ReqBind {
                    sub: 1,
                    seq: 42,
                    cand_id: 3,
                },
            }
        );

        let resp_hdr = P2pHeader {
            cmd: P2P_CMD_RESP_BIND,
            ..hdr
        };
        let resp = encode_p2p(
            resp_hdr,
            &P2pPayload::RespBind {
                sub: 1,
                seq: 42,
                cand_id: 3,
                addr: "192.168.1.5|51234".to_string(),
            },
        )
        .unwrap();
        assert_eq!(
            decode_packet(&resp).unwrap(),
            ZrtcPacket::P2p {
                header: resp_hdr,
                payload: P2pPayload::RespBind {
                    sub: 1,
                    seq: 42,
                    cand_id: 3,
                    addr: "192.168.1.5|51234".to_string(),
                },
            }
        );

        let start_hdr = P2pHeader {
            cmd: P2P_CMD_START_STOP,
            ..hdr
        };
        let start = encode_p2p(start_hdr, &P2pPayload::StartStop { sub: 1, seq: 9 }).unwrap();
        assert_eq!(start.len(), 14);
        assert_eq!(
            decode_packet(&start).unwrap(),
            ZrtcPacket::P2p {
                header: start_hdr,
                payload: P2pPayload::StartStop { sub: 1, seq: 9 },
            }
        );
    }

    #[test]
    fn control_cmd_encoding_lengths() {
        let p_u16 = encode_control(1, 2, 3, 0x0C, "hello").unwrap();
        assert_eq!(p_u16.len(), SIGNALING_HEADER_LEN + 2 + 5);
        let p_u32 = encode_control(1, 2, 3, 0x0A, "hello").unwrap();
        assert_eq!(p_u32.len(), SIGNALING_HEADER_LEN + 4 + 5);
    }
}
