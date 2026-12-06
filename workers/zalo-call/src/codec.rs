//! Audio codec layer:
//! - Opus 48kHz mono (`PT = 113` by default, 20ms = 960 samples) via pure-Rust `opus-pure` (RFC 6716)
//! - G.711 PCMU (`PT = 0`, 8kHz mono, 20ms = 160 samples) with 48kHz <-> 8kHz conversion
//! - G.711 PCMA (`PT = 8`, 8kHz mono, 20ms = 160 samples) with 48kHz <-> 8kHz conversion

use opus_pure::{Application, Bandwidth, MAX_PACKET_BYTES, OpusDecoder, OpusEncoder, Signal};
use std::fmt;

pub const INTERNAL_SAMPLE_RATE: u32 = 48_000;
pub const FRAME_SAMPLES_48K: usize = 960; // 20 ms at 48 kHz
pub const FRAME_SAMPLES_8K: usize = 160; // 20 ms at 8 kHz

pub const PT_PCMU: u8 = 0;
pub const PT_PCMA: u8 = 8;
pub const PT_OPUS_ZALO: u8 = 113;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecKind {
    Opus,
    Pcmu,
    Pcma,
}

impl CodecKind {
    /// Parses a codec specifier string flexibly:
    /// - Zalo's exact JSON array format: `[{"name":"opus/48000/1","payload":113,"frmPtime":20,"dynamicFptime":0}]`
    /// - Simple strings: `"opus"`, `"opus/48000"`, `"opus/16000/1"`, `"pcmu"`, `"pcma"`
    pub fn parse(spec: &str, payload_type_override: Option<u8>) -> (Self, u8) {
        let trimmed = spec.trim();
        if trimmed.starts_with('[') || trimmed.starts_with('{') {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                let first = if let Some(arr) = val.as_array() {
                    arr.first()
                } else {
                    Some(&val)
                };
                if let Some(obj) = first.and_then(|v| v.as_object()) {
                    let name = obj
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("opus/48000/1");
                    let json_pt = obj
                        .get("payload")
                        .and_then(|v| v.as_u64())
                        .and_then(|p| u8::try_from(p).ok());
                    return Self::parse_plain(name, payload_type_override.or(json_pt));
                }
            }
        }
        Self::parse_plain(trimmed, payload_type_override)
    }

    fn parse_plain(spec: &str, payload_type_override: Option<u8>) -> (Self, u8) {
        let lower = spec.trim().to_ascii_lowercase();
        let kind = if lower.contains("pcmu") || lower == "0" || lower == "ulaw" || lower == "g711u" {
            Self::Pcmu
        } else if lower.contains("pcma") || lower == "8" || lower == "alaw" || lower == "g711a" {
            Self::Pcma
        } else if lower.contains("opus") || lower.is_empty() {
            Self::Opus
        } else if let Some(pt) = payload_type_override {
            match pt {
                PT_PCMU => Self::Pcmu,
                PT_PCMA => Self::Pcma,
                _ => Self::Opus,
            }
        } else {
            Self::Opus
        };

        let pt = payload_type_override.unwrap_or_else(|| match kind {
            Self::Opus => {
                if let Some(p) = extract_opus_pt(&lower) {
                    p
                } else if lower.contains("16000") {
                    112
                } else {
                    PT_OPUS_ZALO
                }
            }
            Self::Pcmu => PT_PCMU,
            Self::Pcma => PT_PCMA,
        });
        (kind, pt)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::Pcmu => "pcmu",
            Self::Pcma => "pcma",
        }
    }

    /// RTP timestamp increment per 20ms frame.
    pub const fn rtp_timestamp_step(self) -> u32 {
        match self {
            Self::Opus => FRAME_SAMPLES_48K as u32, // 48kHz RTP clock -> 960
            Self::Pcmu | Self::Pcma => FRAME_SAMPLES_8K as u32, // 8kHz RTP clock -> 160
        }
    }
}

fn extract_opus_pt(lower: &str) -> Option<u8> {
    // Handle patterns like "opus/48000:113", "113:opus/48000", "opus;pt=113", etc.
    for token in lower.split(|c: char| !c.is_ascii_digit()) {
        if let Ok(v) = token.parse::<u8>() {
            if (96..=127).contains(&v) {
                return Some(v);
            }
        }
    }
    None
}

