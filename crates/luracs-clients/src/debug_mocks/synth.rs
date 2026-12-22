//! Shared statistical nuclide spectrum sampler for `--debug` mock clients.
//!
//! Accumulates independent random photon events drawn from a realistic
//! photopeak + Compton-continuum + ambient-background CDF over elapsed wall
//! time, so every mocked detector statistically converges to its target
//! nuclide spectrum.

use std::time::Instant;

/// Single gamma emission line `(energy_kev, relative_intensity)`.
#[derive(Debug, Clone, Copy)]
pub(super) struct GammaLine {
    pub(super) energy_kev: f64,
    pub(super) intensity: f64,
}

/// Target nuclide preset with characteristic gamma lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NuclidePreset {
    Am241Cs137,
    Ba133,
    Co60,
    Cs137,
    Cs137Co60,
    Cs137K40,
    Eu152,
    Na22,
}

impl NuclidePreset {
    pub(super) const fn lines(self) -> &'static [GammaLine] {
        match self {
            Self::Cs137 => &[
                GammaLine { energy_kev: 32.1, intensity: 0.12 },
                GammaLine { energy_kev: 661.7, intensity: 1.0 },
            ],
            Self::Co60 => &[
                GammaLine { energy_kev: 1_173.2, intensity: 1.0 },
                GammaLine { energy_kev: 1_332.5, intensity: 1.0 },
            ],
            Self::Ba133 => &[
                GammaLine { energy_kev: 81.0, intensity: 0.55 },
                GammaLine { energy_kev: 276.4, intensity: 0.12 },
                GammaLine { energy_kev: 302.9, intensity: 0.30 },
                GammaLine { energy_kev: 356.0, intensity: 1.0 },
                GammaLine { energy_kev: 383.8, intensity: 0.15 },
            ],
            Self::Eu152 => &[
                GammaLine { energy_kev: 121.8, intensity: 1.0 },
                GammaLine { energy_kev: 244.7, intensity: 0.27 },
                GammaLine { energy_kev: 344.3, intensity: 0.93 },
                GammaLine { energy_kev: 778.9, intensity: 0.45 },
                GammaLine { energy_kev: 964.1, intensity: 0.51 },
                GammaLine { energy_kev: 1_112.1, intensity: 0.48 },
                GammaLine { energy_kev: 1_408.0, intensity: 0.73 },
            ],
            Self::Na22 => &[
                GammaLine { energy_kev: 511.0, intensity: 1.80 },
                GammaLine { energy_kev: 1_274.5, intensity: 1.0 },
            ],
            Self::Cs137K40 => &[
                GammaLine { energy_kev: 661.7, intensity: 1.0 },
                GammaLine { energy_kev: 1_460.8, intensity: 0.55 },
            ],
            Self::Am241Cs137 => &[
                GammaLine { energy_kev: 59.5, intensity: 1.1 },
                GammaLine { energy_kev: 661.7, intensity: 1.0 },
            ],
            Self::Cs137Co60 => &[
                GammaLine { energy_kev: 661.7, intensity: 1.0 },
                GammaLine { energy_kev: 1_173.2, intensity: 0.75 },
                GammaLine { energy_kev: 1_332.5, intensity: 0.75 },
            ],
        }
    }
}

/// Detector calibration and resolution parameters for [`NuclideSampler`].
#[derive(Debug, Clone, Copy)]
pub(super) struct SamplerConfig {
    pub(super) calib: [f64; 3],
    pub(super) channels: usize,
    pub(super) fwhm_at_662_kev: f64,
    pub(super) mean_cps: f64,
    pub(super) nuclide: NuclidePreset,
    pub(super) seed: u64,
}

/// Stateful incremental photon sampler converging to a target nuclide spectrum.
#[derive(Debug)]
pub(super) struct NuclideSampler {
    cdf: Vec<f64>,
    counts: Vec<u32>,
    last_sample_at: Option<Instant>,
    live_time_secs: f64,
    mean_cps: f64,
    pending_counts: f64,
    rng: XorShift64,
}

#[derive(Debug)]
struct XorShift64(u64);

impl XorShift64 {
    const fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_f64(&mut self) -> f64 {
        let top53 = self.next_u64() >> 11_u32;
        let hi = u32::try_from(top53 >> 21_u32).unwrap_or(0);
        let lo = u32::try_from(top53 & 0x001F_FFFF).unwrap_or(0);
        let scaled = f64::from(hi).mul_add(2_097_152.0_f64, f64::from(lo));
        scaled * (1.0_f64 / 9_007_199_254_740_992.0_f64)
    }

    const fn next_u64(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state << 13_u32;
        state ^= state >> 7_u32;
        state ^= state << 17_u32;
        self.0 = state;
        state
    }
}

impl NuclideSampler {
    pub(super) fn clear(&mut self) {
        self.counts.fill(0);
        self.live_time_secs = 0.0_f64;
        self.pending_counts = 0.0_f64;
        self.last_sample_at = Some(Instant::now());
    }

    pub(super) fn counts(&self) -> &[u32] {
        &self.counts
    }

    pub(super) fn counts_f64(&self) -> Vec<f64> {
        self.counts.iter().map(|&val| f64::from(val)).collect()
    }

