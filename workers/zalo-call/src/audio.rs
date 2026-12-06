//! Windows WASAPI shared-mode audio capture & playback via `cpal`.
//!
//! Converts transparently between the host audio device's native sample rate,
//! channel layout, and sample format (f32 / i16 / u16) and the engine's internal
//! 48 kHz mono `i16` 20 ms frames (960 samples).
//!
//! Includes:
//! - 4-point cubic Hermite (Catmull-Rom) resampler with anti-aliasing low-pass when downsampling
//! - Real-time voice capture DSP: 85 Hz Butterworth HPF, far-end acoustic echo suppressor,
//!   adaptive stationary noise-floor soft expander, speech-gated AGC, and tanh soft-knee limiter
//! - Low-latency playback ring buffer with smooth crossfade drift trim and click-free underrun decay

use crate::codec::{FRAME_SAMPLES_48K, INTERNAL_SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const MAX_CAPTURE_QUEUE_FRAMES: usize = 6; // 120 ms hard cap
const TARGET_PLAYBACK_TRIM_SAMPLES: usize = FRAME_SAMPLES_48K * 3; // 60 ms after drift trim
const MAX_PLAYBACK_BUFFER_SAMPLES: usize = FRAME_SAMPLES_48K * 8; // 160 ms ceiling

/// 2nd-order Direct-Form II Transposed biquad filter.
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn highpass(sample_rate: f32, cutoff_hz: f32) -> Self {
        let w0 = 2.0 * PI * (cutoff_hz / sample_rate.max(1.0)).clamp(0.0001, 0.45);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f32::consts::SQRT_2; // Q = 0.7071 (Butterworth)
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn lowpass(sample_rate: f32, cutoff_hz: f32) -> Self {
        let w0 = 2.0 * PI * (cutoff_hz / sample_rate.max(1.0)).clamp(0.0001, 0.45);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f32::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process_sample(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// 4-point Cubic Hermite (Catmull-Rom) streaming resampler with optional anti-aliasing
/// Butterworth low-pass filter when downsampling.
struct CubicResampler {
    in_rate: f64,
    out_rate: f64,
    pos: f64,
    hist: [f32; 3], // last 3 input samples from previous chunk: [n-3, n-2, n-1]
    primed: bool,
    antialias: Option<Biquad>,
    filtered_scratch: Vec<f32>,
}

impl CubicResampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        let in_r = in_rate.max(1);
        let out_r = out_rate.max(1);
        let antialias = if in_r > out_r + 100 {
            // Cut gently below destination Nyquist (0.44 * out_rate) before downsampling
            Some(Biquad::lowpass(in_r as f32, (out_r as f32) * 0.44))
        } else {
            None
        };
        Self {
            in_rate: in_r as f64,
            out_rate: out_r as f64,
            pos: 0.0,
            hist: [0.0; 3],
            primed: false,
            antialias,
            filtered_scratch: Vec::with_capacity(2048),
        }
    }

    #[inline]
    fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
        let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
        let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let a2 = -0.5 * y0 + 0.5 * y2;
        let a3 = y1;
        ((a0 * t + a1) * t + a2) * t + a3
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if (self.in_rate - self.out_rate).abs() < 0.5 {
            out.extend_from_slice(input);
            let n = input.len();
            self.hist = [
                if n >= 3 { input[n - 3] } else { input[0] },
                if n >= 2 { input[n - 2] } else { input[0] },
                input[n - 1],
            ];
            self.primed = true;
            return;
        }

        let src: &[f32] = if let Some(ref mut lpf) = self.antialias {
            self.filtered_scratch.clear();
            self.filtered_scratch.reserve(input.len());
            for &s in input {
                self.filtered_scratch.push(lpf.process_sample(s));
            }
            &self.filtered_scratch
        } else {
            input
        };

        if !self.primed {
            self.hist = [src[0], src[0], src[0]];
            self.primed = true;
        }

        let len = src.len() as isize;
        let step = self.in_rate / self.out_rate;
        let sample_at = |idx: isize| -> f32 {
            if idx < 0 {
                match idx {
                    -1 => self.hist[2],
                    -2 => self.hist[1],
                    _ => self.hist[0],
                }
            } else if idx >= len {
                src[len as usize - 1]
            } else {
                src[idx as usize]
            }
        };

        let len_f = src.len() as f64;
        while self.pos < len_f {
            let idx = self.pos.floor() as isize;
            let frac = (self.pos - idx as f64) as f32;
            let y0 = sample_at(idx - 1);
            let y1 = sample_at(idx);
            let y2 = sample_at(idx + 1);
            let y3 = sample_at(idx + 2);
            out.push(Self::hermite(y0, y1, y2, y3, frac));
            self.pos += step;
        }
        self.pos -= len_f;

        // Shift last 3 samples into history for seamless chunk boundary continuity
        let n = src.len();
        if n >= 3 {
            self.hist = [src[n - 3], src[n - 2], src[n - 1]];
        } else if n == 2 {
            self.hist = [self.hist[2], src[0], src[1]];
        } else {
            self.hist = [self.hist[1], self.hist[2], src[0]];
        }
    }
}

/// Real-time 48 kHz mono microphone voice processor:
/// 1. 85 Hz Butterworth high-pass filter (removes DC offset, mains hum, fan rumble, plosives)
/// 2. Far-end acoustic echo suppressor (smoothly ducks speaker bleed while allowing double-talk)
/// 3. Adaptive stationary noise-floor soft expander (reduces room/fan hiss without chopping words)
/// 4. Speech-gated AGC (boosts quiet Windows WASAPI mics without pumping noise during silence)
/// 5. Smooth tanh soft-knee limiter (prevents harsh digital clipping)
pub struct VoiceCaptureProcessor {
    hpf: Biquad,
    noise_floor_rms: f32,
    gate_gain: f32,
    agc_gain: f32,
    echo_gain: f32,
    far_env_rms: f32,
}

impl VoiceCaptureProcessor {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            hpf: Biquad::highpass(sample_rate as f32, 85.0),
            noise_floor_rms: 0.004,
            gate_gain: 1.0,
            agc_gain: 1.4,
            echo_gain: 1.0,
            far_env_rms: 0.0,
        }
    }

    /// Processes a single 20 ms 48 kHz mono frame in place and returns output RMS (`0.0..=1.0`).
    /// `far_end_rms` is the current far-end playback RMS envelope (`0.0..=1.0`).
    pub fn process_frame(&mut self, frame: &mut [f32], far_end_rms: f32) -> f32 {
        if frame.is_empty() {
            return 0.0;
        }

        // 1. High-pass filter + measure frame RMS
        let mut sum_sq = 0.0f32;
        for s in frame.iter_mut() {
            let y = self.hpf.process_sample(*s);
            *s = y;
            sum_sq += y * y;
        }
        let rms = (sum_sq / frame.len() as f32).sqrt();

        // 2. Smooth far-end playback envelope with ~160 ms acoustic reverb hang
        if far_end_rms > self.far_env_rms {
            self.far_env_rms = 0.65 * self.far_env_rms + 0.35 * far_end_rms;
        } else {
            self.far_env_rms *= 0.88; // ~160 ms release across 20 ms frames
        }

        // 3. Asymmetric stationary noise-floor estimator (only when far-end is quiet)
        if self.far_env_rms < 0.015 {
            if rms < self.noise_floor_rms {
                // Track downward quickly to find true room floor
                self.noise_floor_rms = 0.85 * self.noise_floor_rms + 0.15 * rms;
            } else if rms < self.noise_floor_rms * 2.5 {
                // Creep upward very slowly during steady fan/ambient noise
                self.noise_floor_rms = 0.992 * self.noise_floor_rms + 0.008 * rms;
            }
            self.noise_floor_rms = self.noise_floor_rms.clamp(0.0008, 0.035);
        }

        // 4. Acoustic echo suppression (duck mic when speaker is active and near-end isn't double-talking)
        let target_echo_gain = if self.far_env_rms > 0.02 {
            // Speaker bleed typically arrives at 0.15x..0.55x of far-end RMS.
            // If near-end speech rises clearly above 0.65 * far_env_rms, open up for double-talk.
            let ratio = rms / self.far_env_rms.max(1e-5);
            if ratio < 0.55 {
                0.14 // ~ -17 dB suppression during far-end speech without near-end talk
            } else if ratio < 0.85 {
                let t = (ratio - 0.55) / 0.30;
                0.14 + 0.86 * t
            } else {
                1.0
            }
        } else {
            1.0
        };
        let echo_alpha = if target_echo_gain < self.echo_gain {
            0.55 // fast attack on echo
        } else {
            0.22 // smooth release (~80ms)
        };
        self.echo_gain += (target_echo_gain - self.echo_gain) * echo_alpha;

        // 5. Adaptive soft noise expander (attenuate stationary hiss up to -18 dB, never hard-cut speech)
        let speech_thresh = (self.noise_floor_rms * 2.3).max(0.0045);
        let target_gate = if rms >= speech_thresh {
            1.0
        } else {
            let ratio = (rms / speech_thresh).clamp(0.0, 1.0);
            // Smooth quadratic knee down to 0.14 (-17 dB) floor
            0.14 + 0.86 * ratio * ratio
        };
        let gate_alpha = if target_gate > self.gate_gain {
            0.70 // very fast attack (<15 ms) so word onsets are crisp
        } else {
            0.16 // gentle ~120 ms release so word tails never chop
        };
        self.gate_gain += (target_gate - self.gate_gain) * gate_alpha;

        // 6. Speech-gated AGC (only update gain during clean near-end speech, target -18 dBFS = 0.125)
        let active_near_speech = rms > speech_thresh * 1.15 && self.echo_gain > 0.7;
        if active_near_speech {
            const TARGET_RMS: f32 = 0.125;
            let desired = (TARGET_RMS / rms.max(1e-4)).clamp(0.35, 6.5);
            let agc_alpha = if desired < self.agc_gain {
                0.35 // fast gain reduction on loud voice
            } else {
                0.08 // gentle gain boost (~250ms) to avoid breathing
            };
            self.agc_gain += (desired - self.agc_gain) * agc_alpha;
        } else if rms * self.agc_gain > 0.35 {
            // Safety clamp if sudden loud impulse arrives
            self.agc_gain *= 0.75;
        }

        let prev_total = self.gate_gain * self.echo_gain * self.agc_gain;
        let total_gain = prev_total.clamp(0.05, 6.5);

        // 7. Apply gain + smooth tanh soft-knee limiter above 0.82 peak (zero hard clipping)
        let mut out_sq = 0.0f32;
        for s in frame.iter_mut() {
            let g = *s * total_gain;
            let limited = soft_limit(g);
            *s = limited;
            out_sq += limited * limited;
        }
        (out_sq / frame.len() as f32).sqrt()
    }
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.82;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let excess = (ax - KNEE) / (1.0 - KNEE);
        let compressed = KNEE + (1.0 - KNEE) * excess.tanh();
        x.signum() * compressed.min(0.995)
    }
}

