use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;

use crate::fft::{build_transition_window, MdctEngine};
use crate::psycho::PsychoModel;
use crate::rans::{rans_decode, rans_encode};
use crate::wav::WavData;

const HOP_SIZE: usize = 1024;
const SUPERBLOCK_FRAMES: usize = 64;
const SHORT_M: usize = 256;
const SHORT_PAD: usize = (HOP_SIZE - SHORT_M) / 2; // 384

const BLOCK_LONG: u8 = 0;
const BLOCK_SHORT: u8 = 1;
const BLOCK_LONG_START: u8 = 2;
const BLOCK_LONG_STOP: u8 = 3;
const BLOCK_LONG_BRIDGE: u8 = 4;

#[derive(Clone, Copy)]
struct FrameDesc {
    start: usize,
    m: usize,
    block_type: u8,
    transient: bool,
}

pub fn transient_energy(padded: &[Vec<f32>], pos: usize, prev: &mut f32) -> bool {
    let len = padded[0].len();
    let start = (pos + SHORT_PAD).min(len);
    let end = (start + HOP_SIZE).min(len);
    if end <= start {
        return false;
    }

    // Analyze 4 sub-frames of SHORT_M (256) samples using high-pass (first-difference) energy
    // so sharp percussive attacks (hi-hats, snares, plucks) over sustained bass/pads trigger
    // short blocks cleanly without false-triggering on slow chord swells.
    let mut prev_sub = *prev;
    let mut is_transient = false;
    let mut s = start;
    while s < end {
        let sub_end = (s + SHORT_M).min(end);
        let n = (sub_end - s).max(1) as f32;
        let mut hp_e = 0.0f32;
        for ch in 0..padded.len() {
            let chan = &padded[ch];
            let mut prev_x = if s > 0 { chan[s - 1] } else { 0.0 };
            for &x in &chan[s..sub_end] {
                let d = x - prev_x;
                hp_e += d * d;
                prev_x = x;
            }
        }
        let cur = hp_e / n;
        // Require both a sharp relative jump (>= 14x) and audible high-pass energy above floor
        if cur > 1e-4 && cur > prev_sub.max(1e-6) * 14.0 {
            is_transient = true;
        }
        prev_sub = cur;
        s = sub_end;
    }
    *prev = prev_sub;
    is_transient
}

/// Quality profiles targeting <= 50% of MP3 bitrate with high perceptual fidelity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// ~40-50 kbps stereo (~3x smaller than 128k MP3, ~4.5x smaller than 192k MP3)
    Ultra = 0,
    /// ~55-68 kbps stereo (~2x smaller than 128k MP3, ~3x smaller than 192k MP3)
    Balanced = 1,
    /// ~85-105 kbps stereo (~2x-3x smaller than 192k-320k MP3, near-transparent)
    Studio = 2,
}

impl Profile {
    pub fn from_str(s: &str) -> Result<Self, String> {
        match s.to_lowercase().as_str() {
            "ultra" | "ultra-light" | "ultralight" | "0" => Ok(Profile::Ultra),
            "balanced" | "default" | "1" => Ok(Profile::Balanced),
            "studio" | "high" | "2" => Ok(Profile::Studio),
            _ => Err(format!("Unknown profile '{s}' (use ultra, balanced, or studio)")),
        }
    }

    pub fn from_u8(v: u8) -> Result<Self, String> {
        match v {
            0 => Ok(Profile::Ultra),
            1 => Ok(Profile::Balanced),
            2 => Ok(Profile::Studio),
            _ => Err(format!("Invalid CALF profile byte: {v}")),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Profile::Ultra => "ultra",
            Profile::Balanced => "balanced",
            Profile::Studio => "studio",
        }
    }

    /// Quantizer step multiplier (higher = more compression, lower = higher fidelity)
    pub fn quant_scale(&self) -> f32 {
        match self {
            Profile::Ultra => 0.72,
            Profile::Balanced => 0.36,
            Profile::Studio => 0.16,
        }
    }

    /// Frequency (Hz) above which Intensity Stereo (Mid + 5-bit Pan) replaces full Side coding
    pub fn is_cutoff_hz(&self) -> f32 {
        match self {
            Profile::Ultra => 2800.0,
            Profile::Balanced => 3700.0,
            Profile::Studio => 6400.0,
        }
    }

    /// Frequency (Hz) above which Harmonic Bandwidth Extension (HBE) reconstructs highs
    pub fn hbe_cutoff_hz(&self) -> f32 {
        match self {
            Profile::Ultra => 10500.0,
            Profile::Balanced => 13000.0,
            Profile::Studio => 16500.0,
        }
    }

    /// Dead-zone rounding bias (smaller = wider dead zone = sparser zeros)
    pub fn deadzone_bias(&self) -> f32 {
        match self {
            Profile::Ultra => 0.34,
            Profile::Balanced => 0.38,
            Profile::Studio => 0.42,
        }
    }
}

#[derive(Debug)]
pub struct CalfInfo {
    pub sample_rate: u32,
    pub channels: u8,
    pub profile: Profile,
    pub total_samples: u64,
    pub num_frames: u32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: u16,
    pub track: u16,
    pub file_bytes: usize,
    pub duration_secs: f64,
    pub bitrate_kbps: f64,
}

static STEP_LUT: OnceLock<[f32; 64]> = OnceLock::new();
static HBE_LUT: OnceLock<[f32; 32]> = OnceLock::new();
static POW43_LUT: OnceLock<[f32; 512]> = OnceLock::new();
static PAN_GAIN_LUT: OnceLock<[(f32, f32); 32]> = OnceLock::new();

#[inline]
fn step_lut() -> &'static [f32; 64] {
    STEP_LUT.get_or_init(|| {
        let mut t = [0.0f32; 64];
        for i in 1..64 {
            t[i] = 2.0f32.powf(((i as f32) - 34.0) * 0.25);
        }
        t
    })
}

#[inline]
fn hbe_lut() -> &'static [f32; 32] {
    HBE_LUT.get_or_init(|| {
        let mut t = [0.0f32; 32];
        for i in 1..32 {
            t[i] = 2.0f32.powf(((i as f32) - 22.0) * 0.33333334);
        }
        t
    })
}

#[inline]
fn pow43_lut() -> &'static [f32; 512] {
    POW43_LUT.get_or_init(|| {
        let mut t = [0.0f32; 512];
        for i in 1..512 {
            t[i] = (i as f32).powf(4.0 / 3.0);
        }
        t
    })
}

#[inline]
fn pan_gain_lut() -> &'static [(f32, f32); 32] {
    PAN_GAIN_LUT.get_or_init(|| {
        let sqrt2 = std::f32::consts::SQRT_2;
        let mut t = [(0.0f32, 0.0f32); 32];
        for i in 0..32 {
            let angle = (i as f32 / 31.0) * std::f32::consts::FRAC_PI_2;
            t[i] = (angle.cos() * sqrt2, angle.sin() * sqrt2);
        }
        t
    })
}

