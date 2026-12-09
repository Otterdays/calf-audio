use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, Default)]
pub struct Complex {
    pub re: f32,
    pub im: f32,
}

impl Complex {
    #[inline(always)]
    pub fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }
    #[inline(always)]
    pub fn add(self, o: Self) -> Self {
        Self { re: self.re + o.re, im: self.im + o.im }
    }
    #[inline(always)]
    pub fn sub(self, o: Self) -> Self {
        Self { re: self.re - o.re, im: self.im - o.im }
    }
    #[inline(always)]
    pub fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
}

/// Fast MDCT / IMDCT engine using a Vorbis window (exact Princen-Bradley TDAC)
/// and an M/2-point complex radix-2 FFT (4x smaller than a 2M-point FFT) with
/// precomputed twiddle and bit-reversal tables.
pub struct MdctEngine {
    pub m: usize,        // hop size (number of spectral bins), e.g. 1024
    pub n: usize,        // window size = 2 * m, e.g. 2048
    pub window: Vec<f32>,
    n4: usize,           // m / 2 = N / 4 (complex FFT length)
    bitrev: Vec<u16>,
    /// Packed radix-2 FFT twiddles per stage: stage of half-size `half` starts at offset `half - 1`.
    fft_twiddles: Vec<Complex>,
    /// Symmetric DCT-IV pre/post twiddles: exp(-i * pi / m * (q + 0.125)), length m / 2.
    dct_twiddles: Vec<Complex>,
}

impl MdctEngine {
    pub fn new(m: usize) -> Self {
        let n = 2 * m;
        assert!(m >= 4 && m.is_power_of_two());
        let n4 = m / 2;

        // Vorbis window: w[i] = sin(pi/2 * sin^2(pi * (i + 0.5) / N))
        // Satisfies w[i]^2 + w[i + M]^2 = 1 analytically with -18 dB/oct sidelobes.
        let mut window = Vec::with_capacity(n);
        for i in 0..n {
            let s = (PI * (i as f64 + 0.5) / (n as f64)).sin();
            window.push((0.5 * PI * s * s).sin() as f32);
        }

        // Precompute bit-reversal table for length n4
        let bits = n4.trailing_zeros();
        let mut bitrev = Vec::with_capacity(n4);
        for i in 0..n4 {
            bitrev.push((i.reverse_bits() >> (usize::BITS - bits)) as u16);
        }

        // Precompute radix-2 forward FFT twiddles for all stages: total n4 - 1 entries.
        let mut fft_twiddles = Vec::with_capacity(n4);
        let mut half = 1usize;
        while half < n4 {
            let len = half << 1;
            let step = -2.0 * PI / (len as f64);
            for k in 0..half {
                let angle = step * (k as f64);
                fft_twiddles.push(Complex::new(angle.cos() as f32, angle.sin() as f32));
            }
            half <<= 1;
        }

        // Precompute symmetric DCT-IV twiddles: exp(-i * (pi / m) * (q + 0.125))
        let mut dct_twiddles = Vec::with_capacity(n4);
        for q in 0..n4 {
            let theta = -PI * (q as f64 + 0.125) / (m as f64);
            dct_twiddles.push(Complex::new(theta.cos() as f32, theta.sin() as f32));
        }

        Self {
            m,
            n,
            window,
            n4,
            bitrev,
            fft_twiddles,
            dct_twiddles,
        }
    }

    #[inline]
    fn fft_n4(&self, buf: &mut [Complex]) {
        let n4 = self.n4;
        debug_assert_eq!(buf.len(), n4);

        // Bit-reversal permutation
        for i in 0..n4 {
            let j = self.bitrev[i] as usize;
            if i < j {
                buf.swap(i, j);
            }
        }

        // Radix-2 butterflies using precomputed twiddle table
        let mut half = 1usize;
        let mut tw_off = 0usize;
        while half < n4 {
            let len = half << 1;
            let tw = &self.fft_twiddles[tw_off..tw_off + half];
            for chunk in buf.chunks_exact_mut(len) {
                let (lo, hi) = chunk.split_at_mut(half);
                for k in 0..half {
                    let u = lo[k];
                    let v = hi[k].mul(tw[k]);
                    lo[k] = u.add(v);
                    hi[k] = u.sub(v);
                }
            }
            tw_off += half;
            half = len;
        }
    }

    /// Forward MDCT: 2M time samples -> M spectral coefficients (built-in Vorbis window).
    pub fn forward(&self, input: &[f32], out: &mut [f32]) {
        self.forward_windowed(input, &self.window, out);
    }

