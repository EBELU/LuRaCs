//! Statistical background comparison, detection-limit envelopes, matched-filter
//! peak excess, anchor scaling, and gain-drift alignment for gamma-ray spectra.
//!
//! # References
//! - Li, T.-P., & Ma, Y.-Q. (1983), *"Analysis methods for results in gamma-ray
//!   astronomy"*, *Astrophysical Journal* 272, 317–324
//!   (<https://doi.org/10.1086/161295>).
//! - Currie, L. A. (1968), *"Limits for qualitative detection and quantitative
//!   determination. Application to radiochemistry"*, *Anal. Chem.* 40(3), 586–593
//!   (<https://doi.org/10.1021/ac60259a007>).
//! - Mariscotti, M. A. (1967), *"A method for automatic identification of peaks in
//!   the presence of background and its application to spectrum analysis"*,
//!   *Nucl. Instrum. Methods* 50(2), 309–320
//!   (<https://doi.org/10.1016/0029-554X(67)90058-4>).

mod alignment;
mod envelopes;
mod significance;

#[cfg(test)]
mod tests;

pub use alignment::{
    GainDriftAlignment, align_background_gain, compute_anchor_scale, resample_affine_spectrum,
};
pub use envelopes::{background_uncertainty_band, currie_critical_limit, mariscotti_significance};
pub use significance::{
    fg_bg_ratio, li_ma_significance, poisson_z_score, robust_z_score, standard_z_score,
};