#[inline]
fn dequant_pow43(mag: u32, lut: &[f32; 512]) -> f32 {
    if (mag as usize) < 512 {
        lut[mag as usize]
    } else {
        (mag as f32).powf(4.0 / 3.0)
    }
}

#[inline]
pub fn step_from_idx(idx: u8) -> f32 {
    // 1.5 dB step resolution across 63 levels (94.5 dB range)
    step_lut()[(idx & 63) as usize]
}

#[inline]
pub fn idx_from_step(step: f32) -> u8 {
    if step <= 0.0 {
        return 0;
    }
    let idx = (step.log2() * 4.0 + 34.0).round();
    idx.clamp(1.0, 63.0) as u8
}

#[inline]
pub fn energy_from_hbe_idx(idx: u8) -> f32 {
    // 2.0 dB RMS steps across 31 levels
    hbe_lut()[(idx & 31) as usize]
}

#[inline]
pub fn hbe_idx_from_rms(rms: f32) -> u8 {
    if rms < 1e-5 {
        return 0;
    }
    let idx = (rms.log2() * 3.0 + 22.0).round();
    idx.clamp(1.0, 31.0) as u8
}

/// Deterministic fast PRNG for Perceptual Noise Filling (PNF)
#[inline]
pub fn xorshift32(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    // Map to approximately [-1.0, 1.0]
    ((x as i32) as f32) * (1.0 / 2147483648.0)
}

/// Pack signed delta into unsigned byte via zig-zag encoding
#[inline]
pub fn zigzag_enc(delta: i32) -> u8 {
    let z = ((delta << 1) ^ (delta >> 31)) as u32;
    z.min(255) as u8
}

#[inline]
pub fn zigzag_dec(z: u8) -> i32 {
    let v = z as u32;
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

/// Bit packer for sign bits (1 bit per nonzero MDCT coefficient)
pub(crate) struct SignWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl SignWriter {
    fn new() -> Self {
        Self { bytes: Vec::new(), cur: 0, bits: 0 }
    }
    #[inline]
    fn push(&mut self, negative: bool) {
        if negative {
            self.cur |= 1 << self.bits;
        }
        self.bits += 1;
        if self.bits == 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.bytes.push(self.cur);
        }
        self.bytes
    }
}

pub(crate) struct SignReader<'a> {
    bytes: &'a [u8],
    idx: usize,
    bits: u8,
}

impl<'a> SignReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, idx: 0, bits: 0 }
    }
    #[inline]
    fn next_neg(&mut self) -> bool {
        if self.idx >= self.bytes.len() {
            return false;
        }
        let neg = ((self.bytes[self.idx] >> self.bits) & 1) != 0;
        self.bits += 1;
        if self.bits == 8 {
            self.bits = 0;
            self.idx += 1;
        }
        neg
    }
}

/// Quantize a single band's MDCT coefficients into `q_out` using 0.75-power dead-zone companding.
/// Returns (scale_idx, pnf_level). Zero heap allocations.
pub fn quantize_band_into(
    spec: &[f32],
    mask_thresh: f32,
    tonality: f32,
    profile: Profile,
    allow_pnf: bool,
    q_out: &mut [i32],
) -> (u8, u8) {
    let n = spec.len();
    debug_assert_eq!(q_out.len(), n);
    let mut band_energy = 0.0f32;
    let mut max_abs = 0.0f32;
    for &x in spec {
        band_energy += x * x;
        let ax = x.abs();
        if ax > max_abs {
            max_abs = ax;
        }
    }

    // If completely masked or silent, skip coding bins!
    if max_abs < 1e-5 || band_energy < mask_thresh * 0.25 {
        return (0, 0);
    }

    // Target quantization step from perceptual masking threshold
    let noise_per_bin = (mask_thresh / (n as f32)).sqrt();
    let tonal_boost = 0.68 + 0.45 * (1.0 - tonality); // tighter for tonal bands
    let mut step = (noise_per_bin * profile.quant_scale() * tonal_boost).max(1e-4);

    // Prevent runaway quantized integers (> 400) on extreme peaks
    // 300.0^(4/3) = 2008.29885...
    const PEAK_DIV: f32 = 2008.2988;
    let min_step_for_peak = max_abs / PEAK_DIV;
    if step < min_step_for_peak {
        step = min_step_for_peak;
    }

    let scale_idx = idx_from_step(step);
    let q_step = step_from_idx(scale_idx);
    let inv_step = 1.0 / q_step;
    let bias = profile.deadzone_bias();

    let mut zero_energy = 0.0f32;
    let mut zero_count = 0usize;
    let mut nonzero_count = 0usize;

    for (dst, &x) in q_out.iter_mut().zip(spec.iter()) {
        // x^0.75 = sqrt(x) * sqrt(sqrt(x)) — two hardware sqrt instructions instead of libm powf
        let s = (x.abs() * inv_step).sqrt();
        let u = s * s.sqrt();
        let mag = (u + bias) as i32;
        if mag == 0 {
            *dst = 0;
            zero_energy += x * x;
            zero_count += 1;
        } else {
            nonzero_count += 1;
            *dst = if x < 0.0 { -mag } else { mag };
        }
    }

    if nonzero_count == 0 && !allow_pnf {
        return (0, 0);
    }

    // Perceptual Noise Filling level for zeroed bins
    let pnf_level = if allow_pnf && zero_count > 0 && zero_energy > 0.0 {
        let zero_rms = (zero_energy / zero_count as f32).sqrt();
        let ratio = zero_rms / q_step;
        // Quantize ratio in [0..1.4] into 3 bits (0..7)
        ((ratio * 5.5).round() as i32).clamp(0, 7) as u8
    } else {
        0
    };

    if nonzero_count == 0 && pnf_level == 0 {
        return (0, 0);
    }

    (scale_idx, pnf_level)
}

/// Quantize a single band's MDCT coefficients using 0.75-power dead-zone companding.
/// Returns (scale_idx, pnf_level, quantized_coeffs).
pub fn quantize_band(
    spec: &[f32],
    mask_thresh: f32,
    tonality: f32,
    profile: Profile,
    allow_pnf: bool,
) -> (u8, u8, Vec<i32>) {
    let mut q = vec![0i32; spec.len()];
    let (scale_idx, pnf_level) = quantize_band_into(spec, mask_thresh, tonality, profile, allow_pnf, &mut q);
    (scale_idx, pnf_level, q)
}

/// Emit quantized coefficients into rANS magnitude stream (with zero-run tokens 0..=31),
/// packed sign bits, and escape stream.
pub(crate) fn emit_coeffs(q: &[i32], mag_stream: &mut Vec<u8>, signs: &mut SignWriter, escapes: &mut Vec<u8>) {
    let mut zrun = 0usize;
    for &v in q {
        if v == 0 {
            zrun += 1;
            if zrun == 32 {
                mag_stream.push(31); // run of 32 zeros
                zrun = 0;
            }
        } else {
            if zrun > 0 {
                mag_stream.push((zrun - 1) as u8);
                zrun = 0;
            }
            let mag = v.unsigned_abs();
            signs.push(v < 0);
            if mag <= 31 {
                mag_stream.push(31 + mag as u8); // 32..=62 -> mag 1..=31
            } else {
                mag_stream.push(63); // escape
                let capped = mag.min(65535) as u16;
                escapes.extend_from_slice(&capped.to_le_bytes());
            }
        }
    }
    if zrun > 0 {
        mag_stream.push((zrun - 1) as u8);
    }
}

