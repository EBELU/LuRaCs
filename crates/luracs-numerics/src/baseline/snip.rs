use super::config::{ContinuumBaselineConfig, ContinuumError, count_to_f64, resolve_half_window};

fn round_non_neg_usize(val: f64) -> usize {
    if val.is_nan() || val < 0.5_f64 {
        return 0_usize;
    }
    if val.is_infinite() {
        return usize::MAX;
    }
    let rounded = val.round();
    let bits = rounded.to_bits();
    let exp = ((bits >> 52_u32) & 0x7ff_u64).saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return usize::MAX;
    }
    let mantissa = (bits & 0x000f_ffff_ffff_ffff_u64) | (1_u64 << 52_u32);
    let int_val = if exp <= 52_u64 {
        mantissa >> 52_u64.saturating_sub(exp)
    } else {
        mantissa << exp.saturating_sub(52_u64)
    };
    usize::try_from(int_val).unwrap_or(usize::MAX)
}

fn lls_forward(val: f64) -> f64 {
    (val.max(0.0_f64) + 1.0_f64).sqrt().ln_1p().ln_1p()
}

fn lls_inverse(val: f64) -> f64 {
    let e1 = val.exp_m1();
    let inner = e1.exp_m1().max(0.0_f64);
    inner.mul_add(inner, -1.0_f64).max(0.0_f64)
}

pub(super) fn estimate_default_adaptive_snip(
    y: &[f64],
    config: &ContinuumBaselineConfig,
) -> Result<Vec<f64>, ContinuumError> {
    let hw_max = resolve_half_window(config.max_half_window, y.len())?;
    // Default sqrt(E) channel-width profile when no instrument resolution curve is supplied.
    let n_f = count_to_f64(y.len());
    let hw_f = count_to_f64(hw_max);
    let fwhm_ch: Vec<f64> = (0..y.len())
        .map(|idx| {
            let frac = (count_to_f64(idx.saturating_add(1)) / n_f).sqrt();
            (frac * hw_f).max(2.0_f64)
        })
        .collect();
    Ok(adaptive_snip_impl(
        y,
        &fwhm_ch,
        config.adaptive_snip_fwhm_mult,
        config.snip_lls_transform,
    ))
}

pub(super) fn adaptive_snip_impl(
    y: &[f64],
    fwhm_channels: &[f64],
    mult: f64,
    use_lls: bool,
) -> Vec<f64> {
    let n = y.len();
    let mult_k = if mult.is_finite() && mult > 0.0_f64 {
        mult
    } else {
        1.5_f64
    };
    let max_valid = (n.saturating_sub(1) / 2).max(1);
    let per_ch_max: Vec<usize> = fwhm_channels
        .iter()
        .map(|&fw| {
            let rad = if fw.is_finite() && fw > 0.0_f64 {
                round_non_neg_usize(fw * mult_k)
            } else {
                2_usize
            };
            rad.clamp(1, max_valid)
        })
        .collect();
    let global_max = per_ch_max.iter().copied().max().unwrap_or(1);

    let mut work: Vec<f64> = if use_lls {
        y.iter().map(|&val| lls_forward(val)).collect()
    } else {
        y.to_vec()
    };
    let mut next = work.clone();

    for half_w in (1..=global_max).rev() {
        for (idx, ((&cur, &ch_max), next_slot)) in work
            .iter()
            .zip(per_ch_max.iter())
            .zip(next.iter_mut())
            .enumerate()
        {
            if half_w <= ch_max
                && idx >= half_w
                && let (Some(&left), Some(&right)) = (
                    work.get(idx.saturating_sub(half_w)),
                    work.get(idx.saturating_add(half_w)),
                )
            {
                let avg = f64::midpoint(left, right);
                *next_slot = cur.min(avg);
                continue;
            }
            *next_slot = cur;
        }
        std::mem::swap(&mut work, &mut next);
    }

    if use_lls {
        work.into_iter().map(lls_inverse).collect()
    } else {
        work
    }
}
