//! Pure-Rust RFC 3711 SRTP / SRTCP implementation.
//!
//! Supported Zalo `srtpMode` values:
//! - `0`: Disabled (cleartext passthrough)
//! - `1`: `AES_CM_128_HMAC_SHA1_80` (RTP 10-byte tag, RTCP 10-byte tag)
//! - `2`: `AES_CM_128_HMAC_SHA1_32` (RTP 4-byte tag, RTCP 10-byte tag)
//! - `3`: `AES_CM_128_NULL_AUTH` (AES-128-CM encryption, 0-byte tag)

use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use base64::Engine as _;
use hmac::{Hmac, KeyInit as HmacKeyInit, Mac};
use sha1::Sha1;
use std::fmt;
use zeroize::Zeroize;

type HmacSha1 = Hmac<Sha1>;

pub const MASTER_KEY_LEN: usize = 16;
pub const MASTER_SALT_LEN: usize = 14;
pub const MASTER_MATERIAL_LEN: usize = MASTER_KEY_LEN + MASTER_SALT_LEN; // 30 bytes
pub const REPLAY_WINDOW_SIZE: u64 = 1024;

const LABEL_SRTP_ENC: u8 = 0x00;
const LABEL_SRTP_AUTH: u8 = 0x01;
const LABEL_SRTP_SALT: u8 = 0x02;
const LABEL_SRTCP_ENC: u8 = 0x03;
const LABEL_SRTCP_AUTH: u8 = 0x04;
const LABEL_SRTCP_SALT: u8 = 0x05;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrtpMode {
    Disabled = 0,
    AesCm128HmacSha1_80 = 1,
    AesCm128HmacSha1_32 = 2,
    AesCm128NullAuth = 3,
}

impl SrtpMode {
    pub fn from_u8(val: u8) -> Result<Self, SrtpError> {
        match val {
            0 => Ok(Self::Disabled),
            1 => Ok(Self::AesCm128HmacSha1_80),
            2 => Ok(Self::AesCm128HmacSha1_32),
            3 => Ok(Self::AesCm128NullAuth),
            other => Err(SrtpError::UnsupportedMode(other)),
        }
    }

    pub const fn rtp_tag_len(self) -> usize {
        match self {
            Self::Disabled | Self::AesCm128NullAuth => 0,
            Self::AesCm128HmacSha1_80 => 10,
            Self::AesCm128HmacSha1_32 => 4,
        }
    }

    pub const fn rtcp_tag_len(self) -> usize {
        match self {
            Self::Disabled | Self::AesCm128NullAuth => 0,
            Self::AesCm128HmacSha1_80 | Self::AesCm128HmacSha1_32 => 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SrtpError {
    UnsupportedMode(u8),
    InvalidKeyMaterial(String),
    PacketTooShort,
    InvalidRtpHeader,
    AuthFailed,
    ReplayDetected,
    IndexOverflow,
}

impl fmt::Display for SrtpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedMode(m) => write!(f, "unsupported srtpMode: {m}"),
            Self::InvalidKeyMaterial(msg) => write!(f, "invalid SRTP key material: {msg}"),
            Self::PacketTooShort => write!(f, "packet too short for SRTP/SRTCP"),
            Self::InvalidRtpHeader => write!(f, "invalid RTP header"),
            Self::AuthFailed => write!(f, "SRTP/SRTCP authentication tag mismatch"),
            Self::ReplayDetected => write!(f, "SRTP/SRTCP replay packet rejected"),
            Self::IndexOverflow => write!(f, "SRTP/SRTCP packet index overflow"),
        }
    }
}

impl std::error::Error for SrtpError {}

