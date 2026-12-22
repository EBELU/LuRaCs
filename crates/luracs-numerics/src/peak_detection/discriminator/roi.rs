//! ROI deduplication, `μ ± 2.5σ + pad` construction, valley/midpoint overlap
//! splitting, and final bounds/overlap invariant enforcement.

use super::super::signal_utils::{f64_to_usize_saturating, usize_to_f64};
use super::{
    MIN_ROI_CHANNELS, ROI_EDGE_PADDING_CHANNELS, ROI_HALF_WIDTH_SIGMA, RejectionCounts,
    ValidatedPeak,
};
use crate::helpers::searchsorted_left;

/// Maximum fraction of the narrower ROI allowed to overlap an already-accepted ROI.
const MAX_OVERLAP_FRACTION: f64 = 0.5;
/// Maximum allowed refined ROI width as a fraction of the full spectrum length.
const MAX_ROI_SPECTRUM_FRACTION: f64 = 0.25;

#[derive(Debug, Clone, Copy)]
struct RawRoi {
    centre: usize,
    is_sub_sparrow: bool,
    left: usize,
    min_lo: Option<usize>,
    mu_x: f64,
    pair_id: Option<usize>,
    right: usize,
}

/// Deduplicate validated peaks strongest-first, construct `μ ± 2.5σ + pad` ROIs,
/// split overlapping adjacent ROIs at their valley (or midpoint for sub-Sparrow blends),
/// and enforce final bounds and overlap invariants.
pub(super) fn build_and_split_rois(
    spectrum_x: &[f64],
    y_sm3: &[f64],
    validated: Vec<ValidatedPeak>,
    rejections: &mut RejectionCounts,
) -> Vec<(usize, usize, usize)> {
    let len = spectrum_x.len();
    let mut raw_rois = dedup_and_build_raw_rois(spectrum_x, validated, rejections);
    split_overlapping_rois(spectrum_x, y_sm3, &mut raw_rois);

    let max_width = f64_to_usize_saturating((usize_to_f64(len) * MAX_ROI_SPECTRUM_FRACTION).ceil())
        .max(MIN_ROI_CHANNELS);
    let mut accepted_fits: Vec<(usize, usize, usize)> = Vec::with_capacity(raw_rois.len());
    for roi in raw_rois {
        let (left, centre, right) = (roi.left, roi.centre, roi.right);
        let width = right.saturating_sub(left);
        if !(left < centre
            && centre < right
            && right < len
            && width >= MIN_ROI_CHANNELS
            && width <= max_width)
        {
            rejections.bad_fit = rejections.bad_fit.saturating_add(1);
            rejections.roi_bounds = rejections.roi_bounds.saturating_add(1);
            continue;
        }
        if overlaps_accepted_roi(&accepted_fits, left, right) {
            rejections.duplicate = rejections.duplicate.saturating_add(1);
            continue;
        }
        accepted_fits.push((left, centre, right));
    }
    accepted_fits
}

fn dedup_and_build_raw_rois(
    spectrum_x: &[f64],
    mut validated: Vec<ValidatedPeak>,
    rejections: &mut RejectionCounts,
) -> Vec<RawRoi> {
    let last_idx = spectrum_x.len().saturating_sub(1);
    validated.sort_by(|lhs, rhs| rhs.score.total_cmp(&lhs.score));
    let mut kept: Vec<ValidatedPeak> = Vec::with_capacity(validated.len());
    for pk in validated {
        let is_dup = kept.iter().any(|existing| {
            if pk.pair_id.is_some() && pk.pair_id == existing.pair_id {
                return false;
            }
            let tol =
                (1.9_f64 * pk.sig_x.min(existing.sig_x)).max(2.2_f64 * pk.dx_c.min(existing.dx_c));
            (pk.mu_x - existing.mu_x).abs() <= tol
        });
        if is_dup {
            rejections.duplicate = rejections.duplicate.saturating_add(1);
        } else {
            kept.push(pk);
        }
    }
    kept.sort_by(|lhs, rhs| lhs.mu_x.total_cmp(&rhs.mu_x));

    kept.iter()
        .map(|pk| {
            let centre = searchsorted_left(spectrum_x, pk.mu_x).min(last_idx);
            let left =
                searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(-pk.sig_x, pk.mu_x))
                    .saturating_sub(ROI_EDGE_PADDING_CHANNELS)
                    .min(centre.saturating_sub(1));
            let right =
                searchsorted_left(spectrum_x, ROI_HALF_WIDTH_SIGMA.mul_add(pk.sig_x, pk.mu_x))
                    .saturating_add(ROI_EDGE_PADDING_CHANNELS)
                    .max(centre.saturating_add(1).min(last_idx))
                    .min(last_idx);
            RawRoi {
                centre,
                is_sub_sparrow: pk.is_sub_sparrow,
                left,
                min_lo: pk.min_lo,
                mu_x: pk.mu_x,
                pair_id: pk.pair_id,
                right,
            }
        })
        .collect()
}