#[derive(Debug)]
pub enum CodecError {
    Init(String),
    Encode(String),
    Decode(String),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Init(s) => write!(f, "codec init failed: {s}"),
            Self::Encode(s) => write!(f, "codec encode failed: {s}"),
            Self::Decode(s) => write!(f, "codec decode failed: {s}"),
        }
    }
}

impl std::error::Error for CodecError {}

pub struct AudioCodec {
    kind: CodecKind,
    payload_type: u8,
    opus_enc: Option<OpusEncoder>,
    opus_dec: Option<OpusDecoder>,
}

impl AudioCodec {
    pub fn new(kind: CodecKind, payload_type: u8) -> Result<Self, CodecError> {
        let (opus_enc, opus_dec) = match kind {
            CodecKind::Opus => {
                let mut enc = OpusEncoder::new(INTERNAL_SAMPLE_RATE as i32, 1, Application::Voip)
                    .map_err(|e| CodecError::Init(format!("{e:?}")))?;
                enc.bitrate_bps = 64_000;
                enc.complexity = 10;
                enc.max_bandwidth = Bandwidth::Fullband;
                enc.signal_type = Some(Signal::Voice);
                enc.use_inband_fec = true;
                enc.packet_loss_perc = 3;
                let dec = OpusDecoder::new(INTERNAL_SAMPLE_RATE as i32, 1)
                    .map_err(|e| CodecError::Init(format!("{e:?}")))?;
                (Some(enc), Some(dec))
            }
            CodecKind::Pcmu | CodecKind::Pcma => (None, None),
        };
        Ok(Self {
            kind,
            payload_type,
            opus_enc,
            opus_dec,
        })
    }

    pub const fn kind(&self) -> CodecKind {
        self.kind
    }

    pub const fn payload_type(&self) -> u8 {
        self.payload_type
    }

    pub const fn rtp_timestamp_step(&self) -> u32 {
        self.kind.rtp_timestamp_step()
    }

    /// Encodes one 20ms frame (960 samples at 48kHz mono `i16`) into an RTP payload.
    pub fn encode_frame(&mut self, pcm_48k: &[i16]) -> Result<Vec<u8>, CodecError> {
        if pcm_48k.len() != FRAME_SAMPLES_48K {
            return Err(CodecError::Encode(format!(
                "expected {FRAME_SAMPLES_48K} samples, got {}",
                pcm_48k.len()
            )));
        }
        match self.kind {
            CodecKind::Opus => {
                let enc = self
                    .opus_enc
                    .as_mut()
                    .ok_or_else(|| CodecError::Encode("opus encoder missing".into()))?;
                let mut out = vec![0u8; MAX_PACKET_BYTES.min(1200)];
                let n = enc
                    .encode_s16(pcm_48k, FRAME_SAMPLES_48K, &mut out)
                    .map_err(|e| CodecError::Encode(format!("{e:?}")))?;
                out.truncate(n);
                Ok(out)
            }
            CodecKind::Pcmu => {
                let mut out = Vec::with_capacity(FRAME_SAMPLES_8K);
                for chunk in pcm_48k.chunks_exact(6) {
                    let avg = (chunk.iter().map(|&s| s as i32).sum::<i32>() / 6) as i16;
                    out.push(linear_to_ulaw(avg));
                }
                Ok(out)
            }
            CodecKind::Pcma => {
                let mut out = Vec::with_capacity(FRAME_SAMPLES_8K);
                for chunk in pcm_48k.chunks_exact(6) {
                    let avg = (chunk.iter().map(|&s| s as i32).sum::<i32>() / 6) as i16;
                    out.push(linear_to_alaw(avg));
                }
                Ok(out)
            }
        }
    }

    /// Recovers a single lost Opus frame from the following packet's in-band FEC data.
    /// Falls back to standard PLC if the codec is not Opus or FEC recovery fails.
    pub fn decode_fec_frame(
        &mut self,
        next_payload: &[u8],
        incoming_pt: Option<u8>,
    ) -> Result<Vec<i16>, CodecError> {
        let effective_kind = match incoming_pt {
            Some(PT_PCMU) => CodecKind::Pcmu,
            Some(PT_PCMA) => CodecKind::Pcma,
            _ => self.kind,
        };
        if effective_kind == CodecKind::Opus && !next_payload.is_empty() {
            if self.opus_dec.is_none() {
                self.opus_dec = Some(
                    OpusDecoder::new(INTERNAL_SAMPLE_RATE as i32, 1)
                        .map_err(|e| CodecError::Init(format!("{e:?}")))?,
                );
            }
            let dec = self.opus_dec.as_mut().unwrap();
            let mut pcm = vec![0i16; FRAME_SAMPLES_48K];
            if let Ok(n) = dec.decode_fec_s16(next_payload, FRAME_SAMPLES_48K, &mut pcm) {
                if n > 0 {
                    pcm.truncate(n);
                    return Ok(pcm);
                }
            }
        }
        self.decode_frame(None, incoming_pt)
    }