    /// Forward MDCT with a caller-supplied analysis window (block-switching transitions).
    /// Computes the exact MDCT via folding to an M-point DCT-IV and an M/2-point complex FFT.
    pub fn forward_windowed(&self, input: &[f32], window: &[f32], out: &mut [f32]) {
        debug_assert_eq!(input.len(), self.n);
        debug_assert_eq!(window.len(), self.n);
        debug_assert_eq!(out.len(), self.m);

        if self.n4 <= 512 {
            let mut stack_buf = [Complex::default(); 512];
            self.forward_inner(input, window, out, &mut stack_buf[..self.n4]);
        } else {
            let mut heap_buf = vec![Complex::default(); self.n4];
            self.forward_inner(input, window, out, &mut heap_buf);
        }
    }

    #[inline]
    fn forward_inner(&self, input: &[f32], window: &[f32], out: &mut [f32], z: &mut [Complex]) {
        let m = self.m;
        let n4 = self.n4;
        let n34 = 3 * n4;

        // Fold windowed 2M input directly into complex M/2 pre-twiddled vector:
        //   u[t]         = -x[3*N4 - 1 - t] - x[3*N4 + t]   for t in 0..N4
        //   u[M - 1 - t] =  x[N4 - 1 - t]   - x[N4 + t]     for t in 0..N4
        // Pack (u[2q], u[M - 1 - 2q]) for q in 0..N4:
        //   For q < N4/2: 2q < N4 (in first half of u), M - 1 - 2q >= N4 (in second half of u)
        //   For q >= N4/2: 2q >= N4 (in second half of u), M - 1 - 2q < N4 (in first half of u)
        let n8 = n4 / 2;
        for q in 0..n8 {
            let t = 2 * q;
            let re = -input[n34 - 1 - t] * window[n34 - 1 - t] - input[n34 + t] * window[n34 + t];
            let im = input[n4 - 1 - t] * window[n4 - 1 - t] - input[n4 + t] * window[n4 + t];
            z[q] = Complex::new(re, im).mul(self.dct_twiddles[q]);
        }
        for q in n8..n4 {
            let t = m - 1 - 2 * q; // t in 0..N4 (odd indices)
            let re = input[n4 - 1 - t] * window[n4 - 1 - t] - input[n4 + t] * window[n4 + t];
            let im = -input[n34 - 1 - t] * window[n34 - 1 - t] - input[n34 + t] * window[n34 + t];
            z[q] = Complex::new(re, im).mul(self.dct_twiddles[q]);
        }

        self.fft_n4(z);

        for r in 0..n4 {
            let c = z[r].mul(self.dct_twiddles[r]);
            out[2 * r] = c.re;
            out[m - 1 - 2 * r] = -c.im;
        }
    }

    /// Inverse MDCT: M spectral coefficients -> 2M windowed time samples (built-in window).
    pub fn inverse(&self, spec: &[f32], out: &mut [f32]) {
        self.inverse_windowed(spec, &self.window, out);
    }

    /// Inverse MDCT with a caller-supplied synthesis window.
    pub fn inverse_windowed(&self, spec: &[f32], window: &[f32], out: &mut [f32]) {
        debug_assert_eq!(spec.len(), self.m);
        debug_assert_eq!(window.len(), self.n);
        debug_assert_eq!(out.len(), self.n);

        if self.n4 <= 512 {
            let mut stack_buf = [Complex::default(); 512];
            self.inverse_inner(spec, window, out, &mut stack_buf[..self.n4]);
        } else {
            let mut heap_buf = vec![Complex::default(); self.n4];
            self.inverse_inner(spec, window, out, &mut heap_buf);
        }
    }

