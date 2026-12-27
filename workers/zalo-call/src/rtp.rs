//! RFC 3550 RTP / RTCP framing and adaptive audio jitter buffer.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub const RTP_VERSION: u8 = 2;
pub const RTCP_PT_SR: u8 = 200;
pub const RTCP_PT_SDES: u8 = 202;
pub const RTCP_PT_PSFB: u8 = 206;

/// Decoded RTP packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpPacket {
    pub marker: bool,
    pub payload_type: u8,
    pub sequence_number: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload: Vec<u8>,
}

impl RtpPacket {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + self.payload.len());
        out.push(RTP_VERSION << 6); // V=2, P=0, X=0, CC=0
        let pt_byte = (if self.marker { 0x80 } else { 0 }) | (self.payload_type & 0x7F);
        out.push(pt_byte);
        out.extend_from_slice(&self.sequence_number.to_be_bytes());
        out.extend_from_slice(&self.timestamp.to_be_bytes());
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < 12 {
            return None;
        }
        let version = buf[0] >> 6;
        if version != RTP_VERSION {
            return None;
        }
        let has_padding = (buf[0] & 0x20) != 0;
        let has_ext = (buf[0] & 0x10) != 0;
        let cc = (buf[0] & 0x0F) as usize;

        let mut offset = 12 + cc * 4;
        if buf.len() < offset {
            return None;
        }
        if has_ext {
            if buf.len() < offset + 4 {
                return None;
            }
            let ext_words = u16::from_be_bytes([buf[offset + 2], buf[offset + 3]]) as usize;
            offset += 4 + ext_words * 4;
            if buf.len() < offset {
                return None;
            }
        }

        let end = if has_padding {
            let pad = *buf.last()? as usize;
            if pad == 0 || buf.len() < offset + pad {
                return None;
            }
            buf.len() - pad
        } else {
            buf.len()
        };

        let marker = (buf[1] & 0x80) != 0;
        let payload_type = buf[1] & 0x7F;
        let sequence_number = u16::from_be_bytes([buf[2], buf[3]]);
        let timestamp = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let ssrc = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);

        Some(Self {
            marker,
            payload_type,
            sequence_number,
            timestamp,
            ssrc,
            payload: buf[offset..end].to_vec(),
        })
    }
}

/// RFC 3550 RTCP Sender Report (`PT = 200`, 28 bytes without report blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtcpSenderReport {
    pub ssrc: u32,
    pub ntp_sec: u32,
    pub ntp_frac: u32,
    pub rtp_timestamp: u32,
    pub sender_packet_count: u32,
    pub sender_octet_count: u32,
}

impl RtcpSenderReport {
    pub fn now_ntp() -> (u32, u32) {
        // NTP epoch starts 1900-01-01; Unix epoch starts 1970-01-01 (+2208988800s).
        const NTP_UNIX_DELTA: u64 = 2_208_988_800;
        let dur = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let ntp_sec = dur.as_secs().wrapping_add(NTP_UNIX_DELTA) as u32;
        let ntp_frac = (((dur.subsec_nanos() as u64) << 32) / 1_000_000_000) as u32;
        (ntp_sec, ntp_frac)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(28);
        out.push(RTP_VERSION << 6); // V=2, P=0, RC=0
        out.push(RTCP_PT_SR);
        out.extend_from_slice(&6u16.to_be_bytes()); // length = 6 words (28 bytes - 4) / 4
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        out.extend_from_slice(&self.ntp_sec.to_be_bytes());
        out.extend_from_slice(&self.ntp_frac.to_be_bytes());
        out.extend_from_slice(&self.rtp_timestamp.to_be_bytes());
        out.extend_from_slice(&self.sender_packet_count.to_be_bytes());
        out.extend_from_slice(&self.sender_octet_count.to_be_bytes());
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < 28 {
            return None;
        }
        if (buf[0] >> 6) != RTP_VERSION || buf[1] != RTCP_PT_SR {
            return None;
        }
        Some(Self {
            ssrc: u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]),
            ntp_sec: u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]),
            ntp_frac: u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]),
            rtp_timestamp: u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]),
            sender_packet_count: u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]),
            sender_octet_count: u32::from_be_bytes([buf[24], buf[25], buf[26], buf[27]]),
        })
    }
}

/// RFC 3550 24-byte RTCP Receiver Report block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RtcpReportBlock {
    pub source_ssrc: u32,
    pub fraction_lost: u8,
    pub cumulative_lost: i32,
    pub extended_highest_seq: u32,
    pub interarrival_jitter: u32,
    pub last_sr_ntp_mid: u32,
    pub delay_since_last_sr: u32,
}