pub(crate) fn read_coeffs(
    n: usize,
    mag_stream: &[u8],
    mag_pos: &mut usize,
    signs: &mut SignReader,
    escapes: &[u8],
    esc_pos: &mut usize,
    out: &mut [i32],
) -> Result<(), String> {
    let mut i = 0usize;
    while i < n {
        if *mag_pos >= mag_stream.len() {
            return Err("Unexpected EOF in spectral magnitude stream".into());
        }
        let tok = mag_stream[*mag_pos];
        *mag_pos += 1;
        if tok < 32 {
            let run = (tok as usize) + 1;
            for _ in 0..run {
                if i < n {
                    out[i] = 0;
                    i += 1;
                }
            }
        } else if tok < 63 {
            let mag = (tok - 31) as i32;
            let neg = signs.next_neg();
            out[i] = if neg { -mag } else { mag };
            i += 1;
        } else {
            if *esc_pos + 2 > escapes.len() {
                return Err("Unexpected EOF in escape stream".into());
            }
            let mag = u16::from_le_bytes([escapes[*esc_pos], escapes[*esc_pos + 1]]) as i32;
            *esc_pos += 2;
            let neg = signs.next_neg();
            out[i] = if neg { -mag } else { mag };
            i += 1;
        }
    }
    Ok(())
}