fn f32_to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn i16_to_f32(s: i16) -> f32 {
    (s as f32) / 32768.0
}

fn u16_to_f32(s: u16) -> f32 {
    ((s as f32) - 32768.0) / 32768.0
}

fn f32_to_u16(s: f32) -> u16 {
    (((s.clamp(-1.0, 1.0) * 32767.0).round() as i32) + 32768).clamp(0, 65535) as u16
}

/// Active WASAPI audio capture + playback subsystem.
pub struct AudioEngine {
    _capture_stream: Option<Stream>,
    _playback_stream: Option<Stream>,
    capture_rx: Receiver<Vec<i16>>,
    playback_queue: Arc<Mutex<VecDeque<f32>>>,
    far_end_rms_bits: Arc<AtomicU32>,
    mic_rms_x1000: Arc<AtomicU32>,
    playback_underruns: Arc<AtomicU64>,
    pub capture_sample_rate: u32,
    pub playback_sample_rate: u32,
    pub capture_active: bool,
    pub playback_active: bool,
}

impl AudioEngine {
    /// Opens default WASAPI capture & playback streams. If a device is unavailable
    /// (e.g. headless machine or no microphone), logs no secrets and degrades gracefully
    /// so the session can still run receive-only or in degraded mode.
    pub fn start(muted: Arc<AtomicBool>) -> Self {
        let host = cpal::default_host();
        let (cap_tx, cap_rx) = bounded::<Vec<i16>>(MAX_CAPTURE_QUEUE_FRAMES);
        let playback_queue = Arc::new(Mutex::new(VecDeque::<f32>::with_capacity(
            MAX_PLAYBACK_BUFFER_SAMPLES,
        )));
        let far_end_rms_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let mic_rms_x1000 = Arc::new(AtomicU32::new(0));
        let playback_underruns = Arc::new(AtomicU64::new(0));

        let capture_res = build_capture_stream(
            &host,
            cap_tx,
            Arc::clone(&muted),
            Arc::clone(&far_end_rms_bits),
            Arc::clone(&mic_rms_x1000),
        );
        let (capture_stream, capture_sample_rate) = match capture_res {
            Ok((s, rate)) => (Some(s), rate),
            Err(_) => (None, 0),
        };

        let playback_res = build_playback_stream(
            &host,
            Arc::clone(&playback_queue),
            Arc::clone(&far_end_rms_bits),
            Arc::clone(&playback_underruns),
        );
        let (playback_stream, playback_sample_rate) = match playback_res {
            Ok((s, rate)) => (Some(s), rate),
            Err(_) => (None, 0),
        };

        let capture_active = capture_stream
            .as_ref()
            .is_some_and(|s| s.play().is_ok());
        let playback_active = playback_stream
            .as_ref()
            .is_some_and(|s| s.play().is_ok());

        Self {
            _capture_stream: if capture_active { capture_stream } else { None },
            _playback_stream: if playback_active { playback_stream } else { None },
            capture_rx: cap_rx,
            playback_queue,
            far_end_rms_bits,
            mic_rms_x1000,
            playback_underruns,
            capture_sample_rate: if capture_active { capture_sample_rate } else { 0 },
            playback_sample_rate: if playback_active { playback_sample_rate } else { 0 },
            capture_active,
            playback_active,
        }
    }