    /// Decodes an RTP payload (or performs PLC when `payload` is `None`) into 48kHz mono `i16` PCM.
    pub fn decode_frame(&mut self, payload: Option<&[u8]>, incoming_pt: Option<u8>) -> Result<Vec<i16>, CodecError> {
        let effective_kind = match incoming_pt {
            Some(PT_PCMU) => CodecKind::Pcmu,
            Some(PT_PCMA) => CodecKind::Pcma,
            _ => self.kind,
        };

        match effective_kind {
            CodecKind::Opus => {
                if self.opus_dec.is_none() {
                    self.opus_dec = Some(
                        OpusDecoder::new(INTERNAL_SAMPLE_RATE as i32, 1)
                            .map_err(|e| CodecError::Init(format!("{e:?}")))?,
                    );
                }
                let dec = self.opus_dec.as_mut().unwrap();
                // Max Opus frame at 48kHz is 120ms = 5760 samples
                let mut pcm = vec![0i16; 5760];
                let decoded_samples = match payload {
                    Some(pkt) if !pkt.is_empty() => dec
                        .decode_s16(pkt, 5760, &mut pcm)
                        .map_err(|e| CodecError::Decode(format!("{e:?}")))?,
                    _ => {
                        pcm.truncate(FRAME_SAMPLES_48K);
                        dec.decode_s16(&[], FRAME_SAMPLES_48K, &mut pcm)
                            .map_err(|e| CodecError::Decode(format!("{e:?}")))?
                    }
                };
                pcm.truncate(decoded_samples);
                Ok(pcm)
            }
            CodecKind::Pcmu => {
                let Some(pkt) = payload else {
                    return Ok(vec![0i16; FRAME_SAMPLES_48K]);
                };
                Ok(upsample_8k_to_48k(pkt.iter().map(|&b| ulaw_to_linear(b))))
            }
            CodecKind::Pcma => {
                let Some(pkt) = payload else {
                    return Ok(vec![0i16; FRAME_SAMPLES_48K]);
                };
                Ok(upsample_8k_to_48k(pkt.iter().map(|&b| alaw_to_linear(b))))
            }
        }
    }
}