/// Encode PCM WAV data into CALF v2 binary bytes (variable long/short blocks with exact TDAC).
pub fn encode_calf(wav: &WavData, profile: Profile, title: &str) -> Result<Vec<u8>, String> {
    let channels = wav.channels as usize;
    if channels == 0 || channels > 2 {
        return Err(format!("Unsupported channel count: {channels} (must be 1 or 2)"));
    }
    if wav.sample_rate == 0 {
        return Err("Invalid sample rate: 0".into());
    }
    if wav.samples.len() < channels {
        return Err("WAV sample buffers do not match channel count".into());
    }
    let total_samples = wav.samples[..channels].iter().map(|c| c.len()).min().unwrap_or(0);
    let sample_rate = wav.sample_rate;

    let num_long_slots = (total_samples + HOP_SIZE - 1) / HOP_SIZE + 1;
    let padded_len = (num_long_slots + 1) * HOP_SIZE;
    let mut padded = vec![vec![0.0f32; padded_len]; channels];
    for ch in 0..channels {
        padded[ch][HOP_SIZE..HOP_SIZE + total_samples].copy_from_slice(&wav.samples[ch][..total_samples]);
    }

    // First pass: transient detection across all long slots.
    let mut prev_energy = 0.0f32;
    let mut slot_transient = vec![false; num_long_slots];
    for slot in 0..num_long_slots {
        let pos = slot * HOP_SIZE;
        let tr = transient_energy(&padded, pos, &mut prev_energy);
        // Keep first and last slots long so every short run is cleanly bracketed by start/stop windows.
        slot_transient[slot] = tr && slot > 0 && slot + 1 < num_long_slots;
    }

    // Build frame plan with exact Princen-Bradley transition window types.
    let mut frames: Vec<FrameDesc> = Vec::with_capacity(num_long_slots);
    for slot in 0..num_long_slots {
        let pos = slot * HOP_SIZE;
        if slot_transient[slot] {
            for k in 0..(HOP_SIZE / SHORT_M) {
                frames.push(FrameDesc {
                    start: pos + SHORT_PAD + k * SHORT_M,
                    m: SHORT_M,
                    block_type: BLOCK_SHORT,
                    transient: true,
                });
            }
        } else {
            let prev_s = slot > 0 && slot_transient[slot - 1];
            let next_s = slot + 1 < num_long_slots && slot_transient[slot + 1];
            let block_type = match (prev_s, next_s) {
                (false, false) => BLOCK_LONG,
                (false, true) => BLOCK_LONG_START,
                (true, false) => BLOCK_LONG_STOP,
                (true, true) => BLOCK_LONG_BRIDGE,
            };
            frames.push(FrameDesc {
                start: pos,
                m: HOP_SIZE,
                block_type,
                transient: false,
            });
        }
    }
    let total_frames = frames.len();

    // Header
    let mut out = Vec::new();
    out.extend_from_slice(b"CAL2");
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.push(wav.channels as u8);
    out.push(profile as u8);
    out.extend_from_slice(&(HOP_SIZE as u16).to_le_bytes());
    out.extend_from_slice(&(total_samples as u64).to_le_bytes());
    out.extend_from_slice(&(total_frames as u32).to_le_bytes());
    let title_bytes = title.as_bytes();
    let tlen = title_bytes.len().min(65535) as u16;
    out.extend_from_slice(&tlen.to_le_bytes());
    out.extend_from_slice(&title_bytes[..tlen as usize]);
    // Extended metadata (empty by default; editable later).
    for field in ["", "", ""] {
        let b = field.as_bytes();
        let l = b.len().min(65535) as u16;
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&b[..l as usize]);
    }
    out.extend_from_slice(&0u16.to_le_bytes()); // year
    out.extend_from_slice(&0u16.to_le_bytes()); // track

    // Precompute MDCT engines, transition windows, and psychoacoustic models ONCE.
    let mdct_long = MdctEngine::new(HOP_SIZE);
    let mdct_short = MdctEngine::new(SHORT_M);
    let win_start = build_transition_window(&mdct_long.window, &mdct_short.window, HOP_SIZE, SHORT_M, false, true);
    let win_stop = build_transition_window(&mdct_long.window, &mdct_short.window, HOP_SIZE, SHORT_M, true, false);
    let win_bridge = build_transition_window(&mdct_long.window, &mdct_short.window, HOP_SIZE, SHORT_M, true, true);

    let psycho_long = PsychoModel::new(sample_rate, HOP_SIZE);
    let psycho_short = PsychoModel::new(sample_rate, SHORT_M);

    let band_cutoffs = |psycho: &PsychoModel| {
        let nb = psycho.bands.len();
        let is_start = psycho.bands.iter().position(|b| b.center_hz >= profile.is_cutoff_hz()).unwrap_or(nb);
        let hbe_start = psycho.bands.iter().position(|b| b.center_hz >= profile.hbe_cutoff_hz()).unwrap_or(nb);
        let pnf_start = psycho.bands.iter().position(|b| b.center_hz >= 1200.0).unwrap_or(nb);
        (nb, is_start, hbe_start, pnf_start)
    };
    let long_cutoffs = band_cutoffs(&psycho_long);
    let short_cutoffs = band_cutoffs(&psycho_short);

    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;

    let mut spec_l = vec![0.0f32; HOP_SIZE];
    let mut spec_r = vec![0.0f32; HOP_SIZE];
    let mut spec_m = vec![0.0f32; HOP_SIZE];
    let mut spec_s = vec![0.0f32; HOP_SIZE];
    let mut q_buf = vec![0i32; HOP_SIZE];
    let max_nb = psycho_long.bands.len().max(psycho_short.bands.len());
    let mut m_e = vec![0.0f32; max_nb];
    let mut m_mask = vec![0.0f32; max_nb];
    let mut m_tonal = vec![0.0f32; max_nb];
    let mut s_e = vec![0.0f32; max_nb];
    let mut s_mask = vec![0.0f32; max_nb];
    let mut s_tonal = vec![0.0f32; max_nb];

    // Process in superblocks of 64 frames.
    let mut frame_i = 0usize;
    while frame_i < frames.len() {
        let sb_frames = (frames.len() - frame_i).min(SUPERBLOCK_FRAMES);

        let mut meta_stream = Vec::new();
        let mut mag_stream = Vec::new();
        let mut sign_writer = SignWriter::new();
        let mut escape_stream = Vec::new();

        // Previous frame state for temporal delta coding (sized lazily per frame).
        let mut prev_m_scale: Vec<i32> = Vec::new();
        let mut prev_s_scale: Vec<i32> = Vec::new();
        let mut prev_hbe: Vec<i32> = Vec::new();
        let mut prev_pan: Vec<i32> = Vec::new();
        let mut have_prev = false;

        for _ in 0..sb_frames {
            let fd = frames[frame_i];
            frame_i += 1;
            let m = fd.m;
            let (mdct, window, psycho, (nb, is_start_band, hbe_start_band, pnf_start_band)) =
                match fd.block_type {
                    BLOCK_SHORT => (&mdct_short, mdct_short.window.as_slice(), &psycho_short, short_cutoffs),
                    BLOCK_LONG_START => (&mdct_long, win_start.as_slice(), &psycho_long, long_cutoffs),
                    BLOCK_LONG_STOP => (&mdct_long, win_stop.as_slice(), &psycho_long, long_cutoffs),
                    BLOCK_LONG_BRIDGE => (&mdct_long, win_bridge.as_slice(), &psycho_long, long_cutoffs),
                    _ => (&mdct_long, mdct_long.window.as_slice(), &psycho_long, long_cutoffs),
                };

            // Reset temporal state if band counts changed.
            let side_n = is_start_band.min(hbe_start_band);
            if !have_prev
                || prev_m_scale.len() != hbe_start_band
                || prev_s_scale.len() != side_n
                || prev_hbe.len() != nb - hbe_start_band
                || prev_pan.len() != nb - is_start_band
            {
                prev_m_scale = vec![0i32; hbe_start_band];
                prev_s_scale = vec![0i32; side_n];
                prev_hbe = vec![0i32; nb - hbe_start_band];
                prev_pan = vec![16i32; nb - is_start_band];
                have_prev = true;
            }

            let start = fd.start;
            mdct.forward_windowed(&padded[0][start..start + 2 * m], window, &mut spec_l[..m]);

            if channels == 2 {
                mdct.forward_windowed(&padded[1][start..start + 2 * m], window, &mut spec_r[..m]);
                for k in 0..m {
                    spec_m[k] = (spec_l[k] + spec_r[k]) * inv_sqrt2;
                    spec_s[k] = (spec_l[k] - spec_r[k]) * inv_sqrt2;
                }
                // Intensity Stereo energy conservation:
                // Decoder reconstructs L = M * cos(angle) * sqrt(2), R = M * sin(angle) * sqrt(2),
                // so total reconstructed energy is 2 * E(M). Normalize M in IS bands so
                // E(M) = (E(L) + E(R)) / 2, preventing +3 dB boost on in-phase stereo and
                // dropouts on anti-phase stereo (100% CAL2 bitstream-compatible).
                for b in is_start_band..nb {
                    let band = &psycho.bands[b];
                    let mut el = 0.0f32;
                    let mut er = 0.0f32;
                    let mut em = 0.0f32;
                    for k in band.start_bin..band.end_bin {
                        el += spec_l[k] * spec_l[k];
                        er += spec_r[k] * spec_r[k];
                        em += spec_m[k] * spec_m[k];
                    }
                    let target_em = (el + er) * 0.5;
                    if target_em > 1e-12 {
                        if em >= target_em * 0.25 {
                            let gain = (target_em / em).sqrt();
                            for k in band.start_bin..band.end_bin {
                                spec_m[k] *= gain;
                            }
                        } else {
                            // Anti-phase cancellation in L+R: fall back to the stronger channel
                            let (src, src_e) = if el >= er { (&spec_l, el) } else { (&spec_r, er) };
                            if src_e > 1e-12 {
                                let gain = (target_em / src_e).sqrt();
                                for k in band.start_bin..band.end_bin {
                                    spec_m[k] = src[k] * gain;
                                }
                            }
                        }
                    }
                }
            } else {
                spec_m[..m].copy_from_slice(&spec_l[..m]);
            }

            meta_stream.push(fd.block_type);

            psycho.compute_masking_into(
                &spec_m[..m],
                fd.transient,
                &mut m_e[..nb],
                &mut m_mask[..nb],
                &mut m_tonal[..nb],
            );

            // Mid channel
            for b in 0..hbe_start_band {
                let band = &psycho.bands[b];
                let allow_pnf = b >= pnf_start_band;
                let n = band.end_bin - band.start_bin;
                let (scale_idx, pnf) = quantize_band_into(
                    &spec_m[band.start_bin..band.end_bin],
                    m_mask[b],
                    m_tonal[b],
                    profile,
                    allow_pnf,
                    &mut q_buf[..n],
                );
                meta_stream.push(zigzag_enc(scale_idx as i32 - prev_m_scale[b]));
                prev_m_scale[b] = scale_idx as i32;
                if scale_idx > 0 {
                    if allow_pnf {
                        meta_stream.push(pnf);
                    }
                    emit_coeffs(&q_buf[..n], &mut mag_stream, &mut sign_writer, &mut escape_stream);
                }
            }

            if channels == 2 {
                psycho.compute_masking_into(
                    &spec_s[..m],
                    fd.transient,
                    &mut s_e[..nb],
                    &mut s_mask[..nb],
                    &mut s_tonal[..nb],
                );
                let side_end = is_start_band.min(hbe_start_band);
                for b in 0..side_end {
                    let band = &psycho.bands[b];
                    let allow_pnf = b >= pnf_start_band;
                    let joint_mask = s_mask[b].max(m_mask[b] * 0.5);
                    let n = band.end_bin - band.start_bin;
                    let (scale_idx, pnf) = quantize_band_into(
                        &spec_s[band.start_bin..band.end_bin],
                        joint_mask,
                        s_tonal[b],
                        profile,
                        allow_pnf,
                        &mut q_buf[..n],
                    );
                    meta_stream.push(zigzag_enc(scale_idx as i32 - prev_s_scale[b]));
                    prev_s_scale[b] = scale_idx as i32;
                    if scale_idx > 0 {
                        if allow_pnf {
                            meta_stream.push(pnf);
                        }
                        emit_coeffs(&q_buf[..n], &mut mag_stream, &mut sign_writer, &mut escape_stream);
                    }
                }

                for b in is_start_band..nb {
                    let band = &psycho.bands[b];
                    let mut el = 0.0f32;
                    let mut er = 0.0f32;
                    for k in band.start_bin..band.end_bin {
                        el += spec_l[k] * spec_l[k];
                        er += spec_r[k] * spec_r[k];
                    }
                    let pan_idx = if el + er < 1e-10 {
                        16i32
                    } else {
                        let angle = er.sqrt().atan2(el.sqrt());
                        ((angle / std::f32::consts::FRAC_PI_2) * 31.0).round().clamp(0.0, 31.0) as i32
                    };
                    let pi = b - is_start_band;
                    meta_stream.push(zigzag_enc(pan_idx - prev_pan[pi]));
                    prev_pan[pi] = pan_idx;
                }
            }

            for b in hbe_start_band..nb {
                let band = &psycho.bands[b];
                let n = (band.end_bin - band.start_bin).max(1) as f32;
                let mut e = 0.0f32;
                for k in band.start_bin..band.end_bin {
                    e += spec_m[k] * spec_m[k];
                }
                let rms = (e / n).sqrt();
                let h_idx = hbe_idx_from_rms(rms) as i32;
                let hi = b - hbe_start_band;
                meta_stream.push(zigzag_enc(h_idx - prev_hbe[hi]));
                prev_hbe[hi] = h_idx;
            }
        }

        let meta_enc = rans_encode(&meta_stream);
        let mag_enc = rans_encode(&mag_stream);
        let sign_bytes = sign_writer.finish();

        out.extend_from_slice(&(meta_enc.len() as u32).to_le_bytes());
        out.extend_from_slice(&meta_enc);
        out.extend_from_slice(&(mag_enc.len() as u32).to_le_bytes());
        out.extend_from_slice(&mag_enc);
        out.extend_from_slice(&(sign_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&sign_bytes);
        out.extend_from_slice(&(escape_stream.len() as u32).to_le_bytes());
        out.extend_from_slice(&escape_stream);
    }

    Ok(out)
}

