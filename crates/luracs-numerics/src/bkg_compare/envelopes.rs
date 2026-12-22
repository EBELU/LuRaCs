//! Background uncertainty bands, Currie critical-limit envelopes, and Mariscotti
//! generalized second-difference peak significance.

/// Computes the $\pm k\sigma$ Poisson counting-uncertainty envelope `(lower, upper)` around
/// a displayed background curve `bg_display`.
///
/// `counts_per_unit` converts displayed units back to raw background counts (`1.0` when
/// `bg_display` is raw counts, or `bg_live_time_s / scale` when `bg_display` is scaled CPS).
/// Lower bounds are clamped to `>= 0.0`.
#[must_use]
pub fn background_uncertainty_band(
    bg_display: &[f64],
    counts_per_unit: f64,
    sigma_mult: f64,
) -> (Vec<f64>, Vec<f64>) {
    let n = bg_display.len();
    let sigma_k = if sigma_mult.is_finite() && sigma_mult > 0.0_f64 {
        sigma_mult
    } else {
        1.0_f64
    };
    let cpu = if counts_per_unit.is_finite() && counts_per_unit > 0.0_f64 {
        counts_per_unit
    } else {
        1.0_f64
    };
    let mut lower = Vec::with_capacity(n);
    let mut upper = Vec::with_capacity(n);
    for &bg_val in bg_display {
        if !bg_val.is_finite() || bg_val <= 0.0_f64 {
            lower.push(0.0_f64);
            upper.push(0.0_f64);
            continue;
        }
        let raw_counts = (bg_val * cpu).max(0.0_f64);
        let sigma_display = raw_counts.sqrt() / cpu;
        lower.push(f64::mul_add(sigma_k, -sigma_display, bg_val).max(0.0_f64));
        upper.push(f64::mul_add(sigma_k, sigma_display, bg_val));
    }
    (lower, upper)
}

/// Computes the per-channel Currie (1968) 95% confidence Critical Limit (`L_C`) envelope
/// above the displayed background curve `bg_display`:
///
/// `L_C = B + 1.645 * sqrt(B * (1 + alpha))`.
///
/// Here `alpha_exposure_ratio` is `t_fg / t_bg` for a paired measured
/// background (use `0.0` for a well-known continuum baseline), and `counts_per_unit`
/// converts displayed units to raw foreground-equivalent counts (`1.0` for raw counts,
/// `fg_live_time_s` for CPS).
#[must_use]
pub fn currie_critical_limit(
    bg_display: &[f64],
    counts_per_unit: f64,
    alpha_exposure_ratio: f64,
) -> Vec<f64> {
    const Z_95: f64 = 1.644_853_626_951_472_2;
    let cpu = if counts_per_unit.is_finite() && counts_per_unit > 0.0_f64 {
        counts_per_unit
    } else {
        1.0_f64
    };
    let alpha = if alpha_exposure_ratio.is_finite() && alpha_exposure_ratio >= 0.0_f64 {
        alpha_exposure_ratio
    } else {
        0.0_f64
    };
    let factor = Z_95 * (1.0_f64 + alpha).sqrt();
    bg_display
        .iter()
        .map(|&bg_val| {
            if !bg_val.is_finite() || bg_val < 0.0_f64 {
                return 0.0_f64;
            }
            let raw_b = bg_val * cpu;
            let lc_raw = factor.mul_add(raw_b.max(1.0_f64).sqrt(), raw_b);
            lc_raw / cpu
        })
        .collect()
}

fn convolve_boxcar(kernel: &[f64], box_len: usize, inv_box: f64) -> Vec<f64> {
    let next_len = kernel.len().saturating_add(box_len).saturating_sub(1);
    let mut next = vec![0.0_f64; next_len];
    for (idx, &kv) in kernel.iter().enumerate() {
        if let Some(window) = next.get_mut(idx..idx.saturating_add(box_len)) {
            for slot in window {
                *slot = f64::mul_add(kv, inv_box, *slot);
            }
        }
    }
    next
}

fn build_mariscotti_kernel(clamped_w: usize, iters: usize) -> Vec<f64> {
    // Build exact generalized second-difference kernel by iteratively boxcar-averaging
    // the discrete second difference [1, -2, 1].
    let mut kernel = vec![1.0_f64, -2.0_f64, 1.0_f64];
    let box_len = clamped_w.saturating_mul(2).saturating_add(1);
    let inv_box = 1.0_f64 / f64::from(u32::try_from(box_len).unwrap_or(u32::MAX));
    for _ in 0..iters {
        kernel = convolve_boxcar(&kernel, box_len, inv_box);
    }
    kernel
}

fn mariscotti_window_z(kernel: &[f64], window: &[f64]) -> f64 {
    let mut sum_val = 0.0_f64;
    let mut var = 0.0_f64;
    for (&kv, &y_val) in kernel.iter().zip(window.iter()) {
        if y_val.is_finite() {
            sum_val = f64::mul_add(kv, y_val, sum_val);
            var = f64::mul_add(kv * kv, y_val.max(1.0_f64), var);
        }
    }
    let norm = var.sqrt();
    if norm > 0.0_f64 {
        // Negate because peaks have negative second derivative.
        -sum_val / norm
    } else {
        0.0_f64
    }
}

/// Computes the Mariscotti (1967) zero-area generalized second-difference significance
/// spectrum `Z_i = -S_i(w, z) / F_i(w, z)`.
///
/// Convolving the raw spectrum with a zero-area smoothed second-difference kernel cancels
/// any constant or linear continuum to identically zero while normalizing positive
/// photopeaks to their approximate signal-to-noise ratio in $\sigma$.
#[must_use]
pub fn mariscotti_significance(counts: &[f64], width: usize, iterations: usize) -> Vec<f64> {
    let n = counts.len();
    if n < 5 {
        return vec![0.0_f64; n];
    }
    let clamped_w = width.clamp(1, (n / 4).max(1));
    let iters = iterations.clamp(1, 5);
    let kernel = build_mariscotti_kernel(clamped_w, iters);

    let half = kernel.len() / 2;
    let mut out = vec![0.0_f64; n];
    for (idx, slot) in out.iter_mut().enumerate() {
        if idx < half || idx.saturating_add(half) >= n {
            continue;
        }
        if let Some(window) = counts.get(idx.saturating_sub(half)..=idx.saturating_add(half)) {
            *slot = mariscotti_window_z(&kernel, window);
        }
    }
    out
}
