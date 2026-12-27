//! RFC 6184 packetization, bounded reassembly, and CPU video conversion.
use std::collections::BTreeMap;
use openh264::{
    decoder::Decoder,
    encoder::{
        BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
        SpsPpsStrategy,
    },
    formats::{YUVBuffer, YUVSource},
};
const MAX_FRAME: usize = 2 * 1024 * 1024;
const MAX_FRAME_PACKETS: usize = 8192;

/// Unwraps RFC 2198 RED payload to `(primary_payload_type, primary_payload)`.
pub fn unwrap_red_payload(payload: &[u8]) -> Option<(u8, &[u8])> {
    let mut off = 0usize;
    let mut redundant_len = 0usize;
    loop {
        let b = *payload.get(off)?;
        if (b & 0x80) == 0 {
            let primary_pt = b & 0x7f;
            off += 1;
            let data_start = off.checked_add(redundant_len)?;
            if data_start >= payload.len() {
                return None;
            }
            return Some((primary_pt, &payload[data_start..]));
        }
        if off + 4 > payload.len() {
            return None;
        }
        let block_len = (((payload[off + 2] & 0x03) as usize) << 8) | (payload[off + 3] as usize);
        redundant_len = redundant_len.checked_add(block_len)?;
        off += 4;
    }
}

/// Returns `true` when `payload` starts with a structurally valid H.264 RTP payload:
/// - Standard RFC 6184: Single NAL (`1..=23`), STAP-A (`24`), or FU-A (`28`, `nal_type` `1..=23`)
/// - Zalo `packetMode=2` raw Annex-B: single raw Annex-B packet starting with `00 00 00 01` / `00 00 01`,
///   or raw Annex-B FU-A (`(b0 & 31) == 28` and `(b1 & 31) == 0`, e.g. `1c 80 00 00 ...`).
/// Rejects padding/FEC/probe packets cleanly.
pub fn is_plausible_h264_rtp_payload(payload: &[u8]) -> bool {
    let Some(&b0) = payload.first() else {
        return false;
    };
    if (b0 & 0x80) != 0 {
        return false;
    }
    match b0 & 31 {
        0 => {
            if payload.len() >= 5 && payload.starts_with(&[0, 0, 0, 1]) {
                (payload[4] & 0x80) == 0 && (1..=23).contains(&(payload[4] & 31))
            } else if payload.len() >= 4 && payload.starts_with(&[0, 0, 1]) {
                (payload[3] & 0x80) == 0 && (1..=23).contains(&(payload[3] & 31))
            } else {
                false
            }
        }
        1..=23 => true,
        24 => {
            if payload.len() < 4 {
                return false;
            }
            let len = u16::from_be_bytes([payload[1], payload[2]]) as usize;
            len > 0 && 3 + len <= payload.len() && (1..=23).contains(&(payload[3] & 31))
        }
        28 => {
            if payload.len() <= 2 {
                return false;
            }
            let h = payload[1];
            let start = (h & 0x80) != 0;
            let end = (h & 0x40) != 0;
            let nal_type = h & 31;
            (h & 0x20) == 0 && (nal_type == 0 || (1..=23).contains(&nal_type)) && !(start && end)
        }
        _ => false,
    }
}

/// Returns `true` if `data` (Annex-B bitstream) contains an IDR (type 5) or SPS (type 7) NAL unit.
pub fn is_keyframe_annex_b(data: &[u8]) -> bool {
    nals(data).iter().any(|n| matches!(n[0] & 31, 5 | 7))
}

fn nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        let len = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        starts.push((i, i + len));
        i += len;
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(i, &(_, start))| {
            let end = starts.get(i + 1).map_or(data.len(), |v| v.0);
            (end > start).then_some(&data[start..end])
        })
        .collect()
}

/// Packetizes a full Annex-B access unit in Zalo's `packetMode=2` wire format
/// (verified against ZaloCall.exe `RtpPacketizerH264` and live phone captures):
/// - If `data.len() <= max_payload_bytes`, emits a single raw Annex-B RTP packet (`M = true`).
/// - Otherwise strips the leading byte `data[0]` (`0x00`), splits `data[1..]` into balanced chunks,
///   and wraps each chunk in FU-A (`[0x1c, 0x80/0x00/0x40]`), setting `M = true` on the last packet.
pub fn packetize_zalo_annex_b(data: &[u8], max_payload_bytes: usize) -> Vec<(Vec<u8>, bool)> {
    if max_payload_bytes < 3 || nals(data).is_empty() {
        return Vec::new();
    }
    if data.len() <= max_payload_bytes {
        return vec![(data.to_vec(), true)];
    }
    let header_byte = data[0];
    let body = &data[1..];
    if body.is_empty() {
        return Vec::new();
    }
    let max_chunk = max_payload_bytes - 2;
    let packet_count = body.len().div_ceil(max_chunk);
    let per_packet = body.len().div_ceil(packet_count);
    let chunks: Vec<&[u8]> = body.chunks(per_packet).collect();
    let count = chunks.len();
    let fu_ind = (header_byte & 0xfc) | 28;
    let nal_type = header_byte & 31;
    let mut out = Vec::with_capacity(count);
    for (i, chunk) in chunks.into_iter().enumerate() {
        let is_first = i == 0;
        let is_last = i + 1 == count;
        let fu_hdr = nal_type
            | if is_first { 0x80 } else { 0 }
            | if is_last { 0x40 } else { 0 };
        let mut p = Vec::with_capacity(2 + chunk.len());
        p.push(fu_ind);
        p.push(fu_hdr);
        p.extend_from_slice(chunk);
        out.push((p, is_last));
    }
    out
}

#[cfg(test)]
pub fn packetize_annex_b(data: &[u8], max_payload_bytes: usize) -> Vec<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    if max_payload_bytes < 3 {
        return out;
    }
    for nal in nals(data) {
        if nal.len() <= max_payload_bytes {
            out.push((nal.to_vec(), false));
        } else {
            let chunks = nal[1..].chunks(max_payload_bytes - 2);
            let count = chunks.len();
            for (i, chunk) in chunks.enumerate() {
                let mut p = vec![
                    (nal[0] & 0xe0) | 28,
                    (nal[0] & 31)
                        | if i == 0 { 0x80 } else { 0 }
                        | if i + 1 == count { 0x40 } else { 0 },
                ];
                p.extend_from_slice(chunk);
                out.push((p, false));
            }
        }
    }
    if let Some(last) = out.last_mut() {
        last.1 = true;
    }
    out
}

