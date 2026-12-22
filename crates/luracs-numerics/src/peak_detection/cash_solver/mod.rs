//! Zero-heap-allocation, stack-solved damped Fisher-scoring solvers for
//! local peak-detection hypothesis models under exact Cash / Baker-Cousins
//! Poisson deviance or weighted Gaussian least squares (Skellam / variance mode):
//!
//! - `H0` ([`fit_null_continuum`]): 2-parameter linear continuum.
//! - `H1` ([`fit_single_gaussian`]): 5-parameter linear continuum + Gaussian.
//! - `H0_quad` / `H1_quad` ([`fit_concave_continuum_rescue`]): 3- vs. 6-parameter
//!   nested concave-up (`b2 >= 0`) quadratic continuum rescue.
//! - `H0_step` ([`fit_step_continuum`]): 4-parameter `erfc` downward Compton-edge step null.
//! - `H1_tail` ([`fit_tailed_single_gaussian`]): 6-parameter left-EMG tailed singlet guard.
//! - `H2` ([`fit_double_gaussian`]): 7-parameter shared-width 2-Gaussian doublet.
//! - `H_K` ([`fit_multi_gaussian`]): `(2K + 3)`-parameter shared-width `K`-Gaussian multiplet (`K = 3, 4`).
//!
//! All `DIM × DIM` Fisher normal equations and per-channel basis terms are evaluated
//! in registers / fixed stack arrays without intermediate `Vec` scratch buffers.

mod concave;
mod continuum;
mod multiplet;
mod primitives;
mod single;

pub(super) use concave::fit_concave_continuum_rescue;
pub(super) use continuum::{fit_null_continuum, fit_step_continuum};
pub(super) use multiplet::{
    DoubleFit, DoubleFitBounds, DoubleFitInit, MultiFit, fit_double_gaussian, fit_multi_gaussian,
};
pub(super) use primitives::{LossMode, solve_linear};
#[cfg(test)]
pub(super) use primitives::{erfc_approx, left_emg_tail};
pub(super) use single::{SingleFit, fit_single_gaussian, fit_tailed_single_gaussian};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concave_continuum_rescue_separates_peak_from_curved_baseline() {
        let u_vals: Vec<f64> = (-12_i32..=12_i32).map(f64::from).collect();
        let y_vals: Vec<f64> = u_vals
            .iter()
            .map(|&ui| {
                let cont = 0.35_f64.mul_add(ui * ui, (-2.5_f64).mul_add(ui, 60.0_f64));
                let peak = 250.0_f64 * (-0.5_f64 * (ui / 1.8_f64).powi(2)).exp();
                cont + peak
            })
            .collect();

        // Short slice returns None
        assert!(
            fit_concave_continuum_rescue(
                u_vals.get(..8).unwrap_or(&[]),
                y_vals.get(..8).unwrap_or(&[]),
                1.8_f64,
                (0.6_f64, 5.0_f64)
            )
            .is_none()
        );

        let (c0_loss, fit, _b2) =
            fit_concave_continuum_rescue(&u_vals, &y_vals, 1.8_f64, (0.6_f64, 5.0_f64))
                .expect("concave continuum rescue should converge on synthetic peak");
        assert!(c0_loss.is_finite() && fit.loss.is_finite());
        assert!(
            c0_loss > fit.loss + 50.0_f64,
            "peak model should improve Cash deviance over H0"
        );
        assert!(fit.mu_u.abs() < 0.5_f64);
        assert!((fit.sigma_u - 1.8_f64).abs() < 0.5_f64);
        assert!(fit.amp > 150.0_f64);
    }
}