    pub(super) fn latest_cps(&mut self) -> f64 {
        let jitter = (self.rng.next_f64() - 0.5_f64) * 0.15_f64;
        (self.mean_cps * (1.0_f64 + jitter)).max(0.0_f64)
    }

    pub(super) const fn live_time_secs(&self) -> f64 {
        self.live_time_secs
    }

    pub(super) fn new(cfg: SamplerConfig) -> Self {
        let cdf = build_nuclide_cdf(cfg);
        let mut sampler = Self {
            cdf,
            counts: vec![0_u32; cfg.channels],
            last_sample_at: None,
            live_time_secs: 0.0_f64,
            mean_cps: cfg.mean_cps.max(1.0_f64),
            pending_counts: 0.0_f64,
            rng: XorShift64::new(cfg.seed),
        };
        // Seed 2 seconds of initial counts so plots are immediately populated on connect
        // while continuing to converge smoothly with real elapsed time.
        sampler.sample_dt(2.0_f64);
        sampler.last_sample_at = Some(Instant::now());
        sampler
    }

    pub(super) fn sample_dt(&mut self, dt_secs: f64) {
        if dt_secs <= 0.0_f64 || self.counts.is_empty() || self.cdf.is_empty() {
            return;
        }
        self.live_time_secs += dt_secs;
        let jitter = (self.rng.next_f64() - 0.5_f64).mul_add(0.1_f64, 1.0_f64);
        self.pending_counts += (self.mean_cps * jitter * dt_secs).max(0.0_f64);
        let n_draw = f64_floor_to_usize(self.pending_counts).min(20_000);
        let drawn_f64 = f64::from(u32::try_from(n_draw).unwrap_or(u32::MAX));
        self.pending_counts = (self.pending_counts - drawn_f64).max(0.0_f64);
        for _ in 0..n_draw {
            let u_val = self.rng.next_f64();
            let ch = self.cdf.partition_point(|&cum| cum < u_val);
            let idx = ch.min(self.counts.len().saturating_sub(1));
            if let Some(slot) = self.counts.get_mut(idx) {
                *slot = slot.saturating_add(1);
            }
        }
    }

    pub(super) fn sample_elapsed(&mut self) {
        let now = Instant::now();
        let dt = self.last_sample_at.replace(now).map_or(0.0_f64, |prev| {
            now.saturating_duration_since(prev).as_secs_f64()
        });
        self.sample_dt(dt);
    }

    pub(super) fn total_counts(&self) -> u32 {
        self.counts
            .iter()
            .fold(0_u32, |acc, &val| acc.saturating_add(val))
    }
}

fn build_nuclide_cdf(cfg: SamplerConfig) -> Vec<f64> {
    if cfg.channels == 0 {
        return Vec::new();
    }
    let lines = cfg.nuclide.lines();
    let [a0, a1, a2] = cfg.calib;
    let mut pdf = vec![0.0_f64; cfg.channels];
    let mut total = 0.0_f64;

    for (ch, slot) in pdf.iter_mut().enumerate() {
        let ch_f = f64::from(u32::try_from(ch).unwrap_or(u32::MAX));
        let energy = (a2 * ch_f).mul_add(ch_f, a1.mul_add(ch_f, a0));
        if energy <= 5.0_f64 {
            continue;
        }
        let mut weight = 0.04_f64.mul_add((-energy / 300.0_f64).exp(), 0.002_f64);
        for line in lines {
            weight += line_contribution(energy, *line, cfg.fwhm_at_662_kev);
        }
        *slot = weight.max(0.0_f64);
        total += *slot;
    }

    let inv_total = if total > 0.0_f64 {
        1.0_f64 / total
    } else {
        1.0_f64
    };
    let mut running = 0.0_f64;
    for slot in &mut pdf {
        running = (*slot).mul_add(inv_total, running);
        *slot = running.min(1.0_f64);
    }
    if let Some(last) = pdf.last_mut() {
        *last = 1.0_f64;
    }
    pdf
}

fn f64_floor_to_usize(val: f64) -> usize {
    if !val.is_finite() || val <= 0.0_f64 {
        return 0;
    }
    let clamped = val.floor().min(f64::from(u32::MAX));
    let mut out = 0_u32;
    for bit in (0_u32..32_u32).rev() {
        let candidate = out | (1_u32 << bit);
        if f64::from(candidate) <= clamped {
            out = candidate;
        }
    }
    usize::try_from(out).unwrap_or(usize::MAX)
}

fn line_contribution(energy: f64, line: GammaLine, fwhm_at_662: f64) -> f64 {
    let fwhm = (fwhm_at_662 * (line.energy_kev / 661.7_f64).max(0.08_f64).sqrt()).max(1.2_f64);
    let sigma = fwhm / 2.354_82_f64;
    let dz = (energy - line.energy_kev) / sigma;
    let peak = if dz.abs() < 6.0_f64 {
        line.intensity * (-0.5_f64 * dz * dz).exp() * (4.0_f64 / sigma.sqrt())
    } else {
        0.0_f64
    };
    // Compton edge: E_c = E / (1 + 511 / (2 * E))
    let compton_edge = line.energy_kev / (1.0_f64 + 511.0_f64 / (2.0_f64 * line.energy_kev));
    let compton = if energy < compton_edge {
        line.intensity * 0.08_f64
    } else {
        0.0_f64
    };
    peak + compton
}
