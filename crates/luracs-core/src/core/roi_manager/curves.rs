//! Fitted ROI group curve evaluation and adaptive grid sampling for plot rendering.

use std::collections::HashMap;

use luracs_domain::Spectrum;
use luracs_numerics::{BkgType, ContinuumShape, PeakShape};

use super::RoiManager;

pub(super) const MAX_ROI_CURVE_SEGMENTS: usize = 512;
pub(super) const MIN_ROI_CURVE_SEGMENTS: usize = 128;
const ROI_CURVE_SAMPLES_PER_SIGMA: f64 = 8.0;

/// Evaluated fitted curves for one merged ROI group on a spectrum, ready for plot rendering.
#[derive(Debug, Clone)]
pub struct EvaluatedRoiGroupCurve {
    /// Fitted continuum curve (`Linear`, `Quadratic`, or `Stepped`), `None` when `BkgType::None`.
    pub continuum_y: Option<Vec<f64>>,
    /// Total fitted model (`sum(peaks) + continuum`), scaled by `1 / live_time` when `is_cps`.
    pub total_y: Vec<f64>,
    /// Uniformly sampled x-axis grid spanning `[x_min, x_max]`.
    pub x: Vec<f64>,
    /// Upper bound of the evaluated group region in axis units (`keV` or channels).
    pub x_max: f64,
    /// Lower bound of the evaluated group region in axis units (`keV` or channels).
    pub x_min: f64,
}

impl RoiManager {
    /// Evaluates total fitted curves and continuum curves for every fitted ROI group
    /// on `spectrum` matching `owned_spectrum`, ready for plotting.
    ///
    /// Supports `Gaussian`, `SkewedGaussian` (`Bortel`), `Linear`, `Quadratic`, and
    /// `Stepped` (`Linear + ErfcStep`) continua identically across all frontends.
    #[must_use]
    pub fn evaluate_roi_group_curves(
        &self,
        spectrum: &Spectrum,
        owned_spectrum: Option<&str>,
        is_cps: bool,
    ) -> Vec<EvaluatedRoiGroupCurve> {
        struct GroupAcc {
            continuum: ContinuumShape,
            peaks: Vec<PeakShape>,
            x_max: f64,
            x_min: f64,
        }

        let mut groups: HashMap<(u64, u64), GroupAcc> = HashMap::new();
        let mut resolved_rois: Vec<_> = spectrum.rois.values().collect();
        resolved_rois.sort_by(|lhs, rhs| {
            lhs.roi_bound
                .0
                .total_cmp(&rhs.roi_bound.0)
                .then_with(|| lhs.tag.cmp(&rhs.tag))
        });
        for resolved in resolved_rois {
            let Some(fit) = &resolved.fit else { continue };
            let Some(roi) = self.get_roi(&resolved.tag) else {
                continue;
            };
            if roi.owner_spectrum.as_deref() != owned_spectrum {
                continue;
            }
            let (x_min, x_max) = match (fit.region_lower, fit.region_upper) {
                (Some(lo), Some(hi)) => (lo, hi),
                _ => roi.roi_bound,
            };
            let key = (x_min.to_bits(), x_max.to_bits());
            let entry = groups.entry(key).or_insert_with(|| GroupAcc {
                continuum: ContinuumShape::None,
                peaks: Vec::new(),
                x_max,
                x_min,
            });
            entry.peaks.push(fit.peak);
            if roi.bkg_type != BkgType::None
                && entry.continuum.is_none()
                && !fit.continuum.is_none()
            {
                entry.continuum = fit.continuum.clone();
            }
        }

        let lt = spectrum
            .foreground
            .as_ref()
            .map_or(1.0_f64, |fg| fg.live_time)
            .max(1e-9_f64);
        let scale = if is_cps { 1.0_f64 / lt } else { 1.0_f64 };

        let mut out = Vec::with_capacity(groups.len());
        for group in groups.into_values() {
            if group.peaks.is_empty() {
                continue;
            }
            let x_slice = build_roi_curve_grid(group.x_min, group.x_max, &group.peaks);
            if x_slice.is_empty() {
                continue;
            }
            let mut peaks_y = vec![0.0_f64; x_slice.len()];
            for peak in &group.peaks {
                peak.eval_add_into(&x_slice, &mut peaks_y);
            }
            let mut cont_y = vec![0.0_f64; x_slice.len()];
            group.continuum.eval_into(&x_slice, &mut cont_y);

            let total_y: Vec<f64> = peaks_y
                .iter()
                .zip(cont_y.iter())
                .map(|(&peak_val, &cont_val)| (peak_val + cont_val) * scale)
                .collect();
            let continuum_y = (!group.continuum.is_none()).then(|| {
                cont_y
                    .iter()
                    .map(|&cont_val| cont_val * scale)
                    .collect::<Vec<f64>>()
            });

            out.push(EvaluatedRoiGroupCurve {
                continuum_y,
                total_y,
                x: x_slice,
                x_max: group.x_max,
                x_min: group.x_min,
            });
        }
        out.sort_by(|lhs, rhs| lhs.x_min.total_cmp(&rhs.x_min));
        out
    }
}

/// Build a uniform, bin-independent sampling grid across `[x_min, x_max]` for
/// smooth ROI fit-curve rendering.
///
/// The segment count adapts to the narrowest peak width in `peaks` (targeting
/// at least ~8 samples per $\sigma$) and is clamped to
/// `[MIN_ROI_CURVE_SEGMENTS, MAX_ROI_CURVE_SEGMENTS]`.
pub(super) fn build_roi_curve_grid(x_min: f64, x_max: f64, peaks: &[PeakShape]) -> Vec<f64> {
    if !x_min.is_finite() || !x_max.is_finite() || x_max <= x_min {
        return Vec::new();
    }
    let span = x_max - x_min;
    let min_sigma = peaks
        .iter()
        .map(|peak| match *peak {
            PeakShape::Gaussian { sigma, .. }
            | PeakShape::SkewedGaussian { sigma, .. }
            | PeakShape::Voigt { sigma, .. }
            | PeakShape::CrystalBall { sigma, .. }
            | PeakShape::Hypermet { sigma, .. } => sigma,
        })
        .filter(|sigma| sigma.is_finite() && *sigma > 0.0_f64)
        .fold(f64::INFINITY, f64::min);

    let n_segments = if min_sigma.is_finite() {
        let desired = ((span / min_sigma) * ROI_CURVE_SAMPLES_PER_SIGMA).ceil();
        if desired.is_finite() {
            f64_to_usize_saturating(desired).clamp(MIN_ROI_CURVE_SEGMENTS, MAX_ROI_CURVE_SEGMENTS)
        } else {
            MAX_ROI_CURVE_SEGMENTS
        }
    } else {
        MIN_ROI_CURVE_SEGMENTS
    };

    let inv_n = 1.0_f64 / f64::from(u32::try_from(n_segments).unwrap_or(512));
    (0..=n_segments)
        .map(|idx| {
            if idx == n_segments {
                x_max
            } else {
                span.mul_add(
                    f64::from(u32::try_from(idx).unwrap_or(u32::MAX)) * inv_n,
                    x_min,
                )
            }
        })
        .collect()
}

fn f64_to_usize_saturating(val: f64) -> usize {
    if val.is_nan() || val <= 0.0_f64 {
        return 0;
    }
    if val.is_infinite() {
        return usize::MAX;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return usize::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let val_u64 = if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    };
    usize::try_from(val_u64).unwrap_or(usize::MAX)
}
