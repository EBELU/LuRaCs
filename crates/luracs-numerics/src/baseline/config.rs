mod arpls_variance_serde {
    use std::borrow::Borrow;

    use serde::{Deserialize as _, Deserializer, Serializer};

    use super::ArplsVarianceStabilization;

    pub(super) fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<ArplsVarianceStabilization, D::Error>
    where
        D: Deserializer<'de>,
    {
        if bool::deserialize(deserializer)? {
            Ok(ArplsVarianceStabilization::PoissonSqrt)
        } else {
            Ok(ArplsVarianceStabilization::None)
        }
    }

    pub(super) fn serialize<S, V>(value: V, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        V: Borrow<ArplsVarianceStabilization>,
    {
        serializer.serialize_bool(*value.borrow() == ArplsVarianceStabilization::PoissonSqrt)
    }
}

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Non-parametric continuum baseline estimation algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ContinuumMethod {
    /// FWHM-adaptive per-channel `SNIP` peak clipping (Morháč et al. 1997).
    AdaptiveSnip,
    /// Asymmetrically Reweighted Penalized Least Squares (`arPLS`, Baek et al. 2015).
    Arpls,
    /// Adaptive Smoothness Penalized Least Squares (`asPLS`, Zhang et al. 2020).
    Aspls,
    /// Baseline Estimation And Denoising with Sparsity (`BEADS`, Ning et al. 2014).
    Beads,
    /// Wavelet CWT peak-classified Whittaker baseline (`FABC`, Cobas et al. 2006).
    Fabc,
    /// Improved iterative morphological opening (`IMor`, Dai et al. 2018).
    Imor,
    /// 1D morphological opening / Rolling Ball baseline (Sternberg 1983; Kneen & Annegarn 1996).
    RollingBall,
    /// Global Compton / Shirley cumulative step continuum (Shirley 1972).
    ShirleyStep,
    /// Decreasing-window LLS-operator `SNIP` peak clipping (Ryan et al. 1988; Morháč et al. 1997).
    #[default]
    Snip,
}

impl ContinuumMethod {
    /// All supported continuum estimation methods in display order.
    pub const ALL: [Self; 9] = [
        Self::Snip,
        Self::AdaptiveSnip,
        Self::Arpls,
        Self::Aspls,
        Self::RollingBall,
        Self::Imor,
        Self::Fabc,
        Self::Beads,
        Self::ShirleyStep,
    ];

    /// Canonical string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Snip => "SNIP",
            Self::AdaptiveSnip => "Adaptive SNIP",
            Self::Arpls => "arPLS",
            Self::Aspls => "asPLS",
            Self::RollingBall => "Rolling Ball",
            Self::Imor => "IMor",
            Self::Fabc => "FABC",
            Self::Beads => "BEADS",
            Self::ShirleyStep => "Shirley Step",
        }
    }
}

impl fmt::Display for ContinuumMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ContinuumMethod {
    type Err = ContinuumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "snip" => Ok(Self::Snip),
            "adaptive_snip" | "adaptive-snip" | "adaptive snip" => Ok(Self::AdaptiveSnip),
            "arpls" | "ar_pls" | "ar-pls" => Ok(Self::Arpls),
            "aspls" | "as_pls" | "as-pls" => Ok(Self::Aspls),
            "rolling_ball" | "rolling-ball" | "rolling ball" | "rollingball" => {
                Ok(Self::RollingBall)
            }
            "imor" => Ok(Self::Imor),
            "fabc" => Ok(Self::Fabc),
            "beads" => Ok(Self::Beads),
            "shirley" | "shirley_step" | "shirley-step" | "shirley step" => Ok(Self::ShirleyStep),
            _ => Err(ContinuumError::InvalidParameter("unknown continuum method")),
        }
    }
}

/// Variance-stabilization transform applied before `arPLS` / `asPLS` smoothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ArplsVarianceStabilization {
    /// Run `arPLS` / `asPLS` directly on raw counts without square-root transformation.
    None,
    /// Apply `sqrt(y)` before smoothing so noise is homoscedastic, then square the baseline (`z^2`).
    #[default]
    PoissonSqrt,
}