#[derive(Default)]
pub struct H264Depacketizer {
    timestamp: Option<u32>,
    base_seq: Option<u16>,
    packets: BTreeMap<i32, (u16, Vec<u8>)>,
    sps: Vec<u8>,
    pps: Vec<u8>,
}
impl H264Depacketizer {
    fn append_nal(frame: &mut Vec<u8>, sps: &mut Vec<u8>, pps: &mut Vec<u8>, nal: &[u8]) -> bool {
        if nal.is_empty() || nal[0] & 0x80 != 0 || frame.len() + nal.len() + 4 > MAX_FRAME {
            return false;
        }
        match nal[0] & 31 {
            7 if nal.len() <= 65536 => *sps = nal.to_vec(),
            8 if nal.len() <= 65536 => *pps = nal.to_vec(),
            _ => {}
        }
        frame.extend_from_slice(&[0, 0, 0, 1]);
        frame.extend_from_slice(nal);
        true
    }
    fn finish(&mut self) -> Option<Vec<u8>> {
        let packets = std::mem::take(&mut self.packets);
        self.base_seq = None;
        if packets.is_empty() {
            return None;
        }
        let mut frame = Vec::new();
        let mut fragment: Vec<u8> = Vec::new();
        let mut fua_raw_annex_b = false;
        let mut fua_next_seq: Option<u16> = None;
        let mut fua_damaged = false;

        for (_, (seq, payload)) in packets {
            if payload.is_empty() || payload[0] & 0x80 != 0 {
                fragment.clear();
                fua_raw_annex_b = false;
                fua_next_seq = None;
                continue;
            }
            match payload[0] & 31 {
                0 => {
                    fragment.clear();
                    fua_raw_annex_b = false;
                    fua_next_seq = None;
                    fua_damaged = false;
                    for nal in nals(&payload) {
                        if !Self::append_nal(&mut frame, &mut self.sps, &mut self.pps, nal) {
                            break;
                        }
                    }
                }
                1..=23 => {
                    fragment.clear();
                    fua_raw_annex_b = false;
                    fua_next_seq = None;
                    fua_damaged = false;
                    let _ = Self::append_nal(&mut frame, &mut self.sps, &mut self.pps, &payload);
                }
                24 => {
                    fragment.clear();
                    fua_raw_annex_b = false;
                    fua_next_seq = None;
                    fua_damaged = false;
                    let mut i = 1;
                    while i + 2 <= payload.len() {
                        let len = u16::from_be_bytes([payload[i], payload[i + 1]]) as usize;
                        i += 2;
                        if len == 0
                            || i + len > payload.len()
                            || !(1..=23).contains(&(payload[i] & 31))
                        {
                            break;
                        }
                        if !Self::append_nal(
                            &mut frame,
                            &mut self.sps,
                            &mut self.pps,
                            &payload[i..i + len],
                        ) {
                            break;
                        }
                        i += len;
                    }
                }
                28 if payload.len() > 2 => {
                    let h = payload[1];
                    let start = (h & 0x80) != 0;
                    let end = (h & 0x40) != 0;
                    let nal_type = h & 31;
                    if (h & 0x20) != 0
                        || (nal_type != 0 && !(1..=23).contains(&nal_type))
                        || (start && end)
                    {
                        fragment.clear();
                        fua_raw_annex_b = false;
                        fua_next_seq = None;
                        fua_damaged = true;
                        continue;
                    }
                    if nal_type == 0 {
                        if start {
                            fragment.clear();
                            fua_raw_annex_b = true;
                            fua_damaged = false;
                            fua_next_seq = Some(seq.wrapping_add(1));
                            let body = &payload[2..];
                            let extra = usize::from(!body.starts_with(&[0, 0, 0, 1]));
                            if frame.len() + body.len() + extra > MAX_FRAME {
                                fragment.clear();
                                fua_raw_annex_b = false;
                                fua_next_seq = None;
                                fua_damaged = true;
                                continue;
                            }
                            if extra == 1 {
                                fragment.push(payload[0] & 0xe0);
                            }
                            fragment.extend_from_slice(body);
                        } else if fua_damaged
                            || !fua_raw_annex_b
                            || fua_next_seq != Some(seq)
                        {
                            fragment.clear();
                            fua_raw_annex_b = false;
                            fua_next_seq = None;
                            fua_damaged = true;
                            continue;
                        } else {
                            let body = &payload[2..];
                            if frame.len() + fragment.len() + body.len() > MAX_FRAME {
                                fragment.clear();
                                fua_raw_annex_b = false;
                                fua_next_seq = None;
                                fua_damaged = true;
                                continue;
                            }
                            fragment.extend_from_slice(body);
                            fua_next_seq = Some(seq.wrapping_add(1));
                        }
                        if end {
                            let raw = std::mem::take(&mut fragment);
                            fua_raw_annex_b = false;
                            fua_next_seq = None;
                            fua_damaged = false;
                            for nal in nals(&raw) {
                                if !Self::append_nal(&mut frame, &mut self.sps, &mut self.pps, nal)
                                {
                                    break;
                                }
                            }
                        }
                        continue;
                    }
                    let header = (payload[0] & 0xe0) | nal_type;
                    if start {
                        fragment = vec![header];
                        fua_raw_annex_b = false;
                        fua_damaged = false;
                        fua_next_seq = Some(seq.wrapping_add(1));
                    } else if fua_damaged
                        || fua_raw_annex_b
                        || fragment.first() != Some(&header)
                        || fua_next_seq != Some(seq)
                    {
                        fragment.clear();
                        fua_raw_annex_b = false;
                        fua_next_seq = None;
                        fua_damaged = true;
                        continue;
                    } else {
                        fua_next_seq = Some(seq.wrapping_add(1));
                    }
                    if fragment.len() + payload.len() - 2 + frame.len() + 4 > MAX_FRAME {
                        fragment.clear();
                        fua_raw_annex_b = false;
                        fua_next_seq = None;
                        fua_damaged = true;
                        continue;
                    }
                    fragment.extend_from_slice(&payload[2..]);
                    if end {
                        let nal = std::mem::take(&mut fragment);
                        fua_raw_annex_b = false;
                        fua_next_seq = None;
                        fua_damaged = false;
                        let _ = Self::append_nal(&mut frame, &mut self.sps, &mut self.pps, &nal);
                    }
                }
                _ => {
                    fragment.clear();
                    fua_raw_annex_b = false;
                    fua_next_seq = None;
                }
            }
        }
        if frame.is_empty() {
            return None;
        }
        let ns = nals(&frame);
        let idr = ns.iter().any(|n| n[0] & 31 == 5);
        let mut out = Vec::new();
        if idr {
            for (typ, cached) in [(7, &self.sps), (8, &self.pps)] {
                if !cached.is_empty() && !ns.iter().any(|n| n[0] & 31 == typ) {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(cached);
                }
            }
        }
        out.append(&mut frame);
        (out.len() <= MAX_FRAME).then_some(out)
    }
    /// Reorders packets within an AU by 16-bit sequence number, ignores duplicates,
    /// and tolerates sequence gaps caused by interleaved FEC/padding packets between NALs.
    pub fn push(&mut self, seq: u16, timestamp: u32, marker: bool, payload: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if self.timestamp != Some(timestamp) {
            if let Some(frame) = self.finish() {
                out.push(frame);
            }
            self.timestamp = Some(timestamp);
        }
        if !payload.is_empty() && (payload[0] & 0x80) == 0 && self.packets.len() < MAX_FRAME_PACKETS
        {
            let base = *self.base_seq.get_or_insert(seq);
            let rel = seq.wrapping_sub(base) as i16 as i32;
            self.packets.entry(rel).or_insert_with(|| (seq, payload.to_vec()));
        }
        if marker {
            if let Some(frame) = self.finish() {
                out.push(frame);
            }
        }
        out
    }
}