    /// Creates a headless audio engine (no OS devices opened) for unit tests.
    #[cfg(test)]
    pub fn headless(_muted: Arc<AtomicBool>) -> Self {
        let (_cap_tx, cap_rx) = bounded::<Vec<i16>>(4);
        Self {
            _capture_stream: None,
            _playback_stream: None,
            capture_rx: cap_rx,
            playback_queue: Arc::new(Mutex::new(VecDeque::new())),
            far_end_rms_bits: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            mic_rms_x1000: Arc::new(AtomicU32::new(0)),
            playback_underruns: Arc::new(AtomicU64::new(0)),
            capture_sample_rate: 0,
            playback_sample_rate: 0,
            capture_active: false,
            playback_active: false,
        }
    }

    /// Non-blocking pop of one captured 20 ms 48 kHz mono `i16` frame.
    pub fn try_recv_capture(&self) -> Option<Vec<i16>> {
        self.capture_rx.try_recv().ok()
    }

    /// Number of queued capture frames waiting to be transmitted.
    pub fn capture_backlog(&self) -> usize {
        self.capture_rx.len()
    }

    /// Last processed microphone RMS scaled by 1000 (`0..=1000`).
    pub fn mic_rms_x1000(&self) -> u32 {
        self.mic_rms_x1000.load(Ordering::Relaxed)
    }

