//! Local apex refinement, valley-clipped fitting window bounds, and initial
//! Gaussian width (`σ`) estimation.

use super::super::signal_utils::{FWHM_PER_SIGMA, f64_to_usize_saturating, usize_to_f64};

fn estimate_sigma_seed(y_sm: &[f64], y_sm5: &[f64], lo: usize, apex: usize, hi: usize) -> f64 {
    let foot_walk = (hi.saturating_sub(lo) / 2).clamp(15, 90);
    let l_lim = apex.saturating_sub(foot_walk).max(lo);
    let r_lim = apex.saturating_add(foot_walk).min(hi);

    let mut l_foot = apex;
    let mut l_min = y_sm5.get(apex).copied().unwrap_or(0.0_f64);
    let mut jdx = apex;
    while jdx > l_lim {
        jdx = jdx.saturating_sub(1);
        let val = y_sm5.get(jdx).copied().unwrap_or(0.0_f64);
        if val <= l_min {
            l_min = val;
            l_foot = jdx;
        } else if apex.saturating_sub(l_foot) >= 2
            && val > 2.5_f64.mul_add(l_min.abs().max(1.0_f64).sqrt(), l_min)
        {
            break;
        }
    }

    let mut r_foot = apex;
    let mut r_min = y_sm5.get(apex).copied().unwrap_or(0.0_f64);
    for (idx, &val) in y_sm5
        .iter()
        .enumerate()
        .take(r_lim.saturating_add(1))
        .skip(apex.saturating_add(1))
    {
        if val <= r_min {
            r_min = val;
            r_foot = idx;
        } else if r_foot.saturating_sub(apex) >= 2
            && val > 2.5_f64.mul_add(r_min.abs().max(1.0_f64).sqrt(), r_min)
        {
            break;
        }
    }

    let bl_idx = if l_foot < apex { l_foot } else { l_lim };
    let br_idx = if r_foot > apex { r_foot } else { r_lim };
    let base_l = y_sm.get(bl_idx).copied().unwrap_or(0.0_f64);
    let base_r = y_sm.get(br_idx).copied().unwrap_or(0.0_f64);
    let base_ap = if br_idx > bl_idx {
        let frac =
            usize_to_f64(apex.saturating_sub(bl_idx)) / usize_to_f64(br_idx.saturating_sub(bl_idx));
        frac.mul_add(base_r - base_l, base_l)
    } else {
        f64::midpoint(base_l, base_r)
    };
    let y_ap = y_sm.get(apex).copied().unwrap_or(0.0_f64);
    let half_h = 0.5_f64 * (y_ap - base_ap).max(0.5_f64);
    let mut l_hm = apex;
    while l_hm > bl_idx && y_sm.get(l_hm).copied().unwrap_or(0.0_f64) - base_ap > half_h {
        l_hm = l_hm.saturating_sub(1);
    }
    let mut r_hm = apex;
    while r_hm < br_idx && y_sm.get(r_hm).copied().unwrap_or(0.0_f64) - base_ap > half_h {
        r_hm = r_hm.saturating_add(1);
    }
    let fwhm = usize_to_f64(r_hm.saturating_sub(l_hm)).max(1.8_f64);
    let d_min = usize_to_f64(
        apex.saturating_sub(bl_idx)
            .min(br_idx.saturating_sub(apex))
            .max(1),
    );
    (fwhm.min(2.8_f64 * d_min) / FWHM_PER_SIGMA).clamp(0.75_f64, 24.0_f64)
}