pub struct H264VideoCodec {
    encoder: Option<Encoder>,
    enc_key: (u32, u32, bool, u32),
    sps: Vec<u8>,
    pps: Vec<u8>,
    decoder: Decoder,
}
impl H264VideoCodec {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            encoder: None,
            enc_key: (0, 0, false, 0),
            sps: Vec::new(),
            pps: Vec::new(),
            decoder: Decoder::new().map_err(|e| e.to_string())?,
        })
    }
    #[cfg(test)]
    pub fn encode(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        force_idr: bool,
    ) -> Result<Vec<u8>, String> {
        self.encode_with_profile(data, width, height, force_idr, false, 30)
    }
    pub fn encode_with_profile(
        &mut self,
        data: &[u8],
        width: u32,
        height: u32,
        force_idr: bool,
        is_screen: bool,
        target_fps: u32,
    ) -> Result<Vec<u8>, String> {
        validate_yuv(data, width, height)?;
        let fps_clamped = target_fps.clamp(15, 60);
        let key = (width, height, is_screen, fps_clamped);
        if self.enc_key != key {
            let is_1080p = width > 1280 || height > 720;
            let (bitrate_bps, gop) = if is_screen {
                if is_1080p && fps_clamped >= 50 {
                    (4_000_000, 180)
                } else if is_1080p {
                    (3_000_000, 120)
                } else if fps_clamped >= 50 {
                    (2_800_000, 180)
                } else {
                    (2_200_000, 120)
                }
            } else if width > 640 || height > 480 {
                (1_500_000, 120)
            } else {
                (900_000, 120)
            };
            self.encoder = Some(
                Encoder::with_api_config(
                    openh264::OpenH264API::from_source(),
                    EncoderConfig::new()
                        .debug(false)
                        .profile(Profile::Baseline)
                        .max_frame_rate(FrameRate::from_hz(fps_clamped as f32))
                        .bitrate(BitRate::from_bps(bitrate_bps))
                        .rate_control_mode(RateControlMode::Bitrate)
                        .intra_frame_period(IntraFramePeriod::from_num_frames(gop))
                        .sps_pps_strategy(SpsPpsStrategy::ConstantId),
                )
                .map_err(|e| e.to_string())?,
            );
            self.enc_key = key;
            self.sps.clear();
            self.pps.clear();
        }
        let enc = self.encoder.as_mut().ok_or("encoder unavailable")?;
        if force_idr {
            enc.force_intra_frame();
        }
        let yuv = YUVBuffer::from_vec(data.to_vec(), width as usize, height as usize);
        let raw = enc
            .encode(&yuv)
            .map(|b| b.to_vec())
            .map_err(|e| e.to_string())?;
        let ns = nals(&raw);
        let mut has_sps = false;
        let mut has_pps = false;
        let mut has_idr = false;
        for nal in &ns {
            match nal[0] & 31 {
                7 => {
                    has_sps = true;
                    if nal.len() <= 65536 {
                        self.sps = nal.to_vec();
                    }
                }
                8 => {
                    has_pps = true;
                    if nal.len() <= 65536 {
                        self.pps = nal.to_vec();
                    }
                }
                5 => has_idr = true,
                _ => {}
            }
        }
        if has_idr && ((!has_sps && !self.sps.is_empty()) || (!has_pps && !self.pps.is_empty())) {
            let mut out = Vec::with_capacity(self.sps.len() + self.pps.len() + raw.len() + 8);
            if !has_sps && !self.sps.is_empty() {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(&self.sps);
            }
            if !has_pps && !self.pps.is_empty() {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(&self.pps);
            }
            out.extend_from_slice(&raw);
            return Ok(out);
        }
        Ok(raw)
    }
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        if data.len() > MAX_FRAME {
            return Err("H.264 frame too large".into());
        }
        let Some(yuv) = self.decoder.decode(data).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            return Err("invalid decoded dimensions".into());
        }
        let mut rgb = vec![0; w * h * 3];
        yuv.write_rgb8(&mut rgb);
        Ok(Some((w as u32, h as u32, rgb)))
    }
}
pub fn encode_rgb_to_jpeg(
    rgb: &[u8],
    width: u16,
    height: u16,
    quality: u8,
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || rgb.len() != width as usize * height as usize * 3 {
        return Err("invalid RGB frame".into());
    }
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, quality)
        .encode(rgb, width, height, jpeg_encoder::ColorType::Rgb)
        .map_err(|e| e.to_string())?;
    Ok(out)
}
fn dimensions(w: u32, h: u32) -> Result<usize, String> {
    if w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 || w > 16384 || h > 16384 {
        return Err("invalid even frame dimensions".into());
    }
    Ok(w as usize * h as usize)
}
fn validate_yuv(data: &[u8], w: u32, h: u32) -> Result<(), String> {
    if data.len() != dimensions(w, h)? * 3 / 2 {
        return Err("invalid YUV420 buffer".into());
    }
    Ok(())
}
fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}
fn rgb_yuv(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    (
        clamp(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16),
        clamp(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128),
        clamp(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128),
    )
}
fn yuv_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = (y as i32 - 16).max(0);
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    [
        clamp((298 * c + 409 * e + 128) >> 8),
        clamp((298 * c - 100 * d - 208 * e + 128) >> 8),
        clamp((298 * c + 516 * d + 128) >> 8),
    ]
}
/// Single-pass bilinear BGRA -> (YUV420, RGB24) scaling for sharp desktop/camera frames.
pub fn bgra_to_yuv420_and_rgb24_bilinear(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    // A window can have an odd size. Only the encoded YUV output must be even.
    if !(2..=16384).contains(&sw) || !(2..=16384).contains(&sh) {
        return Err("invalid BGRA dimensions".into());
    }
    let sn = sw as usize * sh as usize;
    let n = dimensions(w, h)?;
    if src.len() < sn * 4 {
        return Err("short BGRA buffer".into());
    }
    let swu = sw as usize;
    let shu = sh as usize;
    let wu = w as usize;
    let hu = h as usize;
    let mut rgb = vec![0u8; n * 3];

    if swu == wu && shu == hu {
        for i in 0..n {
            let s = i * 4;
            let o = i * 3;
            rgb[o] = src[s + 2];
            rgb[o + 1] = src[s + 1];
            rgb[o + 2] = src[s];
        }
    } else {
        // Fixed-point 16.16 bilinear sampling across source pixels
        let x_step = ((sw - 1) << 16) / (w - 1);
        let y_step = ((sh - 1) << 16) / (h - 1);
        let max_sx = swu - 1;
        let max_sy = shu - 1;
        for y in 0..hu {
            let sy_fp = if y + 1 == hu { (sh - 1) << 16 } else { y as u32 * y_step };
            let sy0 = (sy_fp >> 16) as usize;
            let sy1 = (sy0 + 1).min(max_sy);
            let fy = ((sy_fp >> 8) & 0xFF) as u32;
            let iy = 256 - fy;
            let row0 = sy0 * swu * 4;
            let row1 = sy1 * swu * 4;
            let out_row = y * wu * 3;
            for x in 0..wu {
                let sx_fp = if x + 1 == wu { (sw - 1) << 16 } else { x as u32 * x_step };
                let sx0 = (sx_fp >> 16) as usize;
                let sx1 = (sx0 + 1).min(max_sx);
                let fx = ((sx_fp >> 8) & 0xFF) as u32;
                let ix = 256 - fx;

                let p00 = row0 + sx0 * 4;
                let p01 = row0 + sx1 * 4;
                let p10 = row1 + sx0 * 4;
                let p11 = row1 + sx1 * 4;

                let w00 = ix * iy;
                let w01 = fx * iy;
                let w10 = ix * fy;
                let w11 = fx * fy;

                let r = (src[p00 + 2] as u32 * w00
                    + src[p01 + 2] as u32 * w01
                    + src[p10 + 2] as u32 * w10
                    + src[p11 + 2] as u32 * w11
                    + 32768)
                    >> 16;
                let g = (src[p00 + 1] as u32 * w00
                    + src[p01 + 1] as u32 * w01
                    + src[p10 + 1] as u32 * w10
                    + src[p11 + 1] as u32 * w11
                    + 32768)
                    >> 16;
                let b = (src[p00] as u32 * w00
                    + src[p01] as u32 * w01
                    + src[p10] as u32 * w10
                    + src[p11] as u32 * w11
                    + 32768)
                    >> 16;

                let o = out_row + x * 3;
                rgb[o] = r as u8;
                rgb[o + 1] = g as u8;
                rgb[o + 2] = b as u8;
            }
        }
    }

    let mut yuv = vec![0u8; n * 3 / 2];
    let u_off = n;
    let v_off = n + n / 4;
    let cw = wu / 2;
    for y in (0..hu).step_by(2) {
        let r0 = y * wu;
        let r1 = (y + 1) * wu;
        let c_row = (y / 2) * cw;
        for x in (0..wu).step_by(2) {
            let mut u_sum = 0u32;
            let mut v_sum = 0u32;
            for idx in [r0 + x, r0 + x + 1, r1 + x, r1 + x + 1] {
                let (yy, uu, vv) = rgb_yuv(
                    rgb[idx * 3] as i32,
                    rgb[idx * 3 + 1] as i32,
                    rgb[idx * 3 + 2] as i32,
                );
                yuv[idx] = yy;
                u_sum += uu as u32;
                v_sum += vv as u32;
            }
            let c = c_row + x / 2;
            yuv[u_off + c] = ((u_sum + 2) >> 2) as u8;
            yuv[v_off + c] = ((v_sum + 2) >> 2) as u8;
        }
    }
    Ok((yuv, rgb))
}

