//! Multi-genre SuperFlux onset and tempo-aware beat tracker over an overlapping FFT spectrum.

/// In-place radix-2 Cooley-Tukey FFT (`re.len() == im.len()`, power of two).
pub fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let (ws, wc) = (-std::f32::consts::TAU / len as f32).sin_cos();
        for s in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in s..s + len / 2 {
                let m = k + len / 2;
                let (tr, ti) = (re[m] * cr - im[m] * ci, re[m] * ci + im[m] * cr);
                (re[m], im[m]) = (re[k] - tr, im[k] - ti);
                re[k] += tr;
                im[k] += ti;
                (cr, ci) = (cr * wc - ci * ws, cr * ws + ci * wc);
            }
        }
        len <<= 1;
    }
}

/// Hann-windowed normalized magnitude spectrum (`ring.len() / 2` bins) starting at circular index `at`.
pub fn magnitudes(ring: &[f32], at: usize) -> Vec<f32> {
    let n = ring.len();
    if n < 2 || !n.is_power_of_two() {
        return vec![];
    }
    let mut re: Vec<f32> = (0..n).map(|i| ring[(at + i) % n] * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())).collect();
    let mut im = vec![0f32; n];
    fft(&mut re, &mut im);
    let norm = n as f32 / 4.0;
    (0..n / 2).map(|k| re[k].hypot(im[k]) / norm).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BeatFrame {
    /// Non-zero on a detected rhythmic onset (0.30–1.0).
    pub hit: f32,
    /// Prominent beat punch for physical micro-scale kick (0.0 or 0.40–1.0).
    pub punch: f32,
    /// Fast-decaying envelope following beats (0–1).
    pub pulse: f32,
    /// Smooth ambient musical energy for the album-coloured aura (0–1).
    pub glow: f32,
}

const SUBBANDS: usize = 24;
const HIST: usize = 24;
const TEMPO_LEN: usize = 192;

#[derive(Clone, Debug)]
pub struct BeatTracker {
    primed: bool,
    prev_bands: [f32; SUBBANDS],
    hist: [f32; HIST],
    hist_at: usize,
    hist_len: usize,
    tempo: [f32; TEMPO_LEN],
    tempo_at: usize,
    tempo_len: usize,
    tempo_tick: usize,
    beat_period: f32,
    tempo_conf: f32,
    prev_nov: f32,
    prev2_nov: f32,
    prev_low_ratio: f32,
    peak_flux: f32,
    cooldown: f32,
    pulse: f32,
    glow: f32,
    energy: f32,
}

impl Default for BeatTracker {
    fn default() -> Self {
        Self {
            primed: false,
            prev_bands: [0.0; SUBBANDS],
            hist: [0.0; HIST],
            hist_at: 0,
            hist_len: 0,
            tempo: [0.0; TEMPO_LEN],
            tempo_at: 0,
            tempo_len: 0,
            tempo_tick: 0,
            beat_period: 0.5,
            tempo_conf: 0.0,
            prev_nov: 0.0,
            prev2_nov: 0.0,
            prev_low_ratio: 0.0,
            peak_flux: 0.15,
            cooldown: 0.0,
            pulse: 0.0,
            glow: 0.0,
            energy: 0.0,
        }
    }
}