pub fn read_calf_info_with_size(data: &[u8], file_bytes: usize) -> Result<CalfInfo, String> {
    if data.len() >= 4 && &data[0..4] == b"CALF" {
        let mut info = crate::calf_v1::read_v1_info(data)?;
        info.file_bytes = file_bytes;
        info.bitrate_kbps = if info.duration_secs > 0.0 {
            (file_bytes as f64 * 8.0) / (info.duration_secs * 1000.0)
        } else {
            0.0
        };
        return Ok(info);
    }
    if data.len() < 26 || &data[0..4] != b"CAL2" {
        return Err("Not a valid CALF file".into());
    }
    let sample_rate = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    if sample_rate == 0 {
        return Err("Invalid CALF sample rate: 0".into());
    }
    let channels = data[8];
    if channels == 0 || channels > 2 {
        return Err(format!("Invalid CALF channel count: {channels}"));
    }
    let profile = Profile::from_u8(data[9])?;
    let _hop = u16::from_le_bytes([data[10], data[11]]);
    let total_samples = u64::from_le_bytes([
        data[12], data[13], data[14], data[15], data[16], data[17], data[18], data[19],
    ]);
    let num_frames = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
    let tlen = u16::from_le_bytes([data[24], data[25]]) as usize;
    if data.len() < 26 + tlen {
        return Err("Truncated CALF title".into());
    }
    let title = String::from_utf8_lossy(&data[26..26 + tlen]).into_owned();

    let mut p = 26 + tlen;
    fn read_str(data: &[u8], pos: &mut usize) -> Result<String, String> {
        if *pos + 2 > data.len() { return Err("Truncated metadata".into()); }
        let l = u16::from_le_bytes([data[*pos], data[*pos + 1]]) as usize;
        *pos += 2;
        if *pos + l > data.len() { return Err("Truncated metadata".into()); }
        let s = String::from_utf8_lossy(&data[*pos..*pos + l]).into_owned();
        *pos += l;
        Ok(s)
    }
    let artist = read_str(data, &mut p)?;
    let album = read_str(data, &mut p)?;
    let genre = read_str(data, &mut p)?;
    if p + 4 > data.len() {
        return Err("Truncated metadata year/track".into());
    }
    let year = u16::from_le_bytes([data[p], data[p + 1]]);
    let track = u16::from_le_bytes([data[p + 2], data[p + 3]]);

    let duration_secs = total_samples as f64 / sample_rate as f64;
    let bitrate_kbps = if duration_secs > 0.0 {
        (file_bytes as f64 * 8.0) / (duration_secs * 1000.0)
    } else {
        0.0
    };

    Ok(CalfInfo {
        sample_rate,
        channels,
        profile,
        total_samples,
        num_frames,
        title,
        artist,
        album,
        genre,
        year,
        track,
        file_bytes,
        duration_secs,
        bitrate_kbps,
    })
}

pub fn read_calf_info(data: &[u8]) -> Result<CalfInfo, String> {
    read_calf_info_with_size(data, data.len())
}

/// Fast header-only metadata reader: reads only the CALF header from disk instead of the full audio payload.
pub fn read_calf_info_from_file<P: AsRef<Path>>(path: P) -> Result<CalfInfo, String> {
    let mut f = File::open(path).map_err(|e| format!("Failed opening file: {e}"))?;
    let file_bytes = f.metadata().map_err(|e| format!("Failed reading file metadata: {e}"))?.len() as usize;
    let mut fixed = [0u8; 26];
    f.read_exact(&mut fixed).map_err(|_| "Truncated CALF header".to_string())?;
    let mut hdr = fixed.to_vec();
    let tlen = u16::from_le_bytes([fixed[24], fixed[25]]) as usize;
    if tlen > 0 {
        let mut tbuf = vec![0u8; tlen];
        f.read_exact(&mut tbuf).map_err(|_| "Truncated CALF title".to_string())?;
        hdr.extend_from_slice(&tbuf);
    }
    if &fixed[0..4] == b"CAL2" {
        for _ in 0..3 {
            let mut lbuf = [0u8; 2];
            f.read_exact(&mut lbuf).map_err(|_| "Truncated metadata".to_string())?;
            hdr.extend_from_slice(&lbuf);
            let l = u16::from_le_bytes(lbuf) as usize;
            if l > 0 {
                let mut sbuf = vec![0u8; l];
                f.read_exact(&mut sbuf).map_err(|_| "Truncated metadata".to_string())?;
                hdr.extend_from_slice(&sbuf);
            }
        }
        let mut tail = [0u8; 4];
        f.read_exact(&mut tail).map_err(|_| "Truncated metadata year/track".to_string())?;
        hdr.extend_from_slice(&tail);
    }
    read_calf_info_with_size(&hdr, file_bytes)
}