/// Fast bilinear YUV420 converter for NV12 and YUY2 camera buffers (1:1 fast path when unscaled).
fn scale_yuv_bilinear(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
    nv12: bool,
) -> Result<Vec<u8>, String> {
    let sn = dimensions(sw, sh)?;
    let n = dimensions(w, h)?;
    if src.len() < if nv12 { sn * 3 / 2 } else { sn * 2 } {
        return Err("short camera buffer".into());
    }
    let swu = sw as usize;
    let shu = sh as usize;
    let wu = w as usize;
    let hu = h as usize;
    let mut out = vec![0u8; n * 3 / 2];
    let u_off = n;
    let v_off = n + n / 4;

    if swu == wu && shu == hu {
        if nv12 {
            out[..n].copy_from_slice(&src[..n]);
            for i in 0..(n / 4) {
                out[u_off + i] = src[sn + i * 2];
                out[v_off + i] = src[sn + i * 2 + 1];
            }
        } else {
            for i in 0..n {
                out[i] = src[i * 2];
            }
            let cw = wu / 2;
            for cy in 0..(hu / 2) {
                let r0 = (cy * 2) * swu * 2;
                let r1 = (cy * 2 + 1) * swu * 2;
                let dst_row = cy * cw;
                for cx in 0..cw {
                    let i0 = r0 + cx * 4;
                    let i1 = r1 + cx * 4;
                    out[u_off + dst_row + cx] =
                        ((src[i0 + 1] as u16 + src[i1 + 1] as u16 + 1) >> 1) as u8;
                    out[v_off + dst_row + cx] =
                        ((src[i0 + 3] as u16 + src[i1 + 3] as u16 + 1) >> 1) as u8;
                }
            }
        }
        return Ok(out);
    }

    // Bilinear luma plane
    let x_step = (((swu as u64) << 16) / wu as u64) as u32;
    let y_step = (((shu as u64) << 16) / hu as u64) as u32;
    let max_sx = swu - 1;
    let max_sy = shu - 1;
    for y in 0..hu {
        let sy_fp = (y as u32).wrapping_mul(y_step);
        let sy0 = (sy_fp >> 16) as usize;
        let sy1 = (sy0 + 1).min(max_sy);
        let fy = ((sy_fp >> 8) & 0xFF) as u32;
        let iy = 256 - fy;
        let out_row = y * wu;
        for x in 0..wu {
            let sx_fp = (x as u32).wrapping_mul(x_step);
            let sx0 = (sx_fp >> 16) as usize;
            let sx1 = (sx0 + 1).min(max_sx);
            let fx = ((sx_fp >> 8) & 0xFF) as u32;
            let ix = 256 - fx;
            let (y00, y01, y10, y11) = if nv12 {
                (
                    src[sy0 * swu + sx0] as u32,
                    src[sy0 * swu + sx1] as u32,
                    src[sy1 * swu + sx0] as u32,
                    src[sy1 * swu + sx1] as u32,
                )
            } else {
                (
                    src[(sy0 * swu + sx0) * 2] as u32,
                    src[(sy0 * swu + sx1) * 2] as u32,
                    src[(sy1 * swu + sx0) * 2] as u32,
                    src[(sy1 * swu + sx1) * 2] as u32,
                )
            };
            let v = (y00 * (ix * iy)
                + y01 * (fx * iy)
                + y10 * (ix * fy)
                + y11 * (fx * fy)
                + 32768)
                >> 16;
            out[out_row + x] = v as u8;
        }
    }

    // Bilinear chroma planes
    let scw = swu / 2;
    let sch = shu / 2;
    let cw = wu / 2;
    let ch = hu / 2;
    let cx_step = (((scw as u64) << 16) / cw as u64) as u32;
    let cy_step = (((sch as u64) << 16) / ch as u64) as u32;
    let max_csx = scw - 1;
    let max_csy = sch - 1;
    let sample_uv = |csx: usize, csy: usize| -> (u32, u32) {
        if nv12 {
            let idx = sn + csy * swu + csx * 2;
            (src[idx] as u32, src[idx + 1] as u32)
        } else {
            let r0 = (csy * 2 * swu + csx * 2) * 2;
            let r1 = r0 + swu * 2;
            (
                (src[r0 + 1] as u32 + src[r1 + 1] as u32 + 1) >> 1,
                (src[r0 + 3] as u32 + src[r1 + 3] as u32 + 1) >> 1,
            )
        }
    };
    for y in 0..ch {
        let sy_fp = (y as u32).wrapping_mul(cy_step);
        let sy0 = (sy_fp >> 16) as usize;
        let sy1 = (sy0 + 1).min(max_csy);
        let fy = ((sy_fp >> 8) & 0xFF) as u32;
        let iy = 256 - fy;
        let out_row = y * cw;
        for x in 0..cw {
            let sx_fp = (x as u32).wrapping_mul(cx_step);
            let sx0 = (sx_fp >> 16) as usize;
            let sx1 = (sx0 + 1).min(max_csx);
            let fx = ((sx_fp >> 8) & 0xFF) as u32;
            let ix = 256 - fx;
            let (u00, v00) = sample_uv(sx0, sy0);
            let (u01, v01) = sample_uv(sx1, sy0);
            let (u10, v10) = sample_uv(sx0, sy1);
            let (u11, v11) = sample_uv(sx1, sy1);
            let w00 = ix * iy;
            let w01 = fx * iy;
            let w10 = ix * fy;
            let w11 = fx * fy;
            out[u_off + out_row + x] =
                ((u00 * w00 + u01 * w01 + u10 * w10 + u11 * w11 + 32768) >> 16) as u8;
            out[v_off + out_row + x] =
                ((v00 * w00 + v01 * w01 + v10 * w10 + v11 * w11 + 32768) >> 16) as u8;
        }
    }
    Ok(out)
}