/// Configuration parameters for [`super::estimate_continuum_baseline`] and
/// [`super::subtract_continuum_baseline`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContinuumBaselineConfig {
    /// Multiplier applied to per-channel `FWHM` in [`ContinuumMethod::AdaptiveSnip`] (default `1.5`).
    pub adaptive_snip_fwhm_mult: f64,
    /// Second-difference Whittaker roughness penalty $\lambda > 0$ for `arPLS` / `asPLS` / `FABC` / `BEADS`
    /// (`None` auto-scales with channel count).
    pub arpls_lambda: Option<f64>,
    /// Maximum reweighting iterations for iterative penalized baselines (`arPLS`, `asPLS`, `IMor`, `BEADS`, `ShirleyStep`).
    pub arpls_max_iter: usize,
    /// Relative convergence tolerance for iterative baselines.
    pub arpls_tol: f64,
    /// Scale-equivariant Poisson square-root variance stabilization for `arPLS` / `asPLS`.
    #[serde(rename = "arpls_variance_stabilize", with = "arpls_variance_serde")]
    pub arpls_variance_stabilization: ArplsVarianceStabilization,
    /// Peak-asymmetry parameter $r \ge 1$ for [`ContinuumMethod::Beads`] (default `6.0`).
    pub beads_asymmetry: f64,
    /// Clamp estimated continuum (and subtracted residuals) to `>= 0.0`.
    pub clamp_non_negative: bool,
    /// Maximum `SNIP` clipping half-window in channels (`None` auto-scales with spectrum length).
    pub max_half_window: Option<usize>,
    /// Half-width radius in channels for [`ContinuumMethod::RollingBall`] and [`ContinuumMethod::Imor`]
    /// (`None` auto-scales like [`default_snip_half_window`]).
    pub rolling_ball_radius: Option<usize>,
    /// Apply decreasing window sweep $M \to 1$ in `SNIP` (Morháč et al. 1997).
    pub snip_decreasing: bool,
    /// Apply Log-Log-Square-root (`LLS`) dynamic-range compression in `SNIP` (Ryan et al. 1988).
    pub snip_lls_transform: bool,
}

impl Default for ContinuumBaselineConfig {
    fn default() -> Self {
        Self {
            adaptive_snip_fwhm_mult: 1.5_f64,
            arpls_lambda: None,
            arpls_max_iter: 50,
            arpls_tol: 1e-6_f64,
            arpls_variance_stabilization: ArplsVarianceStabilization::PoissonSqrt,
            beads_asymmetry: 6.0_f64,
            clamp_non_negative: true,
            max_half_window: None,
            rolling_ball_radius: None,
            snip_decreasing: true,
            snip_lls_transform: true,
        }
    }
}

/// Error returned by continuum baseline estimation routines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ContinuumError {
    /// Input spectrum slice is empty.
    #[error("spectrum cannot be empty")]
    EmptySpectrum,
    /// An algorithm hyperparameter was out of range.
    #[error("invalid continuum baseline parameter: {0}")]
    InvalidParameter(&'static str),
    /// Input spectrum contains `NaN` or `±Infinity`.
    #[error("spectrum contains non-finite values")]
    NonFiniteInput,
}

pub(super) fn count_to_f64(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

/// Default `SNIP` clipping half-window (in channels) for an `n_channels` MCA spectrum.
///
/// Scales with channel count (`n_channels / 20`, clamped to `[14, 128]`,
/// and bounded above by `(n_channels - 1) / 2` on tiny arrays) so decreasing-window
/// sweeps (`M -> 1`) strip both wide scintillator multiplets and narrow semiconductor peaks.
#[must_use]
pub fn default_snip_half_window(n_channels: usize) -> usize {
    if n_channels <= 2 {
        return 1;
    }
    let max_valid = (n_channels.saturating_sub(1) / 2).max(1);
    (n_channels / 20).clamp(14, 128).min(max_valid)
}

/// Default `arPLS` Whittaker roughness penalty `lambda` for an `n_channels` MCA spectrum.
///
/// Scales quadratically with channel count (`4e3 * (N / 512)^2`, clamped to `[2e3, 2e7]`),
/// matching practical MCA binning across 256-channel scintillators through 16k-channel `HPGe` spectra.
#[must_use]
pub fn default_arpls_lambda(n_channels: usize) -> f64 {
    let ratio = count_to_f64(n_channels.max(16)) / 512.0_f64;
    (4_000.0_f64 * ratio.powi(2)).clamp(2_000.0_f64, 2e7_f64)
}

pub(super) fn resolve_half_window(
    explicit: Option<usize>,
    n: usize,
) -> Result<usize, ContinuumError> {
    match explicit {
        Some(0) => Err(ContinuumError::InvalidParameter(
            "max_half_window must be >= 1",
        )),
        Some(hw) => Ok(hw.min((n.saturating_sub(1) / 2).max(1))),
        None => Ok(default_snip_half_window(n)),
    }
}

pub(super) fn resolve_lambda(explicit: Option<f64>, n: usize) -> Result<f64, ContinuumError> {
    match explicit {
        Some(lam) if !lam.is_finite() || lam <= 0.0_f64 => Err(ContinuumError::InvalidParameter(
            "arpls_lambda must be finite and > 0",
        )),
        Some(lam) => Ok(lam),
        None => Ok(default_arpls_lambda(n)),
    }
}

pub(super) fn resolve_tol(tol: f64) -> f64 {
    if tol.is_finite() && tol > 0.0_f64 {
        tol
    } else {
        1e-6_f64
    }
}