    /// Cumulative playback underrun callback count (diagnostic).
    pub fn playback_underruns(&self) -> u64 {
        self.playback_underruns.load(Ordering::Relaxed)
    }

    /// Pushes decoded 48 kHz mono `i16` samples into the playback ring buffer with
    /// smooth crossfade drift trimming if latency exceeds 160 ms.
    pub fn push_playback(&self, pcm_48k: &[i16]) {
        if pcm_48k.is_empty() {
            return;
        }
        // Update far-end RMS envelope for acoustic echo suppression immediately on arrival
        let mut sq = 0.0f32;
        for &s in pcm_48k {
            let f = i16_to_f32(s);
            sq += f * f;
        }
        let rms = (sq / pcm_48k.len() as f32).sqrt();
        let prev = f32::from_bits(self.far_end_rms_bits.load(Ordering::Relaxed));
        let next = if rms > prev {
            0.5 * prev + 0.5 * rms
        } else {
            0.75 * prev + 0.25 * rms
        };
        self.far_end_rms_bits.store(next.to_bits(), Ordering::Relaxed);

        if let Ok(mut q) = self.playback_queue.lock() {
            for &s in pcm_48k {
                q.push_back(i16_to_f32(s));
            }
            if q.len() > MAX_PLAYBACK_BUFFER_SAMPLES {
                let drop_n = q.len().saturating_sub(TARGET_PLAYBACK_TRIM_SAMPLES);
                let fade = 64usize.min(drop_n).min(q.len().saturating_sub(drop_n));
                if fade > 0 {
                    // Crossfade head samples into post-drop boundary so drift trimming is inaudible
                    let mut head = [0.0f32; 64];
                    for (i, slot) in head.iter_mut().take(fade).enumerate() {
                        *slot = q[i];
                    }
                    q.drain(..drop_n);
                    for (i, &old_s) in head.iter().take(fade).enumerate() {
                        let t = (i as f32 + 1.0) / (fade as f32 + 1.0);
                        q[i] = old_s * (1.0 - t) + q[i] * t;
                    }
                } else {
                    q.drain(..drop_n);
                }
            }
        }
    }
}