impl RtcpReportBlock {
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.source_ssrc.to_be_bytes());
        let cum = self.cumulative_lost.clamp(-(1 << 23), (1 << 23) - 1) as u32 & 0x00FF_FFFF;
        let loss_word = ((self.fraction_lost as u32) << 24) | cum;
        out.extend_from_slice(&loss_word.to_be_bytes());
        out.extend_from_slice(&self.extended_highest_seq.to_be_bytes());
        out.extend_from_slice(&self.interarrival_jitter.to_be_bytes());
        out.extend_from_slice(&self.last_sr_ntp_mid.to_be_bytes());
        out.extend_from_slice(&self.delay_since_last_sr.to_be_bytes());
    }
}

/// Encodes a compound RTCP packet containing:
/// 1. SR (`PT=200`, `rc=0` or `rc=1` with optional Receiver Report block),
/// 2. SDES (`PT=202`, `sc=1`, CNAME),
/// 3. Optional REMB (`PT=206`, `FMT=15`, `"REMB"`, estimated receive bitrate in bps).
pub fn encode_compound_video_rtcp(
    sr: &RtcpSenderReport,
    report: Option<&RtcpReportBlock>,
    cname: &str,
    remb_bps: Option<(u64, u32)>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    // 1. SR (28 bytes + optional 24-byte RR block)
    let rc: u8 = if report.is_some() { 1 } else { 0 };
    let sr_words: u16 = if report.is_some() { 12 } else { 6 };
    out.push((RTP_VERSION << 6) | rc);
    out.push(RTCP_PT_SR);
    out.extend_from_slice(&sr_words.to_be_bytes());
    out.extend_from_slice(&sr.ssrc.to_be_bytes());
    out.extend_from_slice(&sr.ntp_sec.to_be_bytes());
    out.extend_from_slice(&sr.ntp_frac.to_be_bytes());
    out.extend_from_slice(&sr.rtp_timestamp.to_be_bytes());
    out.extend_from_slice(&sr.sender_packet_count.to_be_bytes());
    out.extend_from_slice(&sr.sender_octet_count.to_be_bytes());
    if let Some(rb) = report {
        rb.encode_into(&mut out);
    }

    // 2. SDES CNAME (item type=1, len, bytes, end=0, padded to 32-bit boundary)
    let cname_bytes = &cname.as_bytes()[..cname.len().min(255)];
    let chunk_raw_len = 4 + 2 + cname_bytes.len() + 1;
    let chunk_padded_len = (chunk_raw_len + 3) & !3;
    let sdes_words = (chunk_padded_len / 4) as u16;
    out.push((RTP_VERSION << 6) | 1); // V=2, SC=1
    out.push(RTCP_PT_SDES);
    out.extend_from_slice(&sdes_words.to_be_bytes());
    out.extend_from_slice(&sr.ssrc.to_be_bytes());
    out.push(1); // CNAME
    out.push(cname_bytes.len() as u8);
    out.extend_from_slice(cname_bytes);
    out.push(0); // END
    while (out.len() % 4) != 0 {
        out.push(0);
    }

    // 3. Optional REMB (draft-alvestrand-rmcat-remb: PT=206, FMT=15, 24 bytes for 1 SSRC)
    if let Some((bitrate_bps, media_ssrc)) = remb_bps {
        let mut mantissa = bitrate_bps;
        let mut exp: u8 = 0;
        while mantissa > 0x3FFFF && exp < 63 {
            mantissa >>= 1;
            exp += 1;
        }
        let m = (mantissa as u32) & 0x3FFFF;
        out.push((RTP_VERSION << 6) | 15); // V=2, FMT=15 (AFB)
        out.push(RTCP_PT_PSFB);
        out.extend_from_slice(&5u16.to_be_bytes()); // 6 * 4 = 24 bytes total -> length = 5 words
        out.extend_from_slice(&sr.ssrc.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes()); // media source SSRC = 0 per REMB spec
        out.extend_from_slice(b"REMB");
        out.push(1); // Num SSRCs = 1
        out.push((exp << 2) | ((m >> 16) as u8 & 0x03));
        out.push(((m >> 8) & 0xFF) as u8);
        out.push((m & 0xFF) as u8);
        out.extend_from_slice(&media_ssrc.to_be_bytes());
    }

    out
}

/// Outcome of popping one 20 ms playout slot from [`JitterBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitterPop {
    /// Buffer is not yet primed (waiting for initial `target_depth` packets).
    NotPrimed,
    /// Normal in-order RTP packet ready for decode.
    Packet(RtpPacket),
    /// Expected sequence was missing, but `seq + 1` is already buffered for Opus in-band FEC.
    MissingWithNext { next_pt: u8, next_payload: Vec<u8> },
    /// Expected sequence was missing and no next packet is available yet (caller should run bounded PLC).
    Missing,
}