fn upsample_8k_to_48k<I: IntoIterator<Item = i16>>(samples: I) -> Vec<i16> {
    let src: Vec<i16> = samples.into_iter().collect();
    if src.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(src.len() * 6);
    for i in 0..src.len() {
        let a = src[i] as i32;
        let b = src.get(i + 1).copied().unwrap_or(src[i]) as i32;
        for step in 0..6 {
            let val = a + ((b - a) * step) / 6;
            out.push(val.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
        }
    }
    out
}

/// ITU-T G.711 u-law compression (16-bit signed linear -> 8-bit PCMU).
pub fn linear_to_ulaw(sample: i16) -> u8 {
    const BIAS: i32 = 0x84;
    const CLIP: i32 = 32635;

    let mut pcm = sample as i32;
    let sign = if pcm < 0 {
        pcm = -pcm;
        0x80u8
    } else {
        0x00u8
    };
    if pcm > CLIP {
        pcm = CLIP;
    }
    pcm += BIAS;

    let mut exponent = 7u8;
    let mut mask = 0x4000;
    while exponent > 0 && (pcm & mask) == 0 {
        exponent -= 1;
        mask >>= 1;
    }
    let mantissa = ((pcm >> (exponent + 3)) & 0x0F) as u8;
    !(sign | (exponent << 4) | mantissa)
}

/// ITU-T G.711 u-law expansion (8-bit PCMU -> 16-bit signed linear).
pub fn ulaw_to_linear(ulaw: u8) -> i16 {
    let u = !ulaw;
    let sign = (u & 0x80) != 0;
    let exponent = ((u >> 4) & 0x07) as i32;
    let mantissa = (u & 0x0F) as i32;
    let mut t = ((mantissa << 3) + 0x84) << exponent;
    t -= 0x84;
    if sign { -(t as i16) } else { t as i16 }
}

/// ITU-T G.711 A-law compression (16-bit signed linear -> 8-bit PCMA).
pub fn linear_to_alaw(sample: i16) -> u8 {
    let mut pcm = sample as i32;
    let sign = if pcm < 0 {
        pcm = (-pcm).saturating_sub(1);
        0x00u8
    } else {
        0x80u8
    };
    if pcm > 32767 {
        pcm = 32767;
    }
    let comp = if pcm >= 256 {
        let mut exponent = 7u8;
        let mut mask = 0x4000;
        while exponent > 1 && (pcm & mask) == 0 {
            exponent -= 1;
            mask >>= 1;
        }
        let mantissa = ((pcm >> (exponent + 3)) & 0x0F) as u8;
        (exponent << 4) | mantissa
    } else {
        (pcm >> 4) as u8
    };
    (sign | comp) ^ 0x55
}

/// ITU-T G.711 A-law expansion (8-bit PCMA -> 16-bit signed linear).
pub fn alaw_to_linear(alaw: u8) -> i16 {
    let a = alaw ^ 0x55;
    let sign = (a & 0x80) != 0;
    let exponent = ((a >> 4) & 0x07) as i32;
    let mantissa = (a & 0x0F) as i32;
    let t = if exponent == 0 {
        (mantissa << 4) + 8
    } else {
        ((mantissa << 4) + 0x108) << (exponent - 1)
    };
    if sign { t as i16 } else { -(t as i16) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_encode_decode_and_plc_roundtrip() {
        let mut codec = AudioCodec::new(CodecKind::Opus, PT_OPUS_ZALO).unwrap();
        // 440Hz sine wave, 20ms @ 48kHz
        let pcm: Vec<i16> = (0..FRAME_SAMPLES_48K)
            .map(|i| {
                let t = i as f32 / INTERNAL_SAMPLE_RATE as f32;
                (f32::sin(2.0 * std::f32::consts::PI * 440.0 * t) * 12000.0) as i16
            })
            .collect();

        let encoded = codec.encode_frame(&pcm).unwrap();
        assert!(!encoded.is_empty());
        assert!(encoded.len() < 400);

        let decoded = codec.decode_frame(Some(&encoded), Some(PT_OPUS_ZALO)).unwrap();
        assert_eq!(decoded.len(), FRAME_SAMPLES_48K);

        let plc = codec.decode_frame(None, Some(PT_OPUS_ZALO)).unwrap();
        assert_eq!(plc.len(), FRAME_SAMPLES_48K);
    }

    #[test]
    fn g711_pcmu_and_pcma_roundtrip() {
        for sample in [-16000i16, -2000, -100, 0, 100, 2000, 16000] {
            let u = ulaw_to_linear(linear_to_ulaw(sample));
            assert!((u as i32 - sample as i32).abs() <= 600);
            let a = alaw_to_linear(linear_to_alaw(sample));
            assert!((a as i32 - sample as i32).abs() <= 600);
        }

        let pcm = vec![1000i16; FRAME_SAMPLES_48K];
        let mut pcmu = AudioCodec::new(CodecKind::Pcmu, PT_PCMU).unwrap();
        let enc = pcmu.encode_frame(&pcm).unwrap();
        assert_eq!(enc.len(), FRAME_SAMPLES_8K);
        let dec = pcmu.decode_frame(Some(&enc), Some(PT_PCMU)).unwrap();
        assert_eq!(dec.len(), FRAME_SAMPLES_48K);
    }

    #[test]
    fn codec_spec_parsing() {
        assert_eq!(CodecKind::parse("opus", None), (CodecKind::Opus, 113));
        assert_eq!(CodecKind::parse("opus/48000", None), (CodecKind::Opus, 113));
        assert_eq!(CodecKind::parse("opus/16000/1", None), (CodecKind::Opus, 112));
        assert_eq!(CodecKind::parse("opus/48000:111", None), (CodecKind::Opus, 111));
        assert_eq!(
            CodecKind::parse(
                r#"[{"name":"opus/48000/1","payload":113,"frmPtime":20,"dynamicFptime":0}]"#,
                None
            ),
            (CodecKind::Opus, 113)
        );
        assert_eq!(
            CodecKind::parse(
                r#"[{"name":"opus/16000/1","payload":112,"frmPtime":20,"dynamicFptime":0}]"#,
                None
            ),
            (CodecKind::Opus, 112)
        );
        assert_eq!(CodecKind::parse("pcmu", None), (CodecKind::Pcmu, 0));
        assert_eq!(CodecKind::parse("pcma", None), (CodecKind::Pcma, 8));
    }
}