fn build_capture_stream(
    host: &cpal::Host,
    tx: Sender<Vec<i16>>,
    muted: Arc<AtomicBool>,
    far_end_rms_bits: Arc<AtomicU32>,
    mic_rms_x1000: Arc<AtomicU32>,
) -> Result<(Stream, u32), String> {
    let device = host
        .default_input_device()
        .ok_or_else(|| "no default input device".to_string())?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("default input config error: {e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let channels = config.channels.max(1) as usize;
    let in_rate = config.sample_rate;

    let mut resampler = CubicResampler::new(in_rate, INTERNAL_SAMPLE_RATE);
    let mut dsp = VoiceCaptureProcessor::new(INTERNAL_SAMPLE_RATE);
    let mut mono_buf = Vec::<f32>::with_capacity(2048);
    let mut resampled = Vec::<f32>::with_capacity(2048);
    let mut frame_acc = Vec::<f32>::with_capacity(FRAME_SAMPLES_48K * 2);

    let mut handle_mono = move |mono: &[f32]| {
        resampled.clear();
        resampler.process(mono, &mut resampled);
        frame_acc.extend_from_slice(&resampled);

        let is_muted = muted.load(Ordering::Relaxed);
        while frame_acc.len() >= FRAME_SAMPLES_48K {
            let mut f32_frame: Vec<f32> = frame_acc.drain(..FRAME_SAMPLES_48K).collect();
            let pcm_i16 = if is_muted {
                mic_rms_x1000.store(0, Ordering::Relaxed);
                vec![0i16; FRAME_SAMPLES_48K]
            } else {
                let far_rms = f32::from_bits(far_end_rms_bits.load(Ordering::Relaxed));
                let out_rms = dsp.process_frame(&mut f32_frame, far_rms);
                mic_rms_x1000.store((out_rms * 1000.0).min(1000.0) as u32, Ordering::Relaxed);
                f32_frame.iter().map(|&s| f32_to_i16(s)).collect()
            };
            let _ = tx.try_send(pcm_i16);
        }
    };

    let err_fn = |_err| {};
    let stream = match sample_format {
        SampleFormat::F32 => device
            .build_input_stream(
                config,
                move |data: &[f32], _| {
                    mono_buf.clear();
                    for frame in data.chunks(channels) {
                        let sum: f32 = frame.iter().copied().sum();
                        mono_buf.push(sum / frame.len() as f32);
                    }
                    handle_mono(&mono_buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build f32 input stream: {e}"))?,
        SampleFormat::I16 => device
            .build_input_stream(
                config,
                move |data: &[i16], _| {
                    mono_buf.clear();
                    for frame in data.chunks(channels) {
                        let sum: f32 = frame.iter().map(|&s| i16_to_f32(s)).sum();
                        mono_buf.push(sum / frame.len() as f32);
                    }
                    handle_mono(&mono_buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build i16 input stream: {e}"))?,
        SampleFormat::U16 => device
            .build_input_stream(
                config,
                move |data: &[u16], _| {
                    mono_buf.clear();
                    for frame in data.chunks(channels) {
                        let sum: f32 = frame.iter().map(|&s| u16_to_f32(s)).sum();
                        mono_buf.push(sum / frame.len() as f32);
                    }
                    handle_mono(&mono_buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build u16 input stream: {e}"))?,
        other => return Err(format!("unsupported capture sample format: {other:?}")),
    };
    Ok((stream, in_rate))
}

fn build_playback_stream(
    host: &cpal::Host,
    queue: Arc<Mutex<VecDeque<f32>>>,
    far_end_rms_bits: Arc<AtomicU32>,
    underruns: Arc<AtomicU64>,
) -> Result<(Stream, u32), String> {
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default output device".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("default output config error: {e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let channels = config.channels.max(1) as usize;
    let out_rate = config.sample_rate;

    let mut resampler = CubicResampler::new(INTERNAL_SAMPLE_RATE, out_rate);
    let mut in_chunk = Vec::<f32>::with_capacity(2048);
    let mut resampled_scratch = Vec::<f32>::with_capacity(2048);
    let mut out_mono = VecDeque::<f32>::with_capacity(4096);
    let mut last_sample = 0.0f32;
    let mut ever_played = false;

    let mut fill_mono = move |needed: usize, produced: &mut Vec<f32>| {
        if out_mono.len() < needed {
            let deficit = needed - out_mono.len();
            let src_needed =
                ((deficit as f64) * (INTERNAL_SAMPLE_RATE as f64 / out_rate.max(1) as f64)).ceil()
                    as usize
                    + 8;
            in_chunk.clear();
            if let Ok(mut q) = queue.lock() {
                let take = q.len().min(src_needed);
                for _ in 0..take {
                    if let Some(s) = q.pop_front() {
                        in_chunk.push(s);
                    }
                }
            }
            if !in_chunk.is_empty() {
                resampled_scratch.clear();
                resampler.process(&in_chunk, &mut resampled_scratch);
                out_mono.extend(resampled_scratch.iter().copied());
            }
        }
        produced.clear();
        let mut had_underrun = false;
        let mut sq = 0.0f32;
        for _ in 0..needed {
            let s = if let Some(v) = out_mono.pop_front() {
                ever_played = true;
                last_sample = v;
                v
            } else {
                if ever_played {
                    had_underrun = true;
                }
                // Smooth exponential decay instead of hard 0.0 step prevents audible clicks/pops
                last_sample *= 0.96;
                if last_sample.abs() < 1e-5 {
                    last_sample = 0.0;
                }
                last_sample
            };
            sq += s * s;
            produced.push(s);
        }
        if had_underrun {
            underruns.fetch_add(1, Ordering::Relaxed);
        }
        if needed > 0 && out_mono.is_empty() && !had_underrun {
            let rms = (sq / needed as f32).sqrt();
            if rms < 0.001 {
                far_end_rms_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
            }
        }
    };

    let err_fn = |_err| {};
    let mut mono_scratch = Vec::<f32>::with_capacity(2048);
    let stream = match sample_format {
        SampleFormat::F32 => device
            .build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    let frames = data.len() / channels;
                    fill_mono(frames, &mut mono_scratch);
                    for (frame, &s) in data.chunks_mut(channels).zip(mono_scratch.iter()) {
                        for ch in frame {
                            *ch = s;
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build f32 output stream: {e}"))?,
        SampleFormat::I16 => device
            .build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    let frames = data.len() / channels;
                    fill_mono(frames, &mut mono_scratch);
                    for (frame, &s) in data.chunks_mut(channels).zip(mono_scratch.iter()) {
                        let sample = f32_to_i16(s);
                        for ch in frame {
                            *ch = sample;
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build i16 output stream: {e}"))?,
        SampleFormat::U16 => device
            .build_output_stream(
                config,
                move |data: &mut [u16], _| {
                    let frames = data.len() / channels;
                    fill_mono(frames, &mut mono_scratch);
                    for (frame, &s) in data.chunks_mut(channels).zip(mono_scratch.iter()) {
                        let sample = f32_to_u16(s);
                        for ch in frame {
                            *ch = sample;
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build u16 output stream: {e}"))?,
        other => return Err(format!("unsupported playback sample format: {other:?}")),
    };
    Ok((stream, out_rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_preserves_length_ratio() {
        let mut r = CubicResampler::new(44_100, 48_000);
        let input = vec![0.5f32; 441];
        let mut out = Vec::new();
        r.process(&input, &mut out);
        assert!((out.len() as isize - 480).abs() <= 2);
        assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-3));
    }

    #[test]
    fn cubic_resampler_downsamples_96k_to_48k_smoothly() {
        let mut r = CubicResampler::new(96_000, 48_000);
        let input: Vec<f32> = (0..1920)
            .map(|i| (2.0 * PI * 1000.0 * i as f32 / 96_000.0).sin() * 0.5)
            .collect();
        let mut out = Vec::new();
        r.process(&input, &mut out);
        assert!((out.len() as isize - 960).abs() <= 2);
        let peak = out.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak > 0.42 && peak < 0.56, "unexpected peak: {peak}");
    }

    #[test]
    fn voice_dsp_removes_dc_boosts_quiet_speech_suppresses_echo_and_soft_limits() {
        let mut dsp = VoiceCaptureProcessor::new(48_000);

        // 1. Pure DC + low-frequency rumble should be attenuated by 85 Hz HPF
        let mut dc_rms = 1.0f32;
        for _ in 0..15 {
            let mut dc = vec![0.4f32; FRAME_SAMPLES_48K];
            dc_rms = dsp.process_frame(&mut dc, 0.0);
        }
        assert!(dc_rms < 0.02, "DC offset should be stripped, got rms={dc_rms}");

        // 2. Quiet speech (400 Hz tone at 0.025 peak) should be boosted by AGC toward target RMS
        let mut speech_rms = 0.0f32;
        for _ in 0..30 {
            let mut tone: Vec<f32> = (0..FRAME_SAMPLES_48K)
                .map(|i| (2.0 * PI * 400.0 * i as f32 / 48_000.0).sin() * 0.025)
                .collect();
            speech_rms = dsp.process_frame(&mut tone, 0.0);
        }
        assert!(
            speech_rms > 0.06,
            "quiet speech should be boosted cleanly, got rms={speech_rms}"
        );

        // 3. Far-end echo bleed (mic RMS < 0.5 * far_end_rms) should be ducked significantly
        let mut echo_rms = 1.0f32;
        for _ in 0..10 {
            let mut bleed: Vec<f32> = (0..FRAME_SAMPLES_48K)
                .map(|i| (2.0 * PI * 500.0 * i as f32 / 48_000.0).sin() * 0.04)
                .collect();
            echo_rms = dsp.process_frame(&mut bleed, 0.25);
        }
        assert!(
            echo_rms < speech_rms * 0.5,
            "speaker echo bleed should be ducked: echo_rms={echo_rms}, speech_rms={speech_rms}"
        );

        // 4. Loud peak must be soft-limited strictly below 1.0 without wrap/NaN
        let mut loud: Vec<f32> = (0..FRAME_SAMPLES_48K)
            .map(|i| (2.0 * PI * 440.0 * i as f32 / 48_000.0).sin() * 2.5)
            .collect();
        let _ = dsp.process_frame(&mut loud, 0.0);
        assert!(loud.iter().all(|s| s.is_finite() && s.abs() < 1.0));
    }
}