/// Decode CALF (v1 or v2) binary bytes back into PCM WavData.
pub fn decode_calf(data: &[u8]) -> Result<WavData, String> {
    if data.len() >= 4 && &data[0..4] == b"CALF" {
        return crate::calf_v1::decode_v1(data);
    }
    let info = read_calf_info(data)?;
    let channels = info.channels as usize;
    let total_samples = info.total_samples as usize;
    let num_frames = info.num_frames as usize;
    let profile = info.profile;
    let sample_rate = info.sample_rate;

    let tlen = u16::from_le_bytes([data[24], data[25]]) as usize;
    let mut pos = 26 + tlen;
    // skip extended metadata (artist, album, genre, year, track)
    for _ in 0..3 {
        if pos + 2 > data.len() { return Err("Truncated metadata".into()); }
        let l = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2 + l;
        if pos > data.len() { return Err("Truncated metadata".into()); }
    }
    pos += 4;
    if pos > data.len() { return Err("Truncated metadata".into()); }

    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    let p43 = pow43_lut();
    let pan_lut = pan_gain_lut();
    const SQRT_3: f32 = 1.7320508;
    let mut rng_state: u32 = 0x51A7_C0DE;

    // Precompute MDCT engines, transition windows, and psychoacoustic models ONCE.
    let mdct_long = MdctEngine::new(HOP_SIZE);
    let mdct_short = MdctEngine::new(SHORT_M);
    let win_start = build_transition_window(&mdct_long.window, &mdct_short.window, HOP_SIZE, SHORT_M, false, true);
    let win_stop = build_transition_window(&mdct_long.window, &mdct_short.window, HOP_SIZE, SHORT_M, true, false);
    let win_bridge = build_transition_window(&mdct_long.window, &mdct_short.window, HOP_SIZE, SHORT_M, true, true);

    let psycho_long = PsychoModel::new(sample_rate, HOP_SIZE);
    let psycho_short = PsychoModel::new(sample_rate, SHORT_M);

    let band_cutoffs = |psycho: &PsychoModel| {
        let nb = psycho.bands.len();
        let is_start = psycho.bands.iter().position(|b| b.center_hz >= profile.is_cutoff_hz()).unwrap_or(nb);
        let hbe_start = psycho.bands.iter().position(|b| b.center_hz >= profile.hbe_cutoff_hz()).unwrap_or(nb);
        let pnf_start = psycho.bands.iter().position(|b| b.center_hz >= 1200.0).unwrap_or(nb);
        (nb, is_start, hbe_start, pnf_start)
    };
    let long_cutoffs = band_cutoffs(&psycho_long);
    let short_cutoffs = band_cutoffs(&psycho_short);

    // Allocate output buffer sized to total_samples + overlap padding (guarded against corrupt huge headers).
    let padded_len = total_samples
        .checked_add(4 * HOP_SIZE)
        .ok_or("Invalid total_samples in CALF header")?;
    if padded_len > 2_000_000_000 {
        return Err("Implausible total_samples in CALF header".into());
    }
    let mut out_padded = vec![vec![0.0f32; padded_len]; channels];

    let mut spec_m = vec![0.0f32; HOP_SIZE];
    let mut spec_s = vec![0.0f32; HOP_SIZE];
    let mut spec_l = vec![0.0f32; HOP_SIZE];
    let mut spec_r = vec![0.0f32; HOP_SIZE];
    let mut time_block = vec![0.0f32; 2 * HOP_SIZE];
    let mut q_buf = vec![0i32; HOP_SIZE];
    let max_pan_bands = (long_cutoffs.0 - long_cutoffs.1).max(short_cutoffs.0 - short_cutoffs.1);
    let mut pan_angles = vec![16i32; max_pan_bands];

    let mut frame_start = 0usize;
    let mut proper_short = false;
    let mut frame_idx = 0usize;
    while frame_idx < num_frames {
        let sb_frames = (num_frames - frame_idx).min(SUPERBLOCK_FRAMES);

        fn read_slice<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
            if *pos + 4 > data.len() {
                return Err("Unexpected EOF reading superblock section length".into());
            }
            let len = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]) as usize;
            *pos += 4;
            if *pos + len > data.len() {
                return Err("Truncated superblock section".into());
            }
            let s = &data[*pos..*pos + len];
            *pos += len;
            Ok(s)
        }

        let meta_enc = read_slice(data, &mut pos)?;
        let mag_enc = read_slice(data, &mut pos)?;
        let sign_bytes = read_slice(data, &mut pos)?;
        let escape_stream = read_slice(data, &mut pos)?;

        let mut mp = 0;
        let meta_stream = rans_decode(meta_enc, &mut mp)?;
        let mut gp = 0;
        let mag_stream = rans_decode(mag_enc, &mut gp)?;

        let mut meta_pos = 0usize;
        let mut mag_pos = 0usize;
        let mut sign_reader = SignReader::new(sign_bytes);
        let mut esc_pos = 0usize;

        let mut prev_m_scale: Vec<i32> = Vec::new();
        let mut prev_s_scale: Vec<i32> = Vec::new();
        let mut prev_hbe: Vec<i32> = Vec::new();
        let mut prev_pan: Vec<i32> = Vec::new();

        for _ in 0..sb_frames {
            let bt = *meta_stream.get(meta_pos).ok_or("EOF meta block type")?;
            meta_pos += 1;

            let (m, mdct, window, psycho, (nb, is_start_band, hbe_start_band, pnf_start_band), start) =
                match bt {
                    BLOCK_LONG => {
                        proper_short = false;
                        (HOP_SIZE, &mdct_long, mdct_long.window.as_slice(), &psycho_long, long_cutoffs, frame_start)
                    }
                    BLOCK_LONG_START => {
                        proper_short = true;
                        (HOP_SIZE, &mdct_long, win_start.as_slice(), &psycho_long, long_cutoffs, frame_start)
                    }
                    BLOCK_LONG_STOP => {
                        proper_short = false;
                        (HOP_SIZE, &mdct_long, win_stop.as_slice(), &psycho_long, long_cutoffs, frame_start)
                    }
                    BLOCK_LONG_BRIDGE => {
                        proper_short = true;
                        (HOP_SIZE, &mdct_long, win_bridge.as_slice(), &psycho_long, long_cutoffs, frame_start)
                    }
                    // BLOCK_SHORT (1) or any legacy nonzero short marker:
                    // If preceded by a proper transition window (start/bridge), align at +SHORT_PAD;
                    // otherwise keep legacy offset for backwards compatibility with older CAL2 files.
                    _ => {
                        let st = if proper_short { frame_start + SHORT_PAD } else { frame_start };
                        (SHORT_M, &mdct_short, mdct_short.window.as_slice(), &psycho_short, short_cutoffs, st)
                    }
                };

            let side_n = is_start_band.min(hbe_start_band);
            if prev_m_scale.len() != hbe_start_band
                || prev_s_scale.len() != side_n
                || prev_hbe.len() != nb - hbe_start_band
                || prev_pan.len() != nb - is_start_band
            {
                prev_m_scale = vec![0i32; hbe_start_band];
                prev_s_scale = vec![0i32; side_n];
                prev_hbe = vec![0i32; nb - hbe_start_band];
                prev_pan = vec![16i32; nb - is_start_band];
            }

            spec_m[..m].fill(0.0);
            spec_s[..m].fill(0.0);

            // Mid
            for b in 0..hbe_start_band {
                let band = &psycho.bands[b];
                let allow_pnf = b >= pnf_start_band;
                let delta = zigzag_dec(*meta_stream.get(meta_pos).ok_or("EOF meta m")?);
                meta_pos += 1;
                let scale_idx = (prev_m_scale[b] + delta).clamp(0, 63) as u8;
                prev_m_scale[b] = scale_idx as i32;

                if scale_idx > 0 {
                    let pnf = if allow_pnf {
                        let v = *meta_stream.get(meta_pos).ok_or("EOF meta pnf")?;
                        meta_pos += 1;
                        v
                    } else {
                        0
                    };
                    let n = band.end_bin - band.start_bin;
                    read_coeffs(n, &mag_stream, &mut mag_pos, &mut sign_reader, escape_stream, &mut esc_pos, &mut q_buf[..n])?;
                    let step = step_from_idx(scale_idx);
                    // xorshift32 is uniform on [-1, 1] (RMS = 1/sqrt(3)), so scale by sqrt(3) to match zero_rms
                    let noise_amp = (pnf as f32 / 5.5) * step * SQRT_3;
                    for j in 0..n {
                        let qv = q_buf[j];
                        if qv != 0 {
                            let mag = dequant_pow43(qv.unsigned_abs(), p43) * step;
                            spec_m[band.start_bin + j] = if qv < 0 { -mag } else { mag };
                        } else if pnf > 0 {
                            spec_m[band.start_bin + j] = xorshift32(&mut rng_state) * noise_amp;
                        }
                    }
                }
            }

            if channels == 2 {
                let side_end = is_start_band.min(hbe_start_band);
                for b in 0..side_end {
                    let band = &psycho.bands[b];
                    let allow_pnf = b >= pnf_start_band;
                    let delta = zigzag_dec(*meta_stream.get(meta_pos).ok_or("EOF meta s")?);
                    meta_pos += 1;
                    let scale_idx = (prev_s_scale[b] + delta).clamp(0, 63) as u8;
                    prev_s_scale[b] = scale_idx as i32;

                    if scale_idx > 0 {
                        let pnf = if allow_pnf {
                            let v = *meta_stream.get(meta_pos).ok_or("EOF meta s pnf")?;
                            meta_pos += 1;
                            v
                        } else {
                            0
                        };
                        let n = band.end_bin - band.start_bin;
                        read_coeffs(n, &mag_stream, &mut mag_pos, &mut sign_reader, escape_stream, &mut esc_pos, &mut q_buf[..n])?;
                        let step = step_from_idx(scale_idx);
                        let noise_amp = (pnf as f32 / 5.5) * step * SQRT_3;
                        for j in 0..n {
                            let qv = q_buf[j];
                            if qv != 0 {
                                let mag = dequant_pow43(qv.unsigned_abs(), p43) * step;
                                spec_s[band.start_bin + j] = if qv < 0 { -mag } else { mag };
                            } else if pnf > 0 {
                                spec_s[band.start_bin + j] = xorshift32(&mut rng_state) * noise_amp;
                            }
                        }
                    }
                }

                for b in is_start_band..nb {
                    let delta = zigzag_dec(*meta_stream.get(meta_pos).ok_or("EOF meta pan")?);
                    meta_pos += 1;
                    let pi = b - is_start_band;
                    let pan = (prev_pan[pi] + delta).clamp(0, 31);
                    prev_pan[pi] = pan;
                    pan_angles[pi] = pan;
                }
            }

            let src_start = if hbe_start_band > 0 {
                (psycho.bands[hbe_start_band - 1].start_bin / 2).min(m - 1)
            } else {
                64.min(m - 1)
            };
            let src_end = if hbe_start_band < nb {
                psycho.bands[hbe_start_band].start_bin.max(src_start + 32).min(m)
            } else {
                m
            };
            let src_len = src_end.saturating_sub(src_start).max(1);

            for b in hbe_start_band..nb {
                let band = &psycho.bands[b];
                let delta = zigzag_dec(*meta_stream.get(meta_pos).ok_or("EOF meta hbe")?);
                meta_pos += 1;
                let hi = b - hbe_start_band;
                let h_idx = (prev_hbe[hi] + delta).clamp(0, 31) as u8;
                prev_hbe[hi] = h_idx as i32;

                let target_rms = energy_from_hbe_idx(h_idx);
                if target_rms > 0.0 {
                    let n = band.end_bin - band.start_bin;
                    // Compute source patch RMS first so harmonic and noise components are blended
                    // at a consistent ratio regardless of source-band amplitude.
                    let mut src_e = 0.0f32;
                    for j in 0..n {
                        let src_bin = src_start + ((band.start_bin + j) % src_len);
                        let sv = spec_m[src_bin];
                        src_e += sv * sv;
                    }
                    let src_rms = (src_e / n.max(1) as f32).sqrt();
                    let src_norm = if src_rms > 1e-8 { (target_rms / src_rms) * 0.70 } else { 0.0 };
                    let noise_scale = target_rms * 0.30 * SQRT_3;

                    let mut raw_e = 0.0f32;
                    for j in 0..n {
                        let src_bin = src_start + ((band.start_bin + j) % src_len);
                        let v = spec_m[src_bin] * src_norm + xorshift32(&mut rng_state) * noise_scale;
                        spec_m[band.start_bin + j] = v;
                        raw_e += v * v;
                    }
                    let cur_rms = (raw_e / n.max(1) as f32).sqrt();
                    if cur_rms > 1e-8 {
                        let gain = target_rms / cur_rms;
                        for k in band.start_bin..band.end_bin {
                            spec_m[k] *= gain;
                        }
                    }
                }
            }

            if channels == 2 {
                let side_end = is_start_band.min(hbe_start_band);
                for b in 0..side_end {
                    let band = &psycho.bands[b];
                    for k in band.start_bin..band.end_bin {
                        spec_l[k] = (spec_m[k] + spec_s[k]) * inv_sqrt2;
                        spec_r[k] = (spec_m[k] - spec_s[k]) * inv_sqrt2;
                    }
                }
                for b in is_start_band..nb {
                    let band = &psycho.bands[b];
                    let (gl, gr) = pan_lut[pan_angles[b - is_start_band] as usize];
                    for k in band.start_bin..band.end_bin {
                        spec_l[k] = spec_m[k] * gl;
                        spec_r[k] = spec_m[k] * gr;
                    }
                }

                mdct.inverse_windowed(&spec_l[..m], window, &mut time_block[..2 * m]);
                for i in 0..2 * m {
                    if start + i < out_padded[0].len() {
                        out_padded[0][start + i] += time_block[i];
                    }
                }
                mdct.inverse_windowed(&spec_r[..m], window, &mut time_block[..2 * m]);
                for i in 0..2 * m {
                    if start + i < out_padded[1].len() {
                        out_padded[1][start + i] += time_block[i];
                    }
                }
            } else {
                mdct.inverse_windowed(&spec_m[..m], window, &mut time_block[..2 * m]);
                for i in 0..2 * m {
                    if start + i < out_padded[0].len() {
                        out_padded[0][start + i] += time_block[i];
                    }
                }
            }

            frame_start += m;
            frame_idx += 1;
        }
    }

    // Trim
    let mut samples = Vec::with_capacity(channels);
    for ch in 0..channels {
        let end = (HOP_SIZE + total_samples).min(out_padded[ch].len());
        samples.push(out_padded[ch][HOP_SIZE..end].to_vec());
    }

    Ok(WavData {
        sample_rate,
        channels: info.channels as u16,
        samples,
    })
}