/// Simple bounded reordering jitter buffer with 16-bit RTP sequence wrap-around support.
pub struct JitterBuffer {
    target_depth: usize,
    max_depth: usize,
    initialized: bool,
    primed: bool,
    next_ext_seq: u64,
    highest_ext_seq: u64,
    cycles: u64,
    last_seq: u16,
    frames: BTreeMap<u64, RtpPacket>,
}

impl JitterBuffer {
    pub fn new(target_depth: usize, max_depth: usize) -> Self {
        Self {
            target_depth: target_depth.max(1),
            max_depth: max_depth.max(target_depth.max(2)),
            initialized: false,
            primed: false,
            next_ext_seq: 0,
            highest_ext_seq: 0,
            cycles: 0,
            last_seq: 0,
            frames: BTreeMap::new(),
        }
    }

    pub fn reset(&mut self) {
        self.initialized = false;
        self.primed = false;
        self.next_ext_seq = 0;
        self.highest_ext_seq = 0;
        self.cycles = 0;
        self.last_seq = 0;
        self.frames.clear();
    }

    pub fn push(&mut self, pkt: RtpPacket) {
        let seq = pkt.sequence_number;
        let ext_seq = if !self.initialized {
            self.initialized = true;
            self.last_seq = seq;
            self.cycles = 0;
            let ext = seq as u64;
            self.next_ext_seq = ext;
            self.highest_ext_seq = ext;
            ext
        } else {
            let delta = seq.wrapping_sub(self.last_seq) as i16;
            let ext = if delta >= 0 {
                if seq < self.last_seq {
                    self.cycles += 1;
                }
                self.last_seq = seq;
                (self.cycles << 16) | (seq as u64)
            } else {
                // Out-of-order older packet
                let cycle = if seq > self.last_seq && self.cycles > 0 {
                    self.cycles - 1
                } else {
                    self.cycles
                };
                (cycle << 16) | (seq as u64)
            };
            if ext > self.highest_ext_seq {
                self.highest_ext_seq = ext;
            }
            ext
        };

        // Drop packets older than current playout pointer once primed.
        if self.primed && ext_seq < self.next_ext_seq {
            return;
        }
        // Reset on massive sequence jump (e.g. remote restarted stream).
        if self.primed && ext_seq > self.next_ext_seq + (self.max_depth as u64 * 4) {
            self.frames.clear();
            self.next_ext_seq = ext_seq;
        }

        self.frames.insert(ext_seq, pkt);
        while self.frames.len() > self.max_depth {
            if let Some((&oldest_seq, _)) = self.frames.iter().next() {
                self.frames.remove(&oldest_seq);
                if self.next_ext_seq <= oldest_seq {
                    self.next_ext_seq = oldest_seq + 1;
                }
            } else {
                break;
            }
        }
        if !self.primed && self.frames.len() >= self.target_depth {
            if let Some(&first_seq) = self.frames.keys().next() {
                self.next_ext_seq = first_seq;
            }
            self.primed = true;
        }
    }

    /// Pops the next frame in playout order, or returns FEC / PLC hint when a packet is missing.
    pub fn pop_with_fec(&mut self) -> JitterPop {
        if !self.primed {
            return JitterPop::NotPrimed;
        }
        let target = self.next_ext_seq;
        self.next_ext_seq += 1;
        if let Some(pkt) = self.frames.remove(&target) {
            return JitterPop::Packet(pkt);
        }
        // If buffer grew too deep ahead of a permanently lost packet, fast-forward smoothly.
        if self.frames.len() > self.target_depth * 2 {
            if let Some((&first_seq, _)) = self.frames.iter().next() {
                self.next_ext_seq = first_seq + 1;
                if let Some(pkt) = self.frames.remove(&first_seq) {
                    return JitterPop::Packet(pkt);
                }
            }
        }
        // If seq + 1 is already buffered, expose its payload so Opus can recover this slot via in-band FEC!
        if let Some(next_pkt) = self.frames.get(&(target + 1)) {
            return JitterPop::MissingWithNext {
                next_pt: next_pkt.payload_type,
                next_payload: next_pkt.payload.clone(),
            };
        }
        JitterPop::Missing
    }