fn overlaps_accepted_roi(
    accepted_fits: &[(usize, usize, usize)],
    left: usize,
    right: usize,
) -> bool {
    accepted_fits.iter().any(|&(al, _, ar)| {
        let inter = ar.min(right).saturating_sub(al.max(left));
        let min_w = ar.saturating_sub(al).min(right.saturating_sub(left)).max(1);
        (usize_to_f64(inter) / usize_to_f64(min_w)) > MAX_OVERLAP_FRACTION
    })
}

fn split_overlapping_rois(spectrum_x: &[f64], y_sm3: &[f64], raw_rois: &mut [RawRoi]) {
    let last_idx = spectrum_x.len().saturating_sub(1);
    for idx in 0..raw_rois.len().saturating_sub(1) {
        let Some((roi_a, roi_b)) = raw_rois
            .get(idx)
            .copied()
            .zip(raw_rois.get(idx.saturating_add(1)).copied())
        else {
            continue;
        };
        if roi_a.right <= roi_b.left || roi_b.centre < roi_a.centre.saturating_add(2) {
            continue;
        }

        let same_sub_sparrow = roi_a.pair_id.is_some()
            && roi_a.pair_id == roi_b.pair_id
            && roi_a.is_sub_sparrow
            && roi_b.is_sub_sparrow;
        let lo_clamp = roi_a.centre.saturating_add(1);
        let hi_clamp = roi_b.centre.saturating_sub(1);
        let split_m = if same_sub_sparrow {
            searchsorted_left(spectrum_x, f64::midpoint(roi_a.mu_x, roi_b.mu_x))
                .clamp(lo_clamp, hi_clamp)
        } else {
            let valley = lo_clamp.saturating_add(
                y_sm3
                    .get(lo_clamp..roi_b.centre)
                    .unwrap_or(&[])
                    .iter()
                    .enumerate()
                    .min_by(|x1, x2| x1.1.total_cmp(x2.1))
                    .map_or(0, |(off, _)| off),
            );
            valley.clamp(lo_clamp, hi_clamp)
        };

        let new_r1 = split_m.saturating_add(1).min(last_idx);
        let new_l2 = split_m;
        let new_l1 = roi_a.left.min(new_r1.saturating_sub(MIN_ROI_CHANNELS));
        let new_r2 = roi_b
            .right
            .max(new_l2.saturating_add(MIN_ROI_CHANNELS).min(last_idx));
        if let Some(slot_a) = raw_rois.get_mut(idx) {
            slot_a.left = new_l1;
            slot_a.right = new_r1;
        }
        if let Some(slot_b) = raw_rois.get_mut(idx.saturating_add(1)) {
            slot_b.left = new_l2;
            slot_b.right = new_r2;
        }
    }

    // Prevent `μ - 2.5σ - 3` from extending leftward past an unaccepted spike/LLD valley
    // when no accepted left-neighbor ROI already clipped `left`.
    for idx in 0..raw_rois.len() {
        let Some(roi) = raw_rois.get(idx).copied() else {
            continue;
        };
        let prev_clear = idx
            .checked_sub(1)
            .and_then(|prev| raw_rois.get(prev))
            .is_none_or(|prev| prev.right <= roi.left);
        if let Some(lo_val) = roi.min_lo
            && lo_val > roi.left
            && lo_val < roi.centre
            && prev_clear
            && let Some(slot) = raw_rois.get_mut(idx)
        {
            slot.left = lo_val;
        }
    }
}