pub fn set_meta(
    data: &[u8],
    title: &str,
    artist: &str,
    album: &str,
    genre: &str,
    year: u16,
    track: u16,
) -> Result<Vec<u8>, String> {
    if data.len() < 26 || &data[0..4] != b"CAL2" {
        return Err("Not a valid CALF v2 file".into());
    }
    let sample_rate = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    let channels = data[8];
    let profile = data[9];
    let hop = u16::from_le_bytes([data[10], data[11]]);
    let total_samples = u64::from_le_bytes([
        data[12], data[13], data[14], data[15], data[16], data[17], data[18], data[19],
    ]);
    let num_frames = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);

    let mut pos = 24usize;
    // skip original title
    if pos + 2 > data.len() { return Err("Truncated header".into()); }
    let tlen = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
    pos += 2 + tlen;
    // skip original artist/album/genre/year/track
    for _ in 0..3 {
        if pos + 2 > data.len() { return Err("Truncated header".into()); }
        let l = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2 + l;
    }
    pos += 4; // year + track
    if pos > data.len() { return Err("Truncated header".into()); }
    let payload = &data[pos..];

    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(b"CAL2");
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.push(channels);
    out.push(profile);
    out.extend_from_slice(&hop.to_le_bytes());
    out.extend_from_slice(&total_samples.to_le_bytes());
    out.extend_from_slice(&num_frames.to_le_bytes());

    let tb = title.as_bytes();
    let tl = tb.len().min(65535) as u16;
    out.extend_from_slice(&tl.to_le_bytes());
    out.extend_from_slice(&tb[..tl as usize]);

    for field in [artist, album, genre] {
        let b = field.as_bytes();
        let l = b.len().min(65535) as u16;
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&b[..l as usize]);
    }
    out.extend_from_slice(&year.to_le_bytes());
    out.extend_from_slice(&track.to_le_bytes());

    out.extend_from_slice(payload);
    Ok(out)
}

