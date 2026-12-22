use super::{FitError, FitterResult, region_dx};
use crate::helpers::searchsorted_left;

pub(super) type InitialGuesses = (Vec<(f64, f64, f64)>, Vec<(f64, f64)>);

struct SeedWindowCtx<'data> {
    dx_reg: f64,
    min_sigma: f64,
    windows: &'data [(f64, f64, usize, usize)],
    x_region: &'data [f64],
    y_gross_region: &'data [f64],
    y_net_region: &'data [f64],
}

pub(super) fn initial_peak_guesses(
    x_region: &[f64],
    y_net_region: &[f64],
    y_gross_region: &[f64],
    bounds: &[(f64, f64)],
) -> FitterResult<InitialGuesses> {
    let mut windows: Vec<(f64, f64, usize, usize)> = Vec::with_capacity(bounds.len());
    for &(bound_lo, bound_hi) in bounds {
        let lower = bound_lo.min(bound_hi);
        let upper = bound_lo.max(bound_hi);
        let pk_lo = searchsorted_left(x_region, lower);
        let pk_hi = searchsorted_left(x_region, upper);
        if pk_lo < pk_hi {
            windows.push((lower, upper, pk_lo, pk_hi));
        }
    }
    if windows.is_empty() {
        return Err(FitError::InvalidInitialParams);
    }

    let dx_reg = region_dx(x_region);
    let min_sigma = (0.25_f64 * dx_reg).max(1e-9_f64);

    let mut guesses: Vec<(f64, f64, f64)> = Vec::with_capacity(windows.len());
    let mut active_bounds: Vec<(f64, f64)> = Vec::with_capacity(windows.len());

    let seed_ctx = SeedWindowCtx {
        dx_reg,
        min_sigma,
        windows: &windows,
        x_region,
        y_gross_region,
        y_net_region,
    };
    for (idx_w, &window) in windows.iter().enumerate() {
        let guess = seed_window_guess(&seed_ctx, idx_w, window)?;
        guesses.push(guess);
        active_bounds.push((window.0, window.1));
    }

    Ok((guesses, active_bounds))
}

fn seed_window_guess(
    ctx: &SeedWindowCtx<'_>,
    idx_w: usize,
    window: (f64, f64, usize, usize),
) -> FitterResult<(f64, f64, f64)> {
    let (lower, upper, pk_lo, pk_hi) = window;
    let span = upper - lower;
    if span <= 0.0_f64 || !span.is_finite() {
        return Err(FitError::InvalidInitialParams);
    }

    let x_peak = ctx
        .x_region
        .get(pk_lo..pk_hi)
        .ok_or(FitError::InvalidInitialParams)?;
    let y_peak = ctx
        .y_net_region
        .get(pk_lo..pk_hi)
        .ok_or(FitError::InvalidInitialParams)?;
    let y_gross = ctx
        .y_gross_region
        .get(pk_lo..pk_hi)
        .ok_or(FitError::InvalidInitialParams)?;
    let n_pk = x_peak.len();

    let this_mid = f64::midpoint(lower, upper);
    let shared_left = ctx
        .windows
        .iter()
        .enumerate()
        .any(|(other_idx, &(ol, ou, _, _))| {
            other_idx != idx_w
                && f64::midpoint(ol, ou) < this_mid
                && ou >= 1.5_f64.mul_add(-ctx.dx_reg, lower)
        });
    let shared_right = ctx
        .windows
        .iter()
        .enumerate()
        .any(|(other_idx, &(ol, ou, _, _))| {
            other_idx != idx_w
                && f64::midpoint(ol, ou) > this_mid
                && ol <= 1.5_f64.mul_add(ctx.dx_reg, upper)
        });

    let (amax_idx, &amax) = y_peak
        .iter()
        .enumerate()
        .max_by(|lhs, rhs| lhs.1.total_cmp(rhs.1))
        .ok_or(FitError::InvalidInitialParams)?;

    let boundary_trapped = n_pk >= 3
        && ((shared_left && amax_idx <= 1) || (shared_right && amax_idx.saturating_add(2) >= n_pk));

    let (amp0, mu0, raw_sigma0) = if boundary_trapped {
        seed_trapped_window(
            x_peak,
            y_peak,
            y_gross,
            (shared_left, shared_right),
            this_mid,
            (lower, upper, span),
            amax,
        )
    } else {
        seed_untrapped_window(
            x_peak,
            y_gross,
            amax_idx,
            amax,
            span,
            shared_left || shared_right,
        )?
    };

    let sigma0 = raw_sigma0.max(ctx.min_sigma);
    if !amp0.is_finite()
        || amp0 < 1e-8_f64
        || !mu0.is_finite()
        || !sigma0.is_finite()
        || sigma0 <= 0.0_f64
    {
        return Err(FitError::InvalidInitialParams);
    }

    Ok((amp0, mu0, sigma0))
}

fn seed_trapped_window(
    x_peak: &[f64],
    y_peak: &[f64],
    y_gross: &[f64],
    shared: (bool, bool),
    this_mid: f64,
    bounds_span: (f64, f64, f64),
    amax: f64,
) -> (f64, f64, f64) {
    let (shared_left, shared_right) = shared;
    let (lower, upper, span) = bounds_span;
    let n_pk = x_peak.len();
    let c_lo = usize::from(shared_left).min(n_pk.saturating_sub(1));
    let c_hi = n_pk
        .saturating_sub(usize::from(shared_right))
        .max(c_lo.saturating_add(1))
        .min(n_pk);
    let (mut wx_sum, mut w_sum) = (0.0_f64, 0.0_f64);
    if let (Some(xs), Some(ys)) = (x_peak.get(c_lo..c_hi), y_peak.get(c_lo..c_hi)) {
        for (&xi, &yi) in xs.iter().zip(ys.iter()) {
            let weight = yi.max(0.0_f64);
            wx_sum = weight.mul_add(xi, wx_sum);
            w_sum += weight;
        }
    }
    let raw_mu = if w_sum > 0.0_f64 {
        wx_sum / w_sum
    } else {
        this_mid
    };
    let mu_seeded = raw_mu.clamp(
        0.20_f64.mul_add(span, lower),
        (-0.20_f64).mul_add(span, upper),
    );
    let near_idx = searchsorted_left(x_peak, mu_seeded).min(n_pk.saturating_sub(1));
    let gross_prom = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - y_gross.iter().copied().fold(f64::INFINITY, f64::min);
    let y_near = y_peak.get(near_idx).copied().unwrap_or(amax);
    let a_seeded = y_near.max(0.45_f64 * amax).max(0.25_f64 * gross_prom);
    (a_seeded, mu_seeded, span / 4.0_f64)
}

fn seed_untrapped_window(
    x_peak: &[f64],
    y_gross: &[f64],
    amax_idx: usize,
    amax: f64,
    span: f64,
    is_shared: bool,
) -> FitterResult<(f64, f64, f64)> {
    let max_gross = y_gross.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_gross = y_gross.iter().copied().fold(f64::INFINITY, f64::min);
    let a_net = if amax > 1e-8_f64 {
        amax
    } else if max_gross > 1e-8_f64 && (max_gross - min_gross) > 1e-8_f64 {
        0.5_f64 * (max_gross - min_gross)
    } else {
        amax
    };
    let sigma_guess = if is_shared {
        span / 4.5_f64
    } else {
        span / 6.0_f64
    };
    let x_at_max = x_peak
        .get(amax_idx)
        .copied()
        .ok_or(FitError::InvalidInitialParams)?;
    Ok((a_net, x_at_max, sigma_guess))
}
