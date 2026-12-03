use std::f64::consts::PI;

#[derive(Clone, Copy, Debug)]
pub struct Complex {
    pub re: f64,
    pub im: f64,
}

impl Complex {
    #[inline]
    pub fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
    #[inline]
    pub fn add(self, o: Self) -> Self {
        Self { re: self.re + o.re, im: self.im + o.im }
    }
    #[inline]
    pub fn sub(self, o: Self) -> Self {
        Self { re: self.re - o.re, im: self.im - o.im }
    }
    #[inline]
    pub fn mul(self, o: Self) -> Self {
        Self {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
}

/// In-place radix-2 Cooley-Tukey FFT (forward: exp(-2*pi*i*k*n/N)).
pub fn fft_in_place(buf: &mut [Complex]) {
    let n = buf.len();
    debug_assert!(n.is_power_of_two());

    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = -2.0 * PI / (len as f64);
        let wlen = Complex::new(angle.cos(), angle.sin());
        for start in (0..n).step_by(len) {
            let mut w = Complex::new(1.0, 0.0);
            for k in 0..half {
                let u = buf[start + k];
                let v = buf[start + k + half].mul(w);
                buf[start + k] = u.add(v);
                buf[start + k + half] = u.sub(v);
                w = w.mul(wlen);
            }
        }
        len <<= 1;
    }
}

/// Fast MDCT / IMDCT engine using a Vorbis window (exact Princen-Bradley TDAC)
/// and O(N log N) radix-2 FFT.
pub struct MdctEngine {
    pub m: usize,        // hop size (number of spectral bins), e.g. 1024
    pub n: usize,        // window size = 2 * m, e.g. 2048
    pub window: Vec<f64>,
    fwd_pre: Vec<Complex>,
    fwd_post: Vec<Complex>,
    inv_pre: Vec<Complex>,
    inv_post: Vec<Complex>,
}

impl MdctEngine {
    pub fn new(m: usize) -> Self {
        let n = 2 * m;
        assert!(n.is_power_of_two());

        // Vorbis window: w[i] = sin(pi/2 * sin^2(pi * (i + 0.5) / N))
        // Satisfies w[i]^2 + w[i + M]^2 = 1 analytically with -18 dB/oct sidelobes.
        let mut window = Vec::with_capacity(n);
        for i in 0..n {
            let s = (PI * (i as f64 + 0.5) / (n as f64)).sin();
            window.push((0.5 * PI * s * s).sin());
        }

        let n0 = 0.5 + (m as f64) * 0.5;
        let mut fwd_pre = Vec::with_capacity(n);
        for i in 0..n {
            let theta = -PI * (i as f64) / (n as f64);
            fwd_pre.push(Complex::new(theta.cos(), theta.sin()));
        }

        let mut fwd_post = Vec::with_capacity(m);
        for k in 0..m {
            let theta = -PI * n0 * (k as f64 + 0.5) / (m as f64);
            fwd_post.push(Complex::new(theta.cos(), theta.sin()));
        }

        let mut inv_pre = Vec::with_capacity(m);
        for k in 0..m {
            let theta = -PI * n0 * (k as f64) / (m as f64);
            inv_pre.push(Complex::new(theta.cos(), theta.sin()));
        }

        let mut inv_post = Vec::with_capacity(n);
        for i in 0..n {
            let theta = -PI * (i as f64 + n0) / (n as f64);
            inv_post.push(Complex::new(theta.cos(), theta.sin()));
        }

        Self { m, n, window, fwd_pre, fwd_post, inv_pre, inv_post }
    }

    /// Forward MDCT: 2M time samples -> M spectral coefficients (built-in Vorbis window).
    pub fn forward(&self, input: &[f32], out: &mut [f32]) {
        self.forward_windowed(input, &self.window, out);
    }

    /// Forward MDCT with a caller-supplied analysis window (block-switching transitions).
    pub fn forward_windowed(&self, input: &[f32], window: &[f64], out: &mut [f32]) {
        debug_assert_eq!(input.len(), self.n);
        debug_assert_eq!(window.len(), self.n);
        debug_assert_eq!(out.len(), self.m);

        let mut buf = vec![Complex::new(0.0, 0.0); self.n];
        for i in 0..self.n {
            let w_x = (input[i] as f64) * window[i];
            buf[i] = Complex::new(w_x * self.fwd_pre[i].re, w_x * self.fwd_pre[i].im);
        }

        fft_in_place(&mut buf);

        for k in 0..self.m {
            let c = buf[k].mul(self.fwd_post[k]);
            out[k] = c.re as f32;
        }
    }

    /// Inverse MDCT: M spectral coefficients -> 2M windowed time samples (built-in window).
    pub fn inverse(&self, spec: &[f32], out: &mut [f32]) {
        self.inverse_windowed(spec, &self.window, out);
    }

    /// Inverse MDCT with a caller-supplied synthesis window.
    pub fn inverse_windowed(&self, spec: &[f32], window: &[f64], out: &mut [f32]) {
        debug_assert_eq!(spec.len(), self.m);
        debug_assert_eq!(out.len(), self.n);

        let mut buf = vec![Complex::new(0.0, 0.0); self.n];
        for k in 0..self.m {
            let s = spec[k] as f64;
            buf[k] = Complex::new(s * self.inv_pre[k].re, s * self.inv_pre[k].im);
        }

        fft_in_place(&mut buf);

        let scale = 2.0 / (self.m as f64);
        for i in 0..self.n {
            let c = buf[i].mul(self.inv_post[i]);
            out[i] = (c.re * scale * window[i]) as f32;
        }
    }
}

/// Build an asymmetric Vorbis transition window of length `2 * long_m` for block switching
/// between `long_m` (e.g. 1024) and `short_m` (e.g. 256).
/// - `left_short`: true if preceded by a short block (stop / bridge window)
/// - `right_short`: true if followed by a short block (start / bridge window)
/// Satisfies exact Princen-Bradley TDAC with adjacent long and short blocks.
pub fn build_transition_window(
    long_win: &[f64],
    short_win: &[f64],
    long_m: usize,
    short_m: usize,
    left_short: bool,
    right_short: bool,
) -> Vec<f64> {
    debug_assert_eq!(long_win.len(), 2 * long_m);
    debug_assert_eq!(short_win.len(), 2 * short_m);
    debug_assert!(long_m >= short_m && (long_m - short_m) % 2 == 0);

    let pad = (long_m - short_m) / 2;
    let mut w = vec![0.0f64; 2 * long_m];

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