fn select_apex(
    y_sm: &[f64],
    left_in: usize,
    centre_in: usize,
    right_in: usize,
    sigma_hint: Option<f64>,
) -> usize {
    let len = y_sm.len();
    let last_idx = len.saturating_sub(1);
    let ap_rad = sigma_hint.map_or(3, |sig| {
        f64_to_usize_saturating((0.8_f64 * sig).ceil().max(1.0_f64))
    });
    let ap_lo = centre_in.saturating_sub(ap_rad).max(left_in);
    let ap_hi = centre_in.saturating_add(ap_rad).min(right_in).min(last_idx);
    // Only shift `apex` away from slope-invariant `centre_in` if `y_sm` has a genuine
    // interior local maximum (prevents sliding up a steep downward Compton continuum!).
    let mut apex = centre_in.clamp(left_in, right_in.min(last_idx));
    let mut best_local_max = f64::NEG_INFINITY;
    for idx in ap_lo..=ap_hi {
        if idx > 0
            && idx.saturating_add(1) < len
            && let (Some(&y_cur), Some(&y_prev), Some(&y_next)) = (
                y_sm.get(idx),
                y_sm.get(idx.saturating_sub(1)),
                y_sm.get(idx.saturating_add(1)),
            )
            && y_cur > y_prev
            && y_cur >= y_next
            && y_cur > best_local_max
        {
            best_local_max = y_cur;
            apex = idx;
        }
    }
    if sigma_hint.is_none() && !best_local_max.is_finite() {
        apex = ap_lo.saturating_add(
            y_sm.get(ap_lo..=ap_hi)
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .max_by(|lhs, rhs| lhs.1.total_cmp(rhs.1))
                .map_or(0, |(off, _)| off),
        );
    }
    apex
}

/// Walk outward from the local apex near `centre` and clip at surrounding valleys,
/// returning `(lo, clipped_l, apex, hi, s_seed)`.
pub(super) fn valley_clip_and_seed(
    y_sm3: &[f64],
    y_sm5: &[f64],
    left_in: usize,
    centre_in: usize,
    right_in: usize,
    sigma_hint: Option<f64>,
) -> (usize, bool, usize, usize, f64) {
    let last_idx = y_sm3.len().saturating_sub(1);
    let y_sm = if right_in.saturating_sub(left_in) < 20 {
        y_sm3
    } else {
        y_sm5
    };
    let apex = select_apex(y_sm, left_in, centre_in, right_in, sigma_hint);
    let y_ap = y_sm.get(apex).copied().unwrap_or(0.0_f64);
    let min_valley_dist = sigma_hint
        .map_or(2, |sig| f64_to_usize_saturating((1.4_f64 * sig).ceil()))
        .max(2);

    let (mut lo, mut clipped_l) = walk_valley_left(y_sm, apex, y_ap, left_in, min_valley_dist);
    let (mut hi, clipped_r) = walk_valley_right(y_sm, apex, y_ap, right_in, min_valley_dist);

    let s_seed = sigma_hint.unwrap_or_else(|| estimate_sigma_seed(y_sm, y_sm5, lo, apex, hi));

    let target_hw = f64_to_usize_saturating((2.8_f64 * s_seed).ceil()).saturating_add(2);
    let min_hw = f64_to_usize_saturating((2.5_f64 * s_seed).ceil()).saturating_add(2);

    if !clipped_l {
        if apex.saturating_sub(lo) < min_hw {
            let exp_l = apex.saturating_sub(target_hw);
            let (nl, ncl) = walk_valley_left(y_sm, apex, y_ap, exp_l, min_valley_dist);
            lo = nl;
            clipped_l = ncl;
        } else if apex.saturating_sub(lo) > target_hw.saturating_add(2) {
            lo = apex.saturating_sub(target_hw);
        }
    }
    if !clipped_r {
        if hi.saturating_sub(apex) < min_hw {
            let exp_r = apex.saturating_add(target_hw).min(last_idx);
            let (nr, _) = walk_valley_right(y_sm, apex, y_ap, exp_r, min_valley_dist);
            hi = nr;
        } else if hi.saturating_sub(apex) > target_hw.saturating_add(2) {
            hi = apex.saturating_add(target_hw).min(last_idx);
        }
    }

    (lo, clipped_l, apex, hi, s_seed)
}