    #[inline]
    fn inverse_inner(&self, spec: &[f32], window: &[f32], out: &mut [f32], z: &mut [Complex]) {
        let m = self.m;
        let n4 = self.n4;
        let n34 = 3 * n4;
        let scale = 2.0 / (m as f32);

        // Pre-twiddle spectral coefficients for length-M DCT-IV
        for q in 0..n4 {
            let re = spec[2 * q];
            let im = spec[m - 1 - 2 * q];
            z[q] = Complex::new(re, im).mul(self.dct_twiddles[q]);
        }

        self.fft_n4(z);

        // Post-twiddle and unfold directly into windowed 2M time-domain output:
        //   u[2r]          =  c.re * scale
        //   u[M - 1 - 2r]  = -c.im * scale
        let n8 = n4 / 2;
        for r in 0..n8 {
            let c = z[r].mul(self.dct_twiddles[r]);
            let u_lo = c.re * scale;      // u[2r], 2r < N4
            let u_hi = -c.im * scale;     // u[M - 1 - 2r]
            let t = 2 * r;
            out[n4 - 1 - t] = u_hi * window[n4 - 1 - t];
            out[n4 + t] = -u_hi * window[n4 + t];
            out[n34 - 1 - t] = -u_lo * window[n34 - 1 - t];
            out[n34 + t] = -u_lo * window[n34 + t];
        }
        for r in n8..n4 {
            let c = z[r].mul(self.dct_twiddles[r]);
            let u_hi = c.re * scale;      // u[2r] = u[M - 1 - t]
            let u_lo = -c.im * scale;     // u[M - 1 - 2r] = u[t]
            let t = m - 1 - 2 * r;
            out[n4 - 1 - t] = u_hi * window[n4 - 1 - t];
            out[n4 + t] = -u_hi * window[n4 + t];
            out[n34 - 1 - t] = -u_lo * window[n34 - 1 - t];
            out[n34 + t] = -u_lo * window[n34 + t];
        }
    }
}