    /// Pops the next frame in playout order, or `None` if not primed or missing (caller should PLC).
    #[cfg(test)]
    pub fn pop(&mut self) -> Option<RtpPacket> {
        match self.pop_with_fec() {
            JitterPop::Packet(pkt) => Some(pkt),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.frames.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtp_encode_decode_roundtrip() {
        let pkt = RtpPacket {
            marker: true,
            payload_type: 113,
            sequence_number: 4321,
            timestamp: 96_000,
            ssrc: 0x0102_0304,
            payload: vec![1, 2, 3, 4, 5],
        };
        let bytes = pkt.encode();
        assert_eq!(bytes.len(), 17);
        assert_eq!(RtpPacket::decode(&bytes), Some(pkt));
    }

    #[test]
    fn rtcp_sr_encode_decode_roundtrip() {
        let sr = RtcpSenderReport {
            ssrc: 0xAABB_CCDD,
            ntp_sec: 3_900_000_000,
            ntp_frac: 0x1234_5678,
            rtp_timestamp: 48_000,
            sender_packet_count: 50,
            sender_octet_count: 4_000,
        };
        let bytes = sr.encode();
        assert_eq!(bytes.len(), 28);
        assert_eq!(RtcpSenderReport::decode(&bytes), Some(sr));
    }

    #[test]
    fn compound_video_rtcp_encodes_sr_rr_sdes_and_remb() {
        let sr = RtcpSenderReport {
            ssrc: 0x1122_3344,
            ntp_sec: 3_900_000_000,
            ntp_frac: 0x8000_0000,
            rtp_timestamp: 90_000,
            sender_packet_count: 100,
            sender_octet_count: 50_000,
        };
        let rb = RtcpReportBlock {
            source_ssrc: 0x5566_7788,
            fraction_lost: 0,
            cumulative_lost: 0,
            extended_highest_seq: 1234,
            interarrival_jitter: 12,
            last_sr_ntp_mid: 0xABCD_EF01,
            delay_since_last_sr: 6553,
        };
        let wire = encode_compound_video_rtcp(&sr, Some(&rb), "zcall", Some((2_500_000, 0x5566_7788)));
        // SR (52) + SDES (16) + REMB (24) = 92 bytes
        assert_eq!(wire.len(), 92);
        assert_eq!(wire[0], 0x81); // V=2, RC=1
        assert_eq!(wire[1], RTCP_PT_SR);
        assert_eq!(u16::from_be_bytes([wire[2], wire[3]]), 12);
        assert_eq!(u32::from_be_bytes([wire[28], wire[29], wire[30], wire[31]]), 0x5566_7788);
        assert_eq!(wire[52], 0x81); // V=2, SC=1
        assert_eq!(wire[53], RTCP_PT_SDES);
        assert_eq!(wire[68], 0x8F); // V=2, FMT=15
        assert_eq!(wire[69], RTCP_PT_PSFB);
        assert_eq!(&wire[80..84], b"REMB");
        let exp = (wire[85] >> 2) & 0x3F;
        let mant = (((wire[85] & 0x03) as u64) << 16) | ((wire[86] as u64) << 8) | (wire[87] as u64);
        let decoded_bps = mant << exp;
        assert!((2_490_000..=2_510_000).contains(&decoded_bps));
        assert_eq!(u32::from_be_bytes([wire[88], wire[89], wire[90], wire[91]]), 0x5566_7788);
    }

    #[test]
    fn jitter_buffer_reorders_and_handles_wrap() {
        let mut jb = JitterBuffer::new(2, 16);
        let mk = |seq: u16| RtpPacket {
            marker: false,
            payload_type: 113,
            sequence_number: seq,
            timestamp: seq as u32 * 960,
            ssrc: 1,
            payload: vec![seq as u8],
        };

        jb.push(mk(65535));
        assert!(jb.pop().is_none()); // not primed yet
        jb.push(mk(1));
        jb.push(mk(0));
        assert_eq!(jb.len(), 3);
        assert_eq!(jb.pop().unwrap().sequence_number, 65535);
        assert_eq!(jb.pop().unwrap().sequence_number, 0);
        assert_eq!(jb.pop().unwrap().sequence_number, 1);

        // Missing packet with seq+1 already buffered must expose MissingWithNext for Opus FEC
        jb.reset();
        jb.push(mk(10));
        jb.push(mk(12));
        assert!(matches!(jb.pop_with_fec(), JitterPop::Packet(p) if p.sequence_number == 10));
        assert!(matches!(
            jb.pop_with_fec(),
            JitterPop::MissingWithNext { next_pt: 113, .. }
        ));
        assert!(matches!(jb.pop_with_fec(), JitterPop::Packet(p) if p.sequence_number == 12));
        assert_eq!(jb.pop_with_fec(), JitterPop::Missing);
    }
}