/// Parses 30-byte master key + salt:
/// 1. Raw 30-byte UTF-8/ASCII string (Zalo's exact `zrtc_config.srtpKey` wire format — passed verbatim!).
/// 2. Standard / URL-safe / unpadded Base64 decoding to 30 bytes (40 chars).
/// 3. 60-character hex string decoding to 30 bytes.
pub fn parse_key_material(input: &str) -> Result<([u8; MASTER_KEY_LEN], [u8; MASTER_SALT_LEN]), SrtpError> {
    if input.is_empty() {
        return Err(SrtpError::InvalidKeyMaterial("empty key string".into()));
    }

    // Verified against ZaloCall.exe (0xca1509 / 0xd53b30): zrtc_config.srtpKey is 30 raw bytes verbatim.
    if input.len() == MASTER_MATERIAL_LEN {
        let raw = input.as_bytes();
        let mut key = [0u8; MASTER_KEY_LEN];
        let mut salt = [0u8; MASTER_SALT_LEN];
        key.copy_from_slice(&raw[..MASTER_KEY_LEN]);
        salt.copy_from_slice(&raw[MASTER_KEY_LEN..]);
        return Ok((key, salt));
    }

    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(SrtpError::InvalidKeyMaterial("empty key string".into()));
    }

    let decoded = if trimmed.len() == MASTER_MATERIAL_LEN * 2
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        decode_hex(trimmed)?
    } else if let Ok(v) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
        v
    } else if let Ok(v) = base64::engine::general_purpose::STANDARD_NO_PAD.decode(trimmed) {
        v
    } else if let Ok(v) = base64::engine::general_purpose::URL_SAFE.decode(trimmed) {
        v
    } else if let Ok(v) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed) {
        v
    } else {
        return Err(SrtpError::InvalidKeyMaterial(
            "expected raw 30-byte string, base64, or hex encoding of 30 bytes".into(),
        ));
    };

    if decoded.len() != MASTER_MATERIAL_LEN {
        return Err(SrtpError::InvalidKeyMaterial(format!(
            "expected {MASTER_MATERIAL_LEN} bytes, got {}",
            decoded.len()
        )));
    }

    let mut key = [0u8; MASTER_KEY_LEN];
    let mut salt = [0u8; MASTER_SALT_LEN];
    key.copy_from_slice(&decoded[..MASTER_KEY_LEN]);
    salt.copy_from_slice(&decoded[MASTER_KEY_LEN..]);
    Ok((key, salt))
}

fn decode_hex(s: &str) -> Result<Vec<u8>, SrtpError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, SrtpError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(SrtpError::InvalidKeyMaterial("invalid hex byte".into())),
    }
}

/// 1024-packet sliding replay protection window.
#[derive(Debug, Clone)]
pub struct ReplayWindow {
    initialized: bool,
    highest: u64,
    bits: [u64; 16], // 16 * 64 = 1024 bits
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self {
            initialized: false,
            highest: 0,
            bits: [0u64; 16],
        }
    }

    /// Checks whether `index` is acceptable (not replayed and not older than the 1024-packet window).
    pub fn check(&self, index: u64) -> bool {
        if !self.initialized {
            return true;
        }
        if index > self.highest {
            return true;
        }
        let delta = self.highest - index;
        if delta >= REPLAY_WINDOW_SIZE {
            return false;
        }
        let word = (delta / 64) as usize;
        let bit = delta % 64;
        (self.bits[word] & (1u64 << bit)) == 0
    }

    /// Marks `index` as seen after authentication succeeds.
    pub fn accept(&mut self, index: u64) {
        if !self.initialized {
            self.initialized = true;
            self.highest = index;
            self.bits = [0u64; 16];
            self.bits[0] = 1;
            return;
        }
        if index > self.highest {
            let shift = index - self.highest;
            self.shift_left(shift);
            self.highest = index;
            self.bits[0] |= 1;
        } else {
            let delta = self.highest - index;
            if delta < REPLAY_WINDOW_SIZE {
                let word = (delta / 64) as usize;
                let bit = delta % 64;
                self.bits[word] |= 1u64 << bit;
            }
        }
    }

    fn shift_left(&mut self, shift: u64) {
        if shift >= REPLAY_WINDOW_SIZE {
            self.bits = [0u64; 16];
            return;
        }
        let word_shift = (shift / 64) as usize;
        let bit_shift = (shift % 64) as u32;
        let mut next = [0u64; 16];
        for i in 0..16 {
            let dst = i + word_shift;
            if dst < 16 {
                next[dst] |= self.bits[i] << bit_shift;
            }
            if bit_shift > 0 && dst + 1 < 16 {
                next[dst + 1] |= self.bits[i] >> (64 - bit_shift);
            }
        }
        self.bits = next;
    }
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
struct DerivedKeys {
    srtp_enc: [u8; 16],
    srtp_auth: [u8; 20],
    srtp_salt: [u8; 14],
    srtcp_enc: [u8; 16],
    srtcp_auth: [u8; 20],
    srtcp_salt: [u8; 14],
}