impl BeatTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Feed one overlapping magnitude spectrum (or `&[]` on silence) taken `dt` seconds after the previous call.
    pub fn step_spectrum(&mut self, mag: &[f32], rate: f32, dt: f32) -> BeatFrame {
        let dt = dt.clamp(0.004, 0.15);
        self.cooldown = (self.cooldown - dt).max(0.0);
        self.pulse *= (-dt / 0.115).exp();
        if self.pulse < 0.005 {
            self.pulse = 0.0;
        }

        let mut cur = [0.0f32; SUBBANDS];
        let raw_energy = if mag.len() >= 4 && rate > 0.0 {
            let n = (mag.len() * 2) as f32;
            let mut sum_sq = 0.0f32;
            for &v in mag {
                sum_sq += v * v;
            }
            // Hann window spreads a pure tone over ~1.5 bins of power.
            let total_rms = (sum_sq / 1.5).sqrt();
            for (m, slot) in cur.iter_mut().enumerate() {
                let f_lo = 40.0 * 250.0f32.powf(m as f32 / SUBBANDS as f32);
                let f_hi = 40.0 * 250.0f32.powf((m + 1) as f32 / SUBBANDS as f32);
                let lo = ((f_lo * n / rate).floor() as usize).clamp(1, mag.len() - 1);
                let hi = ((f_hi * n / rate).ceil() as usize).clamp(lo + 1, mag.len());
                let rms = ((lo..hi).map(|k| mag[k] * mag[k]).sum::<f32>() / (hi - lo) as f32).sqrt();
                // Moderate log compression preserves attacks on brickwalled metal/rap while staying sensitive to quiet acoustics.
                *slot = (1.0 + 25.0 * rms).ln();
            }
            ((1.0 + 8.0 * total_rms).ln() / (1.0f32 + 8.0 * 1.2).ln()).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let tau = if raw_energy > self.energy { 0.08 } else { 0.28 };
        self.energy += (raw_energy - self.energy) * (1.0 - (-dt / tau).exp());
        self.glow = if self.energy < 0.005 { 0.0 } else { self.energy };

        if !self.primed {
            self.prev_bands = cur;
            self.primed = true;
            return BeatFrame { hit: 0.0, punch: 0.0, pulse: self.pulse, glow: self.glow };
        }

        // SuperFlux: compare each subband against the local max of its neighbours in the previous frame
        // so vibrato strings and pitch bends do not generate false beats.
        let mut diff = [0.0f32; SUBBANDS];
        for (m, d) in diff.iter_mut().enumerate() {
            let ref_prev = self.prev_bands[m.saturating_sub(1)].max(self.prev_bands[m]).max(self.prev_bands[(m + 1).min(SUBBANDS - 1)]);
            *d = (cur[m] - ref_prev).max(0.0);
        }
        let top2 = |s: &[f32]| -> f32 {
            let (mut a, mut b) = (0.0f32, 0.0f32);
            for &v in s {
                if v > a {
                    b = a;
                    a = v;
                } else if v > b {
                    b = v;
                }
            }
            (a + b) * 0.5
        };
        let low_mean = diff[0..8].iter().sum::<f32>() / 8.0;
        let mid_mean = diff[8..20].iter().sum::<f32>() / 12.0;
        let low_flux = low_mean * 0.55 + top2(&diff[0..8]) * 0.45;
        let mid_flux = mid_mean * 0.55 + top2(&diff[8..20]) * 0.45;
        let high_flux = diff[20..24].iter().sum::<f32>() / 4.0;
        let novelty = 0.46 * low_flux + 0.48 * mid_flux + 0.06 * high_flux;
        let low_ratio = (low_flux / (low_flux + mid_flux + 1e-4)).clamp(0.0, 1.0);

        // Adaptive median + MAD threshold so a loud kick does not mask the following snare.
        let (med, dev) = if self.hist_len > 0 {
            let mut sorted = [0.0f32; HIST];
            sorted[..self.hist_len].copy_from_slice(&self.hist[..self.hist_len]);
            sorted[..self.hist_len].sort_unstable_by(f32::total_cmp);
            let m = sorted[self.hist_len / 2];
            let d = self.hist[..self.hist_len].iter().map(|v| (v - m).abs()).sum::<f32>() / self.hist_len as f32;
            (m, d)
        } else {
            (0.0, 0.0)
        };
        let threshold = med + 1.45 * dev + 0.035;
        let is_peak = self.prev_nov > self.prev2_nov && self.prev_nov >= novelty;

        let mut hit = 0.0;
        let mut punch = 0.0;
        if self.hist_len >= 6 && is_peak && self.prev_nov > threshold && self.energy > 0.04 && self.cooldown <= 0.0 {
            let excess = self.prev_nov - threshold;
            let norm = (excess / (self.peak_flux * 0.45).max(0.12)).clamp(0.0, 1.0);
            hit = (0.30 + 0.70 * norm).clamp(0.30, 1.0);
            let p = hit * (0.55 + 0.45 * self.prev_low_ratio);
            if p >= 0.40 {
                punch = p.clamp(0.40, 1.0);
            }
            self.pulse = self.pulse.max(hit);
            self.cooldown = self.beat_cooldown();
        }

        self.peak_flux = (self.peak_flux * (-dt / 3.0).exp()).max(self.prev_nov).max(0.15);

        self.hist[self.hist_at] = novelty;
        self.hist_at = (self.hist_at + 1) % HIST;
        self.hist_len = (self.hist_len + 1).min(HIST);

        self.tempo[self.tempo_at] = novelty;
        self.tempo_at = (self.tempo_at + 1) % TEMPO_LEN;
        self.tempo_len = (self.tempo_len + 1).min(TEMPO_LEN);
        self.tempo_tick += 1;
        if self.tempo_tick.is_multiple_of(15) {
            self.update_tempo(dt);
        }

        self.prev2_nov = self.prev_nov;
        self.prev_nov = novelty;
        self.prev_low_ratio = low_ratio;
        self.prev_bands = cur;

        BeatFrame { hit, punch, pulse: self.pulse, glow: self.glow }
    }

    fn beat_cooldown(&self) -> f32 {
        if self.tempo_conf > 0.30 {
            (self.beat_period * 0.45).clamp(0.17, 0.34)
        } else {
            0.21
        }
    }

    fn update_tempo(&mut self, dt: f32) {
        let n = self.tempo_len.min(128);
        if n < 32 {
            return;
        }
        let start = (self.tempo_at + TEMPO_LEN - n) % TEMPO_LEN;
        let mut x = [0.0f32; 128];
        let mut sum = 0.0f32;
        for (i, slot) in x[..n].iter_mut().enumerate() {
            let v = self.tempo[(start + i) % TEMPO_LEN];
            *slot = v;
            sum += v;
        }
        let mean = sum / n as f32;
        let mut var = 0.0f32;
        for v in &mut x[..n] {
            *v -= mean;
            var += *v * *v;
        }
        if var < 1e-4 {
            self.tempo_conf *= 0.85;
            return;
        }
        let min_lag = ((0.32 / dt).round() as usize).max(4);
        let max_lag = ((0.92 / dt).round() as usize).min(n / 2 - 1);
        if min_lag > max_lag {
            return;
        }
        let (mut best_corr, mut best_lag) = (0.0f32, min_lag);
        for lag in min_lag..=max_lag {
            let count = n - lag;
            let mut acc = 0.0f32;
            for i in 0..count {
                acc += x[i] * x[i + lag];
            }
            let corr = (acc / (var * (count as f32 / n as f32))).max(0.0);
            if corr > best_corr {
                best_corr = corr;
                best_lag = lag;
            }
        }
        if best_corr > 0.30 {
            let period = best_lag as f32 * dt;
            self.beat_period = if self.tempo_conf > 0.1 { self.beat_period * 0.65 + period * 0.35 } else { period };
            self.tempo_conf = self.tempo_conf * 0.5 + best_corr * 0.5;
        } else {
            self.tempo_conf *= 0.85;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const RATE: f32 = 48_000.0;
    const N: usize = 2048;
    const HOP: usize = 960; // 20 ms at 48 kHz
    const DT: f32 = HOP as f32 / RATE;

    fn run_pcm(pcm: &[f32]) -> Vec<(f32, BeatFrame)> {
        let mut ring = vec![0.0f32; N];
        let mut at = 0usize;
        let mut fresh = 0usize;
        let mut tracker = BeatTracker::new();
        let mut out = vec![];
        for (i, &s) in pcm.iter().enumerate() {
            ring[at] = s;
            at = (at + 1) % N;
            fresh += 1;
            if fresh >= HOP {
                fresh = 0;
                let mag = magnitudes(&ring, at);
                out.push((i as f32 / RATE, tracker.step_spectrum(&mag, RATE, DT)));
            }
        }
        out
    }

    fn hits_of(frames: &[(f32, BeatFrame)]) -> Vec<f32> {
        frames.iter().filter(|(_, f)| f.hit > 0.0).map(|(t, _)| *t).collect()
    }

    fn add_kick(pcm: &mut [f32], start: usize, amp: f32) {
        let len = (0.14 * RATE) as usize;
        let mut phase = 0.0f32;
        for i in 0..len {
            let idx = start + i;
            if idx >= pcm.len() {
                break;
            }
            let t = i as f32 / RATE;
            let f = 140.0 * (-t / 0.035).exp() + 55.0;
            phase += TAU * f / RATE;
            pcm[idx] += amp * phase.sin() * (-t / 0.055).exp();
        }
    }

    fn add_snare(pcm: &mut [f32], start: usize, amp: f32) {
        let len = (0.10 * RATE) as usize;
        let mut rng = 0x1234_5678u32;
        for i in 0..len {
            let idx = start + i;
            if idx >= pcm.len() {
                break;
            }
            let t = i as f32 / RATE;
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (rng as f32 / u32::MAX as f32) * 2.0 - 1.0;
            let body = (TAU * 190.0 * t).sin() * (-t / 0.030).exp();
            let crack = ((TAU * 1400.0 * t).sin() * 0.4 + noise * 0.6) * (-t / 0.025).exp();
            pcm[idx] += amp * (body * 0.5 + crack * 0.5);
        }
    }

    fn add_hihat(pcm: &mut [f32], start: usize, amp: f32) {
        let len = (0.035 * RATE) as usize;
        for i in 0..len {
            let idx = start + i;
            if idx >= pcm.len() {
                break;
            }
            let t = i as f32 / RATE;
            let s = (TAU * 6800.0 * t).sin() * 0.5 + (TAU * 8300.0 * t).sin() * 0.5;
            pcm[idx] += amp * s * (-t / 0.010).exp();
        }
    }

    #[test]
    fn silence_stays_quiet() {
        let pcm = vec![0.0f32; (2.0 * RATE) as usize];
        let frames = run_pcm(&pcm);
        for (_, f) in frames {
            assert_eq!(f, BeatFrame::default());
        }
    }

    #[test]
    fn rap_and_pop_kick_snare_ignores_fast_hihats() {
        let secs = 6.0f32;
        let mut pcm = vec![0.0f32; (secs * RATE) as usize];
        let beat = 60.0 / 95.0; // ~0.6316 s
        let mut n = 0;
        while (n as f32 * beat) < secs - 0.2 {
            let s = (n as f32 * beat * RATE) as usize;
            if n % 2 == 0 {
                add_kick(&mut pcm, s, 0.75);
            } else {
                add_snare(&mut pcm, s, 0.55);
            }
            n += 1;
        }
        // Continuous 16th-note hi-hats at ~7 kHz.
        let sixteenth = beat / 4.0;
        let mut h = 0;
        while (h as f32 * sixteenth) < secs - 0.05 {
            add_hihat(&mut pcm, (h as f32 * sixteenth * RATE) as usize, 0.16);
            h += 1;
        }

        let frames = run_pcm(&pcm);
        let hits: Vec<f32> = hits_of(&frames).into_iter().filter(|t| *t >= 0.5).collect();
        let expected_beats = ((secs - 0.2 - 0.5) / beat).floor() as usize;
        assert!(hits.len() >= expected_beats - 1 && hits.len() <= expected_beats + 2, "expected ~{expected_beats} beats, got {} hits: {hits:?}", hits.len());
    }

    #[test]
    fn metal_loud_guitar_wall_still_detects_beats() {
        let secs = 5.0f32;
        let total = (secs * RATE) as usize;
        let mut pcm = Vec::with_capacity(total);
        // Brickwalled multi-harmonic distorted guitar bed (A2 power chord).
        for i in 0..total {
            let t = i as f32 / RATE;
            let raw = (TAU * 110.0 * t).sin() + 0.7 * (TAU * 165.0 * t).sin() + 0.6 * (TAU * 220.0 * t).sin() + 0.4 * (TAU * 330.0 * t).sin() + 0.25 * (TAU * 660.0 * t).sin();
            pcm.push((raw * 1.4).tanh() * 0.45);
        }
        // 160 BPM double-time kick + snare over the guitar wall.
        let beat = 60.0 / 160.0;
        let mut n = 0;
        while (n as f32 * beat) < secs - 0.2 {
            let s = (n as f32 * beat * RATE) as usize;
            if n % 2 == 0 {
                add_kick(&mut pcm, s, 0.85);
            } else {
                add_snare(&mut pcm, s, 0.70);
            }
            n += 1;
        }
        // Master soft clip simulating heavy compression.
        for x in &mut pcm {
            *x = (*x * 1.35).tanh() * 0.9;
        }

        let frames = run_pcm(&pcm);
        let hits: Vec<f32> = hits_of(&frames).into_iter().filter(|t| *t >= 0.5).collect();
        let expected = ((secs - 0.2 - 0.5) / beat).floor() as usize;
        assert!(hits.len() >= expected - 2, "expected ~{expected} metal beats over guitar wall, got {}: {hits:?}", hits.len());
    }

    #[test]
    fn classical_piano_chords_and_vibrato_strings() {
        // Part A: Pure vibrato violin (660 Hz +/- 15 Hz at 5.5 Hz) must glow without false beats.
        let v_len = (4.0 * RATE) as usize;
        let mut phase = 0.0f32;
        let mut violin = Vec::with_capacity(v_len);
        for i in 0..v_len {
            let t = i as f32 / RATE;
            let f = 660.0 + 15.0 * (TAU * 5.5 * t).sin();
            phase += TAU * f / RATE;
            let env = (t / 0.3).min(1.0);
            violin.push(0.35 * env * (phase.sin() + 0.35 * (phase * 2.0).sin()));
        }
        let v_frames = run_pcm(&violin);
        let v_hits: Vec<f32> = hits_of(&v_frames).into_iter().filter(|t| *t >= 0.5).collect();
        assert!(v_hits.is_empty(), "vibrato violin produced false beats: {v_hits:?}");
        assert!(v_frames.last().unwrap().1.glow > 0.15, "expected steady glow on violin");

        // Part B: Classical piano chords with zero sub-bass (440-1760 Hz) must trigger hits.
        let p_secs = 4.0f32;
        let mut piano = vec![0.0f32; (p_secs * RATE) as usize];
        let beat = 0.6f32;
        let mut n = 0;
        while (n as f32 * beat) < p_secs - 0.2 {
            let start = (n as f32 * beat * RATE) as usize;
            let freqs = [440.0, 554.37, 659.25, 880.0, 1760.0];
            for i in 0..(0.45 * RATE) as usize {
                let idx = start + i;
                if idx >= piano.len() {
                    break;
                }
                let t = i as f32 / RATE;
                let env = (-t / 0.14).exp() * (t / 0.004).min(1.0);
                let s: f32 = freqs.iter().map(|f| (TAU * f * t).sin()).sum::<f32>() / freqs.len() as f32;
                piano[idx] += 0.55 * env * s;
            }
            n += 1;
        }
        let p_hits: Vec<f32> = hits_of(&run_pcm(&piano)).into_iter().filter(|t| *t >= 0.4).collect();
        let expected = ((p_secs - 0.2 - 0.4) / beat).floor() as usize;
        assert!(p_hits.len() >= expected - 1, "expected ~{expected} piano chord hits, got {}: {p_hits:?}", p_hits.len());
    }

    #[test]
    fn quiet_acoustic_beats_trigger_after_adapting() {
        let secs = 4.5f32;
        let mut pcm = vec![0.0f32; (secs * RATE) as usize];
        let beat = 0.65f32;
        let mut n = 0;
        while (n as f32 * beat) < secs - 0.2 {
            add_kick(&mut pcm, (n as f32 * beat * RATE) as usize, 0.07);
            n += 1;
        }
        let hits: Vec<f32> = hits_of(&run_pcm(&pcm)).into_iter().filter(|t| *t >= 0.5).collect();
        assert!(hits.len() >= 4, "expected quiet acoustic beats to trigger, got {}: {hits:?}", hits.len());
    }

    #[test]
    fn reset_clears_state() {
        let mut t = BeatTracker::new();
        let quiet = vec![0.05f32; N / 2];
        let loud = vec![0.8f32; N / 2];
        for _ in 0..8 {
            t.step_spectrum(&quiet, RATE, DT);
        }
        let active = t.step_spectrum(&loud, RATE, DT);
        assert!(active.glow > 0.0);
        t.reset();
        assert_eq!(t.step_spectrum(&[], RATE, DT), BeatFrame::default());
    }
}