pub fn write_bytes<P: AsRef<Path>>(path: P, bytes: &[u8]) -> Result<(), String> {
    let mut f = File::create(path).map_err(|e| format!("Failed creating output file: {e}"))?;
    f.write_all(bytes).map_err(|e| format!("Failed writing output file: {e}"))?;
    Ok(())
}

pub fn read_bytes<P: AsRef<Path>>(path: P) -> Result<Vec<u8>, String> {
    let mut f = File::open(path).map_err(|e| format!("Failed opening file: {e}"))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).map_err(|e| format!("Failed reading file: {e}"))?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_v2() {
        let sr = 44100usize;
        let n = sr;
        let mut l = vec![0.0f32; n];
        let mut r = vec![0.0f32; n];
        for i in 0..n {
            let t = i as f32 / sr as f32;
            l[i] = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            r[i] = 0.5 * (2.0 * std::f32::consts::PI * 660.0 * t).sin();
        }
        let wav = WavData { sample_rate: 44100, channels: 2, samples: vec![l, r] };
        let enc = encode_calf(&wav, Profile::Balanced, "roundtrip").unwrap();
        let dec = decode_calf(&enc).unwrap();
        assert_eq!(dec.sample_rate, 44100);
        assert_eq!(dec.channels, 2);
        assert_eq!(dec.samples[0].len(), n);
    }

    #[test]
    fn roundtrip_mono_and_metadata() {
        let sr = 44100usize;
        let n = sr / 2;
        let mono: Vec<f32> = (0..n)
            .map(|i| 0.4 * (2.0 * std::f32::consts::PI * 523.25 * i as f32 / sr as f32).sin())
            .collect();
        let wav = WavData { sample_rate: 44100, channels: 1, samples: vec![mono] };
        let enc = encode_calf(&wav, Profile::Ultra, "Mono Track").unwrap();
        let tagged = set_meta(&enc, "Mono \"Quoted\"", "Art\u{200b}ist", "Album", "Test", 2026, 4).unwrap();
        let info = read_calf_info(&tagged).unwrap();
        assert_eq!(info.channels, 1);
        assert_eq!(info.title, "Mono \"Quoted\"");
        assert_eq!(info.artist, "Art\u{200b}ist");
        assert_eq!(info.year, 2026);
        assert_eq!(info.track, 4);
        let dec = decode_calf(&tagged).unwrap();
        assert_eq!(dec.channels, 1);
        assert_eq!(dec.samples[0].len(), n);
    }

    #[test]
    fn transient_block_switching_quality() {
        let (wav, onsets) = crate::bench::transient_signal(44100, 4);
        let enc = encode_calf(&wav, Profile::Balanced, "transients").unwrap();
        let dec = decode_calf(&enc).unwrap();
        let m = crate::bench::measure(&wav, &dec, Some(&onsets));
        assert!(m.band_err_db < 2.2, "Transient band energy error too high (broken TDAC?): {:.2} dB", m.band_err_db);
        assert!(m.seg_snr_db > 18.0, "Transient segSNR too low: {:.2} dB", m.seg_snr_db);
        assert!(m.pre_echo_db.unwrap_or(0.0) < -21.0, "Pre-echo too high: {:?} dB", m.pre_echo_db);
    }

    #[test]
    fn corrupt_inputs_return_err_not_panic() {
        assert!(read_calf_info(b"").is_err());
        assert!(read_calf_info(b"CAL2").is_err());
        assert!(decode_calf(b"NOPE123456789012345678901234567890").is_err());
        // Zero channels
        let mut bad = vec![0u8; 40];
        bad[0..4].copy_from_slice(b"CAL2");
        bad[4..8].copy_from_slice(&44100u32.to_le_bytes());
        bad[8] = 0; // invalid channels
        assert!(read_calf_info(&bad).is_err());
        assert!(decode_calf(&bad).is_err());
    }
}