impl Drop for DerivedKeys {
    fn drop(&mut self) {
        self.srtp_enc.zeroize();
        self.srtp_auth.zeroize();
        self.srtp_salt.zeroize();
        self.srtcp_enc.zeroize();
        self.srtcp_auth.zeroize();
        self.srtcp_salt.zeroize();
    }
}

impl DerivedKeys {
    fn derive(master_key: &[u8; MASTER_KEY_LEN], master_salt: &[u8; MASTER_SALT_LEN]) -> Self {
        let mut srtp_enc = [0u8; 16];
        let mut srtp_auth = [0u8; 20];
        let mut srtp_salt = [0u8; 14];
        let mut srtcp_enc = [0u8; 16];
        let mut srtcp_auth = [0u8; 20];
        let mut srtcp_salt = [0u8; 14];

        kdf_rfc3711(master_key, master_salt, LABEL_SRTP_ENC, &mut srtp_enc);
        kdf_rfc3711(master_key, master_salt, LABEL_SRTP_AUTH, &mut srtp_auth);
        kdf_rfc3711(master_key, master_salt, LABEL_SRTP_SALT, &mut srtp_salt);
        kdf_rfc3711(master_key, master_salt, LABEL_SRTCP_ENC, &mut srtcp_enc);
        kdf_rfc3711(master_key, master_salt, LABEL_SRTCP_AUTH, &mut srtcp_auth);
        kdf_rfc3711(master_key, master_salt, LABEL_SRTCP_SALT, &mut srtcp_salt);

        Self {
            srtp_enc,
            srtp_auth,
            srtp_salt,
            srtcp_enc,
            srtcp_auth,
            srtcp_salt,
        }
    }
}

/// RFC 3711 Section 4.3.1 AES-CM PRF key derivation (with key_derivation_rate = 0, r = 0).
fn kdf_rfc3711(
    master_key: &[u8; MASTER_KEY_LEN],
    master_salt: &[u8; MASTER_SALT_LEN],
    label: u8,
    out: &mut [u8],
) {
    let cipher = Aes128::new(master_key.into());
    let mut x = [0u8; 16];
    x[..14].copy_from_slice(master_salt);
    x[7] ^= label;

    let mut ctr: u16 = 0;
    let mut offset = 0;
    while offset < out.len() {
        let mut block = x;
        let ctr_bytes = ctr.to_be_bytes();
        block[14] = ctr_bytes[0];
        block[15] = ctr_bytes[1];
        cipher.encrypt_block((&mut block).into());
        let take = (out.len() - offset).min(16);
        out[offset..offset + take].copy_from_slice(&block[..take]);
        offset += take;
        ctr = ctr.wrapping_add(1);
    }
}

/// Applies AES-128-CM keystream XOR in-place per RFC 3711 Section 4.1.1.
fn aes_cm_xor(key: &[u8; 16], salt: &[u8; 14], ssrc: u32, packet_index_48: u64, data: &mut [u8]) {
    let cipher = Aes128::new(key.into());
    let mut iv = [0u8; 16];
    iv[..14].copy_from_slice(salt);
    let ssrc_bytes = ssrc.to_be_bytes();
    for i in 0..4 {
        iv[4 + i] ^= ssrc_bytes[i];
    }
    let idx_bytes = packet_index_48.to_be_bytes(); // big-endian u64: low 6 bytes are [2..8]
    for i in 0..6 {
        iv[8 + i] ^= idx_bytes[2 + i];
    }
    let base_iv = u128::from_be_bytes(iv);

    let mut block_idx: u128 = 0;
    let mut offset = 0;
    while offset < data.len() {
        let mut block = base_iv.wrapping_add(block_idx).to_be_bytes();
        cipher.encrypt_block((&mut block).into());
        let take = (data.len() - offset).min(16);
        for i in 0..take {
            data[offset + i] ^= block[i];
        }
        offset += take;
        block_idx += 1;
    }
}