pub fn yuy2_to_yuv420_bilinear(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, String> {
    scale_yuv_bilinear(src, sw, sh, w, h, false)
}

pub fn nv12_to_yuv420_bilinear(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, String> {
    scale_yuv_bilinear(src, sw, sh, w, h, true)
}

/// Nearest-neighbor scaling with 2x2 chroma averaging for BGRA sources.
#[cfg(test)]
pub fn bgra_to_yuv420_scaled(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, String> {
    let rgb = bgra_to_rgb24_scaled(src, sw, sh, w, h)?;
    let n = dimensions(w, h)?;
    let mut out = vec![0; n * 3 / 2];
    for y in (0..h as usize).step_by(2) {
        for x in (0..w as usize).step_by(2) {
            let mut u = 0u32;
            let mut v = 0u32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let i = (y + dy) * w as usize + x + dx;
                    let (yy, uu, vv) = rgb_yuv(
                        rgb[i * 3] as i32,
                        rgb[i * 3 + 1] as i32,
                        rgb[i * 3 + 2] as i32,
                    );
                    out[i] = yy;
                    u += uu as u32;
                    v += vv as u32;
                }
            }
            let c = y / 2 * (w as usize / 2) + x / 2;
            out[n + c] = (u / 4) as u8;
            out[n + n / 4 + c] = (v / 4) as u8;
        }
    }
    Ok(out)
}
#[cfg(test)]
pub fn bgra_to_rgb24_scaled(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, String> {
    let n = dimensions(w, h)?;
    if src.len() < dimensions(sw, sh)? * 4 {
        return Err("short BGRA buffer".into());
    }
    let mut out = vec![0; n * 3];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i =
                ((y * sh as usize / h as usize) * sw as usize + x * sw as usize / w as usize) * 4;
            let o = (y * w as usize + x) * 3;
            out[o..o + 3].copy_from_slice(&[src[i + 2], src[i + 1], src[i]]);
        }
    }
    Ok(out)
}
#[cfg(test)]
fn scale_yuv(src: &[u8], sw: u32, sh: u32, w: u32, h: u32, nv12: bool) -> Result<Vec<u8>, String> {
    let sn = dimensions(sw, sh)?;
    let n = dimensions(w, h)?;
    if src.len() < if nv12 { sn * 3 / 2 } else { sn * 2 } {
        return Err("short camera buffer".into());
    }
    let mut out = vec![0; n * 3 / 2];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let sx = x * sw as usize / w as usize;
            let sy = y * sh as usize / h as usize;
            out[y * w as usize + x] = if nv12 {
                src[sy * sw as usize + sx]
            } else {
                src[(sy * sw as usize + sx) * 2]
            };
        }
    }
    for y in 0..h as usize / 2 {
        for x in 0..w as usize / 2 {
            let sx = x * (sw as usize / 2) / (w as usize / 2);
            let sy = y * (sh as usize / 2) / (h as usize / 2);
            let (u, v) = if nv12 {
                let i = sn + sy * sw as usize + sx * 2;
                (src[i], src[i + 1])
            } else {
                let i = (sy * 2 * sw as usize + sx * 2) * 2;
                let j = i + sw as usize * 2;
                (
                    ((src[i + 1] as u16 + src[j + 1] as u16) / 2) as u8,
                    ((src[i + 3] as u16 + src[j + 3] as u16) / 2) as u8,
                )
            };
            let i = y * (w as usize / 2) + x;
            out[n + i] = u;
            out[n + n / 4 + i] = v;
        }
    }
    Ok(out)
}
#[cfg(test)]
pub fn yuy2_to_yuv420_scaled(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, String> {
    scale_yuv(src, sw, sh, w, h, false)
}
#[cfg(test)]
pub fn nv12_to_yuv420_scaled(
    src: &[u8],
    sw: u32,
    sh: u32,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, String> {
    scale_yuv(src, sw, sh, w, h, true)
}
pub fn yuv420_to_rgb24(src: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    validate_yuv(src, w, h)?;
    let n = w as usize * h as usize;
    let mut out = vec![0; n * 3];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = y * w as usize + x;
            let c = y / 2 * (w as usize / 2) + x / 2;
            out[i * 3..i * 3 + 3].copy_from_slice(&yuv_rgb(src[i], src[n + c], src[n + n / 4 + c]));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn annex(nals: &[Vec<u8>]) -> Vec<u8> {
        nals.iter()
            .flat_map(|n| [vec![0, 0, 0, 1], n.clone()].concat())
            .collect()
    }
    #[test]
    fn packetization_round_trip_and_marker() {
        let ns = vec![
            vec![0x67, 1, 2],
            vec![0x68, 3],
            [vec![0x65], vec![42; 6000]].concat(),
        ];
        let au = annex(&ns);
        for limit in [3, 17, 1180, 7000] {
            let packets = packetize_annex_b(&au, limit);
            let mut dep = H264Depacketizer::default();
            let mut frames = Vec::new();
            assert_eq!(packets.iter().filter(|p| p.1).count(), 1);
            for (i, (payload, marker)) in packets.iter().enumerate() {
                assert!(payload.len() <= limit);
                assert_eq!(*marker, i + 1 == packets.len());
                frames.extend(dep.push((65530usize + i) as u16, 90_000, *marker, payload));
            }
            assert_eq!(frames, vec![au.clone()]);
        }
        assert!(packetize_annex_b(&au, 2).is_empty());
        assert!(packetize_annex_b(&[], 1180).is_empty());
        assert!(packetize_annex_b(&[1, 2, 3], 1180).is_empty());
    }
    #[test]
    fn mixed_start_codes_single_nal_and_fu_headers() {
        let data = [0, 0, 1, 0x67, 7, 0, 0, 0, 1, 0x65, 1, 2, 3, 4, 5];
        let packets = packetize_annex_b(&data, 4);
        assert_eq!(packets[0], (vec![0x67, 7], false));
        assert_eq!(packets[1].0[0], 0x7c);
        assert_eq!(packets[1].0[1], 0x85);
        assert_eq!(packets.last().unwrap().0[1], 0x45);
    }
    #[test]
    fn stap_cache_and_timestamp_flush() {
        let mut dep = H264Depacketizer::default();
        let stap = [24, 0, 2, 0x67, 1, 0, 2, 0x68, 2];
        assert!(dep.push(1, 10, false, &stap).is_empty());
        let frames = dep.push(2, 20, true, &[0x65, 3]);
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[1],
            annex(&[vec![0x67, 1], vec![0x68, 2], vec![0x65, 3]])
        );
        let frames = dep.push(3, 30, true, &stap);
        assert_eq!(frames.len(), 1);
    }
    #[test]
    fn corrupt_lost_and_oversized_fragments_rejected() {
        for invalid in [
            vec![],
            vec![24, 0],
            vec![24, 0, 4, 1],
            vec![28, 0xc5, 1],
            vec![28, 0x45, 1],
            vec![0xe5, 1],
            vec![25, 1],
        ] {
            assert!(
                H264Depacketizer::default()
                    .push(1, 1, true, &invalid)
                    .is_empty()
            );
        }
        let mut dep = H264Depacketizer::default();
        assert!(dep.push(1, 1, false, &[0x7c, 0x85, 1]).is_empty());
        assert!(dep.push(3, 1, true, &[0x7c, 0x45, 2]).is_empty());
        assert_eq!(
            dep.push(4, 2, true, &[0x61, 9]),
            vec![annex(&[vec![0x61, 9]])]
        );
        let big = [vec![0x65], vec![1; MAX_FRAME]].concat();
        assert!(dep.push(5, 3, true, &big).is_empty());
        assert!(dep.packets.is_empty());
    }
    #[test]
    fn missing_fu_end_does_not_leak_into_next_frame() {
        let mut dep = H264Depacketizer::default();
        dep.push(1, 1, false, &[0x7c, 0x85, 9]);
        assert_eq!(
            dep.push(2, 2, true, &[0x61, 4]),
            vec![annex(&[vec![0x61, 4]])]
        );
    }
    #[test]
    fn openh264_rtp_jpeg_round_trip_and_resolution_switch() {
        let mut enc = H264VideoCodec::new().unwrap();
        let mut dec = H264VideoCodec::new().unwrap();
        let mut dep = H264Depacketizer::default();
        let mut seq = 1u16;
        for (frame, (w, h)) in [(640, 360), (1280, 720), (720, 1280), (640, 360)]
            .into_iter()
            .enumerate()
        {
            let mut yuv = vec![128; w * h * 3 / 2];
            yuv[..w * h].fill(90);
            let au = enc.encode(&yuv, w as u32, h as u32, true).unwrap();
            assert!(nals(&au).iter().any(|n| n[0] & 31 == 5));
            let mut decoded = None;
            for (payload, marker) in packetize_annex_b(&au, 1180) {
                for au in dep.push(seq, frame as u32 * 6000, marker, &payload) {
                    decoded = dec.decode(&au).unwrap().or(decoded);
                }
                seq = seq.wrapping_add(1);
            }
            let (dw, dh, rgb) = decoded.expect("decoded RGB frame");
            assert_eq!((dw, dh), (w as u32, h as u32));
            let jpeg = encode_rgb_to_jpeg(&rgb, dw as u16, dh as u16, 96).unwrap();
            assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
            assert_eq!(&jpeg[jpeg.len() - 2..], &[0xff, 0xd9]);
        }
        assert!(enc.encode(&[0], 640, 360, false).is_err());
        assert!(encode_rgb_to_jpeg(&[], 0, 0, 75).is_err());
    }
    #[test]
    fn bgra_color_and_chroma_average() {
        let red = [0, 0, 255, 255].repeat(4);
        assert_eq!(
            bgra_to_rgb24_scaled(&red, 2, 2, 2, 2).unwrap(),
            [255, 0, 0].repeat(4)
        );
        let yuv = bgra_to_yuv420_scaled(&red, 2, 2, 2, 2).unwrap();
        assert_eq!(yuv, vec![82, 82, 82, 82, 90, 240]);
        let black = [0, 0, 0, 0].repeat(4);
        assert_eq!(
            bgra_to_yuv420_scaled(&black, 2, 2, 2, 2).unwrap(),
            vec![16, 16, 16, 16, 128, 128]
        );
        let mixed = [
            vec![0, 0, 255, 0],
            vec![255, 0, 0, 0],
            vec![0, 255, 0, 0],
            vec![255, 255, 255, 0],
        ]
        .concat();
        let yuv = bgra_to_yuv420_scaled(&mixed, 2, 2, 2, 2).unwrap();
        let vals = [
            rgb_yuv(255, 0, 0),
            rgb_yuv(0, 0, 255),
            rgb_yuv(0, 255, 0),
            rgb_yuv(255, 255, 255),
        ];
        assert_eq!(
            yuv[4],
            (vals.iter().map(|v| v.1 as u32).sum::<u32>() / 4) as u8
        );
        assert_eq!(
            yuv[5],
            (vals.iter().map(|v| v.2 as u32).sum::<u32>() / 4) as u8
        );
    }
    #[test]
    fn odd_window_keeps_all_four_corners() {
        let bgra: Vec<_> = (0..35).flat_map(|i| [0, 0, i, 255]).collect();
        let (_, rgb) = bgra_to_yuv420_and_rgb24_bilinear(&bgra, 7, 5, 4, 2).unwrap();
        assert_eq!([rgb[0], rgb[9], rgb[12], rgb[21]], [0, 6, 28, 34]);
    }
    #[test]
    fn bgra_nearest_scale_preserves_coordinates() {
        let bgra: Vec<_> = (0..16).flat_map(|i| [i, 0, 255 - i, 0]).collect();
        let rgb = bgra_to_rgb24_scaled(&bgra, 4, 4, 2, 2).unwrap();
        assert_eq!(rgb, vec![255, 0, 0, 253, 0, 2, 247, 0, 8, 245, 0, 10]);
        assert_eq!(
            bgra_to_rgb24_scaled(&[5, 6, 7, 8].repeat(4), 2, 2, 4, 4).unwrap(),
            [7, 6, 5].repeat(16)
        );
    }
    #[test]
    fn nv12_and_yuy2_planes_and_scaling() {
        let nv = [
            vec![
                16, 32, 48, 64, 80, 96, 112, 128, 144, 160, 176, 192, 208, 224, 240, 255,
            ],
            vec![90, 240, 100, 200, 110, 180, 120, 160],
        ]
        .concat();
        assert_eq!(
            nv12_to_yuv420_scaled(&nv, 4, 4, 2, 2).unwrap(),
            vec![16, 48, 144, 176, 90, 240]
        );
        let yuy = [16, 10, 32, 20, 48, 30, 64, 40];
        assert_eq!(
            yuy2_to_yuv420_scaled(&yuy, 2, 2, 2, 2).unwrap(),
            vec![16, 32, 48, 64, 20, 30]
        );
        let white = vec![235, 235, 235, 235, 128, 128];
        assert_eq!(yuv420_to_rgb24(&white, 2, 2).unwrap(), vec![255; 12]);
    }
    #[test]
    fn conversion_input_validation() {
        for (w, h) in [(0, 2), (2, 0), (3, 2), (2, 3), (u32::MAX, 2)] {
            assert!(bgra_to_rgb24_scaled(&[], w, h, 2, 2).is_err());
            assert!(nv12_to_yuv420_scaled(&[], w, h, 2, 2).is_err());
        }
        assert!(bgra_to_yuv420_scaled(&[], 2, 2, 2, 2).is_err());
        assert!(yuy2_to_yuv420_scaled(&[0; 7], 2, 2, 2, 2).is_err());
        assert!(nv12_to_yuv420_scaled(&[0; 5], 2, 2, 2, 2).is_err());
        assert!(yuv420_to_rgb24(&[0; 5], 2, 2).is_err());
    }
    #[test]
    fn depacketizer_reorders_out_of_order_dedups_and_tolerates_fec_gaps() {
        let mut enc = H264VideoCodec::new().unwrap();
        let mut yuv = vec![128u8; 64 * 48 * 3 / 2];
        yuv[..64 * 48].fill(110);
        let idr = enc.encode(&yuv, 64, 48, true).unwrap();
        let pkts = packetize_annex_b(&idr, 64);
        assert!(pkts.len() >= 3);

        let mut dep = H264Depacketizer::default();
        let mut seqs: Vec<(u16, Vec<u8>, bool)> = pkts
            .into_iter()
            .enumerate()
            .map(|(i, (p, m))| (65534u16.wrapping_add(i as u16), p, m))
            .collect();
        // Swap first two packets (out-of-order across u16 wrap) and duplicate packet 0
        seqs.swap(0, 1);
        let dup = seqs[0].clone();
        seqs.insert(1, (dup.0, dup.1, false));

        let mut frames = Vec::new();
        for (seq, payload, marker) in seqs {
            frames.extend(dep.push(seq, 90000, marker, &payload));
        }
        assert_eq!(frames.len(), 1);
        let mut dec = H264VideoCodec::new().unwrap();
        let decoded = dec.decode(&frames[0]).unwrap();
        assert!(decoded.is_some());
    }

    #[test]
    fn zalo_packet_mode2_raw_annex_b_fua_and_single_packet_round_trip() {
        let mut enc = H264VideoCodec::new().unwrap();
        let mut dec = H264VideoCodec::new().unwrap();
        let mut dep = H264Depacketizer::default();

        // Keyframe (multi-packet Zalo raw-Annex-B FU-A: 1c 80 00 00 01 ...)
        let mut yuv1 = vec![128u8; 64 * 48 * 3 / 2];
        yuv1[..64 * 48].fill(95);
        let idr = enc.encode(&yuv1, 64, 48, true).unwrap();
        assert!(is_keyframe_annex_b(&idr));
        let pkts = packetize_zalo_annex_b(&idr, 24);
        assert!(pkts.len() >= 2);
        // Verify exact Zalo wire header bytes matching live phone capture: 1c 80 00 00 01 ...
        assert_eq!(&pkts[0].0[..5], &[0x1c, 0x80, 0x00, 0x00, 0x01]);
        assert!(!pkts[0].1);
        assert_eq!(pkts.last().unwrap().0[0], 0x1c);
        assert_eq!(pkts.last().unwrap().0[1], 0x40);
        assert!(pkts.last().unwrap().1);
        for (p, _) in &pkts {
            assert!(is_plausible_h264_rtp_payload(p));
            assert!(p.len() <= 24);
        }

        let mut seq = 100u16;
        let mut decoded_idr = None;
        for (payload, marker) in pkts {
            for au in dep.push(seq, 90000, marker, &payload) {
                decoded_idr = dec.decode(&au).unwrap().or(decoded_idr);
            }
            seq = seq.wrapping_add(1);
        }
        assert_eq!(decoded_idr.map(|(w, h, _)| (w, h)), Some((64, 48)));

        // Delta frame (single-packet raw Annex-B: 00 00 00 01 ...)
        let mut yuv2 = vec![128u8; 64 * 48 * 3 / 2];
        yuv2[..64 * 48].fill(145);
        let delta = enc.encode(&yuv2, 64, 48, false).unwrap();
        assert!(!is_keyframe_annex_b(&delta));
        let delta_pkts = packetize_zalo_annex_b(&delta, 1180);
        assert_eq!(delta_pkts.len(), 1);
        assert!(delta_pkts[0].0.starts_with(&[0, 0, 0, 1]));
        assert!(delta_pkts[0].1);
        assert!(is_plausible_h264_rtp_payload(&delta_pkts[0].0));

        let mut decoded_delta = None;
        for (payload, marker) in delta_pkts {
            for au in dep.push(seq, 96000, marker, &payload) {
                decoded_delta = dec.decode(&au).unwrap().or(decoded_delta);
            }
            seq = seq.wrapping_add(1);
        }
        assert_eq!(decoded_delta.map(|(w, h, _)| (w, h)), Some((64, 48)));

        // Also verify depacketizer accepts Zalo FU-A where peer did NOT strip byte 0 (1c 80 00 00 00 01 ...)
        let mut alt_dep = H264Depacketizer::default();
        let mid = idr.len() / 2;
        let p0 = [vec![0x1c, 0x80], idr[..mid].to_vec()].concat();
        let p1 = [vec![0x1c, 0x40], idr[mid..].to_vec()].concat();
        assert!(is_plausible_h264_rtp_payload(&p0));
        assert!(is_plausible_h264_rtp_payload(&p1));
        assert!(alt_dep.push(1, 180000, false, &p0).is_empty());
        let alt_frames = alt_dep.push(2, 180000, true, &p1);
        assert_eq!(alt_frames.len(), 1);
        assert!(dec.decode(&alt_frames[0]).unwrap().is_some());

        // Non-H.264 garbage starting with 0x00 must still be rejected
        assert!(!is_plausible_h264_rtp_payload(&[0x00, 0x01, 0x02]));
        assert!(!is_plausible_h264_rtp_payload(&[0x00, 0x00, 0x00, 0x01]));
        assert!(!is_plausible_h264_rtp_payload(&[0x00, 0x00, 0x00, 0x01, 0x80]));
    }

    #[test]
    fn openh264_supports_1080p_30fps_and_60fps_screen_profiles() {
        let mut enc = H264VideoCodec::new().unwrap();
        let mut yuv = vec![128u8; 1920 * 1080 * 3 / 2];
        yuv[..1920 * 1080].fill(100);
        for fps in [30u32, 60u32] {
            let au = enc
                .encode_with_profile(&yuv, 1920, 1080, true, true, fps)
                .unwrap();
            assert!(is_keyframe_annex_b(&au));
            let pkts = packetize_zalo_annex_b(&au, 1180);
            assert!(!pkts.is_empty());
        }
    }
}