fn walk_valley_left(
    y_sm: &[f64],
    apex: usize,
    y_ap: f64,
    lo_bound: usize,
    min_valley_dist: usize,
) -> (usize, bool) {
    let mut vmin_l = y_ap;
    let mut imin_l = apex;
    let mut rmax_l = y_ap;
    let mut rise_l = 0_usize;
    let mut found_turn_l = false;
    let mut idx = apex;
    while idx > lo_bound {
        idx = idx.saturating_sub(1);
        let yi = y_sm.get(idx).copied().unwrap_or(0.0_f64);
        if apex.saturating_sub(imin_l) < min_valley_dist {
            if yi <= vmin_l {
                vmin_l = yi;
                imin_l = idx;
                rmax_l = yi;
                rise_l = 0;
            }
            continue;
        }
        let prom = (y_ap - vmin_l).max(1.0_f64);
        let noise_step = 4.5_f64 * vmin_l.abs().max(1.0_f64).sqrt();
        let thresh_strict = vmin_l + noise_step.max(0.25_f64 * prom);
        let thresh_crest = vmin_l + noise_step.max(0.04_f64 * prom);
        if rmax_l > thresh_crest && yi < rmax_l {
            found_turn_l = true;
            break;
        }
        if yi <= vmin_l {
            vmin_l = yi;
            imin_l = idx;
            rmax_l = yi;
            rise_l = 0;
            continue;
        }
        rmax_l = rmax_l.max(yi);
        if idx == lo_bound
            && let Some(prev_idx) = idx.checked_sub(1)
            && rmax_l > thresh_crest
            && y_sm.get(prev_idx).copied().unwrap_or(rmax_l) < rmax_l
        {
            found_turn_l = true;
            break;
        }
        if yi > thresh_strict {
            rise_l = rise_l.saturating_add(1);
            if rise_l >= 2 {
                found_turn_l = true;
                break;
            }
        } else {
            rise_l = 0;
        }
    }
    let clipped_l = apex.saturating_sub(imin_l) >= min_valley_dist && found_turn_l;
    let out_l = if clipped_l { imin_l } else { lo_bound };
    (out_l, clipped_l)
}

fn walk_valley_right(
    y_sm: &[f64],
    apex: usize,
    y_ap: f64,
    hi_bound: usize,
    min_valley_dist: usize,
) -> (usize, bool) {
    let len = y_sm.len();
    let mut vmin_r = y_ap;
    let mut imin_r = apex;
    let mut rmax_r = y_ap;
    let mut rise_r = 0_usize;
    let mut found_turn_r = false;
    let hi_lim = hi_bound.min(len.saturating_sub(1));
    for (idx, &yi) in y_sm
        .iter()
        .enumerate()
        .take(hi_lim.saturating_add(1))
        .skip(apex.saturating_add(1))
    {
        if imin_r.saturating_sub(apex) < min_valley_dist {
            if yi <= vmin_r {
                vmin_r = yi;
                imin_r = idx;
                rmax_r = yi;
                rise_r = 0;
            }
            continue;
        }
        let prom = (y_ap - vmin_r).max(1.0_f64);
        let noise_step = 4.5_f64 * vmin_r.abs().max(1.0_f64).sqrt();
        let thresh_strict = vmin_r + noise_step.max(0.25_f64 * prom);
        let thresh_crest = vmin_r + noise_step.max(0.04_f64 * prom);
        if rmax_r > thresh_crest && yi < rmax_r {
            found_turn_r = true;
            break;
        }
        if yi <= vmin_r {
            vmin_r = yi;
            imin_r = idx;
            rmax_r = yi;
            rise_r = 0;
            continue;
        }
        rmax_r = rmax_r.max(yi);
        if idx == hi_lim
            && idx.saturating_add(1) < len
            && rmax_r > thresh_crest
            && y_sm.get(idx.saturating_add(1)).copied().unwrap_or(rmax_r) < rmax_r
        {
            found_turn_r = true;
            break;
        }
        if yi > thresh_strict {
            rise_r = rise_r.saturating_add(1);
            if rise_r >= 2 {
                found_turn_r = true;
                break;
            }
        } else {
            rise_r = 0;
        }
    }
    let clipped_r = imin_r.saturating_sub(apex) >= min_valley_dist && found_turn_r;
    let out_r = if clipped_r { imin_r } else { hi_lim };
    (out_r, clipped_r)
}