fn hmac_sha1_tag(auth_key: &[u8; 20], parts: &[&[u8]], tag_len: usize) -> Vec<u8> {
    if tag_len == 0 {
        return Vec::new();
    }
    let mut mac =
        <HmacSha1 as HmacKeyInit>::new_from_slice(auth_key).expect("HMAC accepts any key size");
    for part in parts {
        mac.update(part);
    }
    let result = mac.finalize().into_bytes();
    result[..tag_len].to_vec()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Computes the exact RTP header length (including CSRCs and optional header extension).
pub fn rtp_header_len(pkt: &[u8]) -> Result<usize, SrtpError> {
    if pkt.len() < 12 {
        return Err(SrtpError::PacketTooShort);
    }
    let version = pkt[0] >> 6;
    if version != 2 {
        return Err(SrtpError::InvalidRtpHeader);
    }
    let has_ext = (pkt[0] & 0x10) != 0;
    let csrc_count = (pkt[0] & 0x0F) as usize;
    let mut len = 12 + csrc_count * 4;
    if pkt.len() < len {
        return Err(SrtpError::InvalidRtpHeader);
    }
    if has_ext {
        if pkt.len() < len + 4 {
            return Err(SrtpError::InvalidRtpHeader);
        }
        let ext_words = u16::from_be_bytes([pkt[len + 2], pkt[len + 3]]) as usize;
        len += 4 + ext_words * 4;
        if pkt.len() < len {
            return Err(SrtpError::InvalidRtpHeader);
        }
    }
    Ok(len)
}

/// RFC 3711 Appendix A packet index estimation for a 16-bit RTP sequence number.
fn estimate_rtp_index(s_l: u16, roc: u32, seq: u16) -> (u32, u64) {
    let v = if s_l < 32768 {
        if (seq as i32) - (s_l as i32) > 32768 {
            roc.wrapping_sub(1)
        } else {
            roc
        }
    } else if (s_l as i32) - 32768 > (seq as i32) {
        roc.wrapping_add(1)
    } else {
        roc
    };
    let index = ((v as u64) << 16) | (seq as u64);
    (v, index)
}

/// Directional SRTP / SRTCP context (one instance for TX, one for RX).
pub struct SrtpContext {
    mode: SrtpMode,
    keys: Option<DerivedKeys>,
    roc: u32,
    s_l: u16,
    rtp_initialized: bool,
    srtcp_tx_index: u32,
    rtp_replay: ReplayWindow,
    rtcp_replay: ReplayWindow,
}

impl SrtpContext {
    pub fn disabled() -> Self {
        Self {
            mode: SrtpMode::Disabled,
            keys: None,
            roc: 0,
            s_l: 0,
            rtp_initialized: false,
            srtcp_tx_index: 0,
            rtp_replay: ReplayWindow::new(),
            rtcp_replay: ReplayWindow::new(),
        }
    }

    pub fn new(
        mode: SrtpMode,
        master_key: &[u8; MASTER_KEY_LEN],
        master_salt: &[u8; MASTER_SALT_LEN],
    ) -> Self {
        if mode == SrtpMode::Disabled {
            return Self::disabled();
        }
        let keys = DerivedKeys::derive(master_key, master_salt);
        Self {
            mode,
            keys: Some(keys),
            roc: 0,
            s_l: 0,
            rtp_initialized: false,
            srtcp_tx_index: 0,
            rtp_replay: ReplayWindow::new(),
            rtcp_replay: ReplayWindow::new(),
        }
    }

    pub fn from_encoded(mode: SrtpMode, key_str: &str) -> Result<Self, SrtpError> {
        if mode == SrtpMode::Disabled {
            return Ok(Self::disabled());
        }
        let (key, salt) = parse_key_material(key_str)?;
        Ok(Self::new(mode, &key, &salt))
    }

    pub const fn mode(&self) -> SrtpMode {
        self.mode
    }

    /// Protects an outbound RTP packet -> SRTP packet.
    pub fn protect_rtp(&mut self, rtp: &[u8]) -> Result<Vec<u8>, SrtpError> {
        let Some(keys) = &self.keys else {
            return Ok(rtp.to_vec());
        };
        let hdr_len = rtp_header_len(rtp)?;
        let seq = u16::from_be_bytes([rtp[2], rtp[3]]);
        let ssrc = u32::from_be_bytes([rtp[8], rtp[9], rtp[10], rtp[11]]);

        let roc = if !self.rtp_initialized {
            self.rtp_initialized = true;
            self.s_l = seq;
            self.roc = 0;
            0
        } else {
            let (est_roc, _) = estimate_rtp_index(self.s_l, self.roc, seq);
            if est_roc > self.roc || (est_roc == self.roc && seq > self.s_l) {
                self.roc = est_roc;
                self.s_l = seq;
            }
            est_roc
        };

        let packet_index = ((roc as u64) << 16) | (seq as u64);
        let tag_len = self.mode.rtp_tag_len();
        let mut out = Vec::with_capacity(rtp.len() + tag_len);
        out.extend_from_slice(rtp);
        aes_cm_xor(
            &keys.srtp_enc,
            &keys.srtp_salt,
            ssrc,
            packet_index,
            &mut out[hdr_len..],
        );

        if tag_len > 0 {
            let roc_be = roc.to_be_bytes();
            let tag = hmac_sha1_tag(&keys.srtp_auth, &[&out, &roc_be], tag_len);
            out.extend_from_slice(&tag);
        }
        Ok(out)
    }

    /// Unprotects an inbound SRTP packet -> RTP packet, enforcing HMAC and 1024-packet replay window.
    pub fn unprotect_rtp(&mut self, srtp: &[u8]) -> Result<Vec<u8>, SrtpError> {
        let Some(keys) = &self.keys else {
            return Ok(srtp.to_vec());
        };
        let tag_len = self.mode.rtp_tag_len();
        if srtp.len() < 12 + tag_len {
            return Err(SrtpError::PacketTooShort);
        }
        let body_len = srtp.len() - tag_len;
        let body = &srtp[..body_len];
        let hdr_len = rtp_header_len(body)?;
        let seq = u16::from_be_bytes([body[2], body[3]]);
        let ssrc = u32::from_be_bytes([body[8], body[9], body[10], body[11]]);

        let (est_roc, packet_index) = if !self.rtp_initialized {
            (0u32, seq as u64)
        } else {
            estimate_rtp_index(self.s_l, self.roc, seq)
        };

        if !self.rtp_replay.check(packet_index) {
            return Err(SrtpError::ReplayDetected);
        }

        if tag_len > 0 {
            let roc_be = est_roc.to_be_bytes();
            let expected = hmac_sha1_tag(&keys.srtp_auth, &[body, &roc_be], tag_len);
            let received = &srtp[body_len..];
            if !constant_time_eq(&expected, received) {
                return Err(SrtpError::AuthFailed);
            }
        }

        let mut out = body.to_vec();
        aes_cm_xor(
            &keys.srtp_enc,
            &keys.srtp_salt,
            ssrc,
            packet_index,
            &mut out[hdr_len..],
        );

        self.rtp_replay.accept(packet_index);
        if !self.rtp_initialized {
            self.rtp_initialized = true;
            self.roc = est_roc;
            self.s_l = seq;
        } else if est_roc > self.roc || (est_roc == self.roc && seq > self.s_l) {
            self.roc = est_roc;
            self.s_l = seq;
        }

        Ok(out)
    }

    /// Protects an outbound RTCP packet -> SRTCP packet (RFC 3711 Section 3.4).
    pub fn protect_rtcp(&mut self, rtcp: &[u8]) -> Result<Vec<u8>, SrtpError> {
        let Some(keys) = &self.keys else {
            return Ok(rtcp.to_vec());
        };
        if rtcp.len() < 8 {
            return Err(SrtpError::PacketTooShort);
        }
        let ssrc = u32::from_be_bytes([rtcp[4], rtcp[5], rtcp[6], rtcp[7]]);
        let idx = self.srtcp_tx_index;
        if idx >= 0x8000_0000 {
            return Err(SrtpError::IndexOverflow);
        }
        self.srtcp_tx_index = idx.wrapping_add(1);

        let tag_len = self.mode.rtcp_tag_len();
        let mut out = Vec::with_capacity(rtcp.len() + 4 + tag_len);
        out.extend_from_slice(rtcp);
        aes_cm_xor(
            &keys.srtcp_enc,
            &keys.srtcp_salt,
            ssrc,
            idx as u64,
            &mut out[8..],
        );

        let e_and_idx = 0x8000_0000u32 | idx;
        out.extend_from_slice(&e_and_idx.to_be_bytes());

        if tag_len > 0 {
            let tag = hmac_sha1_tag(&keys.srtcp_auth, &[&out], tag_len);
            out.extend_from_slice(&tag);
        }
        Ok(out)
    }

    /// Unprotects an inbound SRTCP packet -> RTCP packet.
    pub fn unprotect_rtcp(&mut self, srtcp: &[u8]) -> Result<Vec<u8>, SrtpError> {
        let Some(keys) = &self.keys else {
            return Ok(srtcp.to_vec());
        };
        let tag_len = self.mode.rtcp_tag_len();
        if srtcp.len() < 8 + 4 + tag_len {
            return Err(SrtpError::PacketTooShort);
        }
        let auth_end = srtcp.len() - tag_len;
        let idx_start = auth_end - 4;
        let e_and_idx = u32::from_be_bytes([
            srtcp[idx_start],
            srtcp[idx_start + 1],
            srtcp[idx_start + 2],
            srtcp[idx_start + 3],
        ]);
        let encrypted = (e_and_idx & 0x8000_0000) != 0;
        let idx = e_and_idx & 0x7FFF_FFFF;

        if !self.rtcp_replay.check(idx as u64) {
            return Err(SrtpError::ReplayDetected);
        }

        if tag_len > 0 {
            let expected = hmac_sha1_tag(&keys.srtcp_auth, &[&srtcp[..auth_end]], tag_len);
            let received = &srtcp[auth_end..];
            if !constant_time_eq(&expected, received) {
                return Err(SrtpError::AuthFailed);
            }
        }

        let mut out = srtcp[..idx_start].to_vec();
        if encrypted {
            let ssrc = u32::from_be_bytes([out[4], out[5], out[6], out[7]]);
            aes_cm_xor(
                &keys.srtcp_enc,
                &keys.srtcp_salt,
                ssrc,
                idx as u64,
                &mut out[8..],
            );
        }
        self.rtcp_replay.accept(idx as u64);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_bytes(s: &str) -> Vec<u8> {
        let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        decode_hex(&clean).unwrap()
    }

    /// RFC 3711 Appendix B.3 Key Derivation Test Vectors.
    #[test]
    fn rfc3711_appendix_b3_key_derivation() {
        let master_key: [u8; 16] = hex_bytes("E1F97A0D3E018BE0D64FA32C06DE4139")
            .try_into()
            .unwrap();
        let master_salt: [u8; 14] = hex_bytes("0EC675AD498AFEEBB6960B3AABE6")
            .try_into()
            .unwrap();

        let keys = DerivedKeys::derive(&master_key, &master_salt);
        assert_eq!(
            keys.srtp_enc.as_slice(),
            hex_bytes("C61E7A93744F39EE10734AFE3FF7A087").as_slice()
        );
        assert_eq!(
            keys.srtp_salt.as_slice(),
            hex_bytes("30CBBC08863D8C85D49DB34A9AE1").as_slice()
        );
        assert_eq!(
            keys.srtp_auth.as_slice(),
            hex_bytes("CEBE321F6FF7716B6FD4AB49AF256A156D38BAA4").as_slice()
        );
    }

    /// RFC 3711 Appendix B.2 AES-CM keystream test vector.
    #[test]
    fn rfc3711_appendix_b2_aes_cm() {
        let key: [u8; 16] = hex_bytes("2B7E151628AED2A6ABF7158809CF4F3C")
            .try_into()
            .unwrap();
        // RFC 3711 B.2 uses IV = F0F1F2F3F4F5F6F7F8F9FAFBFCFD0000 (so salt = first 14 bytes, SSRC=0, idx=0)
        let salt: [u8; 14] = hex_bytes("F0F1F2F3F4F5F6F7F8F9FAFBFCFD")
            .try_into()
            .unwrap();
        let mut buf = [0u8; 48];
        aes_cm_xor(&key, &salt, 0, 0, &mut buf);
        let expected = hex_bytes(
            "E03EAD0935C95E80E166B16DD92B4EB4\
             D23513162B02D0F72A43A2FE4A5F97AB\
             41E95B3BB0A2E8DD477901E4FCA894C0",
        );
        assert_eq!(buf.as_slice(), expected.as_slice());
    }

    #[test]
    fn srtp_modes_roundtrip_and_replay_window() {
        let master_key = [0x42u8; 16];
        let master_salt = [0x24u8; 14];

        for mode in [
            SrtpMode::Disabled,
            SrtpMode::AesCm128HmacSha1_80,
            SrtpMode::AesCm128HmacSha1_32,
            SrtpMode::AesCm128NullAuth,
        ] {
            let mut tx = SrtpContext::new(mode, &master_key, &master_salt);
            let mut rx = SrtpContext::new(mode, &master_key, &master_salt);

            let mut rtp = vec![
                0x80, 113, 0x00, 0x01, 0x00, 0x00, 0x03, 0xC0, 0x12, 0x34, 0x56, 0x78,
            ];
            rtp.extend_from_slice(b"opus-voice-payload-12345");

            let protected = tx.protect_rtp(&rtp).unwrap();
            assert_eq!(protected.len(), rtp.len() + mode.rtp_tag_len());
            if mode != SrtpMode::Disabled {
                assert_ne!(&protected[12..rtp.len()], &rtp[12..]);
            }

            let recovered = rx.unprotect_rtp(&protected).unwrap();
            assert_eq!(recovered, rtp);

            // Replay check (active for all enabled modes)
            if mode != SrtpMode::Disabled {
                assert_eq!(rx.unprotect_rtp(&protected), Err(SrtpError::ReplayDetected));
            }

            // Tamper check for authenticated modes
            if mode.rtp_tag_len() > 0 {
                let mut tampered = protected.clone();
                // Change sequence number so it isn't blocked by replay before auth check
                tampered[3] = 0x02;
                assert_eq!(rx.unprotect_rtp(&tampered), Err(SrtpError::AuthFailed));
            }
        }
    }

    #[test]
    fn srtcp_roundtrip_all_modes() {
        let master_key = [0x11u8; 16];
        let master_salt = [0x22u8; 14];

        for mode in [
            SrtpMode::Disabled,
            SrtpMode::AesCm128HmacSha1_80,
            SrtpMode::AesCm128HmacSha1_32,
            SrtpMode::AesCm128NullAuth,
        ] {
            let mut tx = SrtpContext::new(mode, &master_key, &master_salt);
            let mut rx = SrtpContext::new(mode, &master_key, &master_salt);

            let mut rtcp = vec![0x80, 200, 0x00, 0x06, 0xAA, 0xBB, 0xCC, 0xDD];
            rtcp.extend_from_slice(&[0x01; 20]);

            let protected = tx.protect_rtcp(&rtcp).unwrap();
            if mode == SrtpMode::Disabled {
                assert_eq!(protected, rtcp);
            } else {
                assert_eq!(protected.len(), rtcp.len() + 4 + mode.rtcp_tag_len());
            }

            let recovered = rx.unprotect_rtcp(&protected).unwrap();
            assert_eq!(recovered, rtcp);

            if mode != SrtpMode::Disabled {
                assert_eq!(rx.unprotect_rtcp(&protected), Err(SrtpError::ReplayDetected));
            }
        }
    }

    #[test]
    fn replay_window_1024_boundary() {
        let mut rw = ReplayWindow::new();
        rw.accept(2000);
        // 2000 - 1023 = 977 is inside window
        assert!(rw.check(977));
        rw.accept(977);
        assert!(!rw.check(977));
        // 2000 - 1024 = 976 is outside window
        assert!(!rw.check(976));
        // Duplicate highest is rejected
        assert!(!rw.check(2000));
        // Advancing works
        assert!(rw.check(2001));
        rw.accept(2001);
        assert!(!rw.check(977)); // now delta = 1024 -> outside
    }

    #[test]
    fn parse_key_material_raw_30b_base64_and_hex() {
        // Zalo zrtc_config.srtpKey exact format: 30 raw ASCII bytes passed verbatim
        let raw_ascii = "0123456789abcdefABCDEFGHIJKLMN";
        assert_eq!(raw_ascii.len(), 30);
        let (kr, sr) = parse_key_material(raw_ascii).unwrap();
        assert_eq!(&kr, b"0123456789abcdef");
        assert_eq!(&sr, b"ABCDEFGHIJKLMN");

        let raw = [0xABu8; 30];
        let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
        let (k1, s1) = parse_key_material(&b64).unwrap();
        assert_eq!(k1, [0xABu8; 16]);
        assert_eq!(s1, [0xABu8; 14]);

        let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let (k2, s2) = parse_key_material(&hex).unwrap();
        assert_eq!(k2, k1);
        assert_eq!(s2, s1);
    }
}