/// Build an asymmetric Vorbis transition window of length `2 * long_m` for block switching
/// between `long_m` (e.g. 1024) and `short_m` (e.g. 256).
/// - `left_short`: true if preceded by a short block (stop / bridge window)
/// - `right_short`: true if followed by a short block (start / bridge window)
/// Satisfies exact Princen-Bradley TDAC with adjacent long and short blocks.
pub fn build_transition_window(
    long_win: &[f32],
    short_win: &[f32],
    long_m: usize,
    short_m: usize,
    left_short: bool,
    right_short: bool,
) -> Vec<f32> {
    debug_assert_eq!(long_win.len(), 2 * long_m);
    debug_assert_eq!(short_win.len(), 2 * short_m);
    debug_assert!(long_m >= short_m && (long_m - short_m) % 2 == 0);

    let pad = (long_m - short_m) / 2;
    let mut w = vec![0.0f32; 2 * long_m];

    // Left half [0 .. long_m]
    if left_short {
        // [0..pad] = 0.0
        w[pad..pad + short_m].copy_from_slice(&short_win[0..short_m]);
        for v in &mut w[pad + short_m..long_m] {
            *v = 1.0;
        }
    } else {
        w[0..long_m].copy_from_slice(&long_win[0..long_m]);
    }

    // Right half [long_m .. 2*long_m]
    if right_short {
        for v in &mut w[long_m..long_m + pad] {
            *v = 1.0;
        }
        w[long_m + pad..long_m + pad + short_m].copy_from_slice(&short_win[short_m..2 * short_m]);
        // [long_m + pad + short_m .. 2*long_m] = 0.0
    } else {
        w[long_m..2 * long_m].copy_from_slice(&long_win[long_m..2 * long_m]);
    }

    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mdct_matches_naive_reference() {
        let m = 64;
        let n = 2 * m;
        let engine = MdctEngine::new(m);
        let input: Vec<f32> = (0..n).map(|i| (i as f32 * 0.37).sin() + 0.5 * (i as f32 * 1.13).cos()).collect();

        let mut fast_spec = vec![0.0f32; m];
        engine.forward(&input, &mut fast_spec);

        let n0 = 0.5 + (m as f64) * 0.5;
        let mut ref_spec = vec![0.0f32; m];
        for k in 0..m {
            let mut sum = 0.0f64;
            for j in 0..n {
                let w_x = (input[j] as f64) * (engine.window[j] as f64);
                let angle = PI / (m as f64) * (j as f64 + n0) * (k as f64 + 0.5);
                sum += w_x * angle.cos();
            }
            ref_spec[k] = sum as f32;
        }

        let max_fwd_err = fast_spec.iter().zip(ref_spec.iter()).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_fwd_err < 1e-4, "Forward MDCT mismatch vs naive reference: {max_fwd_err}");

        let mut fast_time = vec![0.0f32; n];
        engine.inverse(&ref_spec, &mut fast_time);

        let mut ref_time = vec![0.0f32; n];
        for j in 0..n {
            let mut sum = 0.0f64;
            for k in 0..m {
                let angle = PI / (m as f64) * (j as f64 + n0) * (k as f64 + 0.5);
                sum += (ref_spec[k] as f64) * angle.cos();
            }
            ref_time[j] = (sum * (2.0 / m as f64) * (engine.window[j] as f64)) as f32;
        }

        let max_inv_err = fast_time.iter().zip(ref_time.iter()).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_inv_err < 1e-4, "Inverse MDCT mismatch vs naive reference: {max_inv_err}");
    }

    #[test]
    fn test_mdct_tdac_perfect_reconstruction() {
        let m = 1024;
        let engine = MdctEngine::new(m);
        let total = m * 6;
        let mut signal = vec![0.0f32; total];
        for i in 0..total {
            let t = i as f32 / 44100.0;
            signal[i] = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                + 0.3 * (2.0 * std::f32::consts::PI * 1320.0 * t).cos();
        }

        let mut recon = vec![0.0f32; total];
        let mut spec = vec![0.0f32; m];
        let mut time_block = vec![0.0f32; 2 * m];

        for frame in 0..5 {
            let start = frame * m;
            engine.forward(&signal[start..start + 2 * m], &mut spec);
            engine.inverse(&spec, &mut time_block);
            for i in 0..2 * m {
                recon[start + i] += time_block[i];
            }
        }

        // Check interior frames (where both halves overlap)
        let mut max_err = 0.0f32;
        for i in m..(total - m) {
            let err = (signal[i] - recon[i]).abs();
            if err > max_err {
                max_err = err;
            }
        }
        assert!(max_err < 1e-5, "TDAC reconstruction error too high: {}", max_err);
    }

    #[test]
    fn test_mdct_block_switching_tdac_perfect_reconstruction() {
        let lm = 1024usize;
        let sm = 256usize;
        let pad = (lm - sm) / 2;
        let long_eng = MdctEngine::new(lm);
        let short_eng = MdctEngine::new(sm);
        let win_start = build_transition_window(&long_eng.window, &short_eng.window, lm, sm, false, true);
        let win_stop = build_transition_window(&long_eng.window, &short_eng.window, lm, sm, true, false);
        let win_bridge = build_transition_window(&long_eng.window, &short_eng.window, lm, sm, true, true);

        // Sequence of slots: 0=Long, 1=Start, 2=4xShort, 3=Bridge, 4=4xShort, 5=Stop, 6=Long
        let num_slots = 7usize;
        let total = (num_slots + 1) * lm;
        let mut signal = vec![0.0f32; total];
        for i in 0..total {
            let t = i as f32 / 44100.0;
            signal[i] = 0.4 * (2.0 * std::f32::consts::PI * 330.0 * t).sin()
                + 0.35 * (2.0 * std::f32::consts::PI * 1760.0 * t).cos()
                + if i >= 2 * lm + 500 && i < 2 * lm + 650 { 0.25 } else { 0.0 };
        }

        let mut recon = vec![0.0f32; total];
        let mut spec_l = vec![0.0f32; lm];
        let mut tb_l = vec![0.0f32; 2 * lm];
        let mut spec_s = vec![0.0f32; sm];
        let mut tb_s = vec![0.0f32; 2 * sm];

        let slot_short = [false, false, true, false, true, false, false];
        for s in 0..num_slots {
            let pos = s * lm;
            if slot_short[s] {
                for k in 0..(lm / sm) {
                    let st = pos + pad + k * sm;
                    short_eng.forward(&signal[st..st + 2 * sm], &mut spec_s);
                    short_eng.inverse(&spec_s, &mut tb_s);
                    for i in 0..2 * sm {
                        recon[st + i] += tb_s[i];
                    }
                }
            } else {
                let prev_s = s > 0 && slot_short[s - 1];
                let next_s = s + 1 < num_slots && slot_short[s + 1];
                let win = match (prev_s, next_s) {
                    (false, false) => &long_eng.window,
                    (false, true) => &win_start,
                    (true, false) => &win_stop,
                    (true, true) => &win_bridge,
                };
                long_eng.forward_windowed(&signal[pos..pos + 2 * lm], win, &mut spec_l);
                long_eng.inverse_windowed(&spec_l, win, &mut tb_l);
                for i in 0..2 * lm {
                    recon[pos + i] += tb_l[i];
                }
            }
        }

        let mut max_err = 0.0f32;
        for i in lm..(total - lm) {
            let err = (signal[i] - recon[i]).abs();
            if err > max_err {
                max_err = err;
            }
        }
        assert!(max_err < 1e-5, "Block-switching TDAC error too high: {}", max_err);
    }
}
