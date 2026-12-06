//! Pure-Rust iterative Levenberg-Marquardt least-squares solver (`leastsq`),
//! extracted from `rsplot` (silx `leastsq.py` port, MIT/Apache-2.0) so
//! `luracs-numerics` stays 100% GUI- and desktop-dependency-free.

/// Default `deltachi` (relative chi-square decrement, in percent) that stops
/// the LM iteration when an accepted step improves chi-square by less than this.
pub const DEFAULT_DELTACHI: f64 = 0.001;

/// Failure reasons returned by [`leastsq`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeastSqError {
    LengthMismatch,
    NoFreeParameters,
    NotEnoughData,
    NonFinite,
    SingularMatrix,
}

/// Converged result of [`leastsq`].
#[derive(Debug, Clone)]
pub struct LeastSqResult {
    pub parameters: Vec<f64>,
    pub covariance: Vec<Vec<f64>>,
    pub uncertainties: Vec<f64>,
    pub chisq: f64,
    pub reduced_chisq: Option<f64>,
    pub niter: usize,
    pub nfev: usize,
}

/// Invert a square row-major matrix via Gauss-Jordan elimination with partial pivoting.
fn invert_matrix(m: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = m.len();
    if n == 0 {
        return Some(Vec::new());
    }
    let mut a: Vec<Vec<f64>> = Vec::with_capacity(n);
    for (i, row) in m.iter().enumerate() {
        if row.len() != n {
            return None;
        }
        let mut aug = row.clone();
        aug.extend((0..n).map(|j| if i == j { 1.0 } else { 0.0 }));
        a.push(aug);
    }
    for col in 0..n {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            let v = row[col].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if best == 0.0 {
            return None;
        }
        a.swap(col, pivot);
        let pivot_val = a[col][col];
        for v in &mut a[col] {
            *v /= pivot_val;
        }
        let pivot_row = a[col].clone();
        for (r, row) in a.iter_mut().enumerate() {
            if r == col {
                continue;
            }
            let factor = row[col];
            if factor != 0.0 {
                for (cell, &pv) in row.iter_mut().zip(pivot_row.iter()) {
                    *cell = f64::mul_add(factor, -pv, *cell);
                }
            }
        }
    }
    let inv = a.into_iter().map(|row| row[n..].to_vec()).collect();
    Some(inv)
}

/// Run an iterative Levenberg-Marquardt least-squares fit (unconstrained path).
#[allow(clippy::too_many_arguments)]
pub fn leastsq<F>(
    model: F,
    xdata: &[f64],
    ydata: &[f64],
    p0: &[f64],
    sigma: Option<&[f64]>,
    max_iter: usize,
    deltachi: f64,
    left_derivative: bool,
) -> Result<LeastSqResult, LeastSqError>
where
    F: Fn(&[f64], &[f64]) -> Vec<f64>,
{
    if xdata.len() != ydata.len() {
        return Err(LeastSqError::LengthMismatch);
    }
    let n_param = p0.len();
    if n_param == 0 {
        return Err(LeastSqError::NoFreeParameters);
    }
    let m = ydata.len();
    if m < n_param {
        return Err(LeastSqError::NotEnoughData);
    }
    if xdata.iter().chain(ydata.iter()).any(|v| !v.is_finite()) {
        return Err(LeastSqError::NonFinite);
    }
    let weight0: Vec<f64> = match sigma {
        Some(s) => {
            if s.len() != m {
                return Err(LeastSqError::LengthMismatch);
            }
            if s.iter().any(|v| !v.is_finite()) {
                return Err(LeastSqError::NonFinite);
            }
            s.iter()
                .map(|&sv| {
                    let denom = if sv == 0.0 { 1.0 } else { sv };
                    let w = 1.0 / denom;
                    w * w
                })
                .collect()
        }
        None => vec![1.0; m],
    };

    let epsfcn = f64::EPSILON;
    let sqrt_epsfcn = epsfcn.sqrt();

    let mut fittedpar = p0.to_vec();
    let mut flambda = 0.001_f64;
    let mut iiter = max_iter as i64;
    let mut last_evaluation: Option<Vec<f64>> = None;
    let mut iteration_counter: usize = 0;
    let mut nfev: usize = 0;

    let mut chisq0: f64;
    let mut alpha0: Vec<Vec<f64>> = vec![vec![0.0; n_param]; n_param];

    while iiter > 0 {
        iteration_counter += 1;

        let yfit0 = last_evaluation.as_ref().map_or_else(
            || {
                let ev = model(xdata, &fittedpar);
                nfev += 1;
                ev
            },
            |ev| ev.clone(),
        );

        let delta: Vec<f64> = fittedpar
            .iter()
            .map(|&p| (p + if p == 0.0 { 1.0 } else { 0.0 }) * sqrt_epsfcn)
            .collect();

        let mut deriv: Vec<Vec<f64>> = Vec::with_capacity(n_param);
        for i in 0..n_param {
            let mut pwork = fittedpar.clone();
            pwork[i] = fittedpar[i] + delta[i];
            let f1 = model(xdata, &pwork);
            nfev += 1;
            let di = delta[i];
            let row: Vec<f64> = if left_derivative {
                pwork[i] = fittedpar[i] - delta[i];
                let f2 = model(xdata, &pwork);
                nfev += 1;
                f1.iter()
                    .zip(f2.iter())
                    .map(|(&a, &b)| (a - b) / (2.0 * di))
                    .collect()
            } else {
                f1.iter()
                    .zip(yfit0.iter())
                    .map(|(&a, &b)| (a - b) / di)
                    .collect()
            };
            deriv.push(row);
        }

        let deltay: Vec<f64> = ydata
            .iter()
            .zip(yfit0.iter())
            .map(|(&y, &f)| y - f)
            .collect();
        let help0: Vec<f64> = weight0
            .iter()
            .zip(deltay.iter())
            .map(|(&w, &d)| w * d)
            .collect();

        let mut beta = vec![0.0_f64; n_param];
        for i in 0..n_param {
            let mut s = 0.0;
            for j in 0..m {
                s = help0[j].mul_add(deriv[i][j], s);
            }
            beta[i] = s;
        }

        let mut alpha = vec![vec![0.0_f64; n_param]; n_param];
        for i in 0..n_param {
            for k in 0..n_param {
                let mut s = 0.0;
                for j in 0..m {
                    s = (deriv[i][j] * weight0[j]).mul_add(deriv[k][j], s);
                }
                alpha[i][k] = s;
            }
        }

        chisq0 = help0.iter().zip(deltay.iter()).map(|(&h, &d)| h * d).sum();
        alpha0.clone_from(&alpha);

        loop {
            iiter -= 1;
            let mut alpha_lm = alpha0.clone();
            for (d, row) in alpha_lm.iter_mut().enumerate() {
                row[d] *= 1.0 + flambda;
            }
            let Some(inv_alpha) = invert_matrix(&alpha_lm) else {
                flambda *= 10.0;
                if flambda > 1000.0 {
                    iiter = 0;
                    break;
                }
                continue;
            };
            let mut deltapar = vec![0.0_f64; n_param];
            for (k, dp) in deltapar.iter_mut().enumerate() {
                let mut s = 0.0;
                for (i, &b) in beta.iter().enumerate() {
                    s = f64::mul_add(b, inv_alpha[i][k], s);
                }
                *dp = s;
            }
            let newpar: Vec<f64> = fittedpar
                .iter()
                .zip(deltapar.iter())
                .map(|(&p, &d)| p + d)
                .collect();
            let yfit = model(xdata, &newpar);
            nfev += 1;
            let chisq: f64 = weight0
                .iter()
                .zip(ydata.iter().zip(yfit.iter()))
                .map(|(&w, (&y, &f))| {
                    let r = y - f;
                    w * r * r
                })
                .sum();
            let absdeltachi = chisq0 - chisq;
            if absdeltachi < 0.0 {
                flambda *= 10.0;
                if flambda > 1000.0 {
                    iiter = 0;
                    break;
                }
            } else {
                fittedpar = newpar;
                let lastdeltachi =
                    100.0 * (absdeltachi / (chisq + if chisq == 0.0 { 1.0 } else { 0.0 }));
                if iteration_counter >= 2 && (lastdeltachi < deltachi || absdeltachi < sqrt_epsfcn)
                {
                    iiter = 0;
                }
                flambda /= 10.0;
                last_evaluation = Some(yfit);
                break;
            }
        }
    }

    let covariance = invert_matrix(&alpha0).ok_or(LeastSqError::SingularMatrix)?;
    let chisq_final = {
        let yfit = model(xdata, &fittedpar);
        nfev += 1;
        weight0
            .iter()
            .zip(ydata.iter().zip(yfit.iter()))
            .map(|(&w, (&y, &f))| {
                let r = y - f;
                w * r * r
            })
            .sum::<f64>()
    };
    let dof = m as i64 - n_param as i64;
    let reduced_chisq = if dof > 0 {
        Some(chisq_final / dof as f64)
    } else {
        None
    };

    let uncertainties: Vec<f64> = (0..n_param)
        .map(|i| covariance[i][i].abs().sqrt())
        .collect();

    Ok(LeastSqResult {
        parameters: fittedpar,
        covariance,
        uncertainties,
        chisq: chisq_final,
        reduced_chisq,
        niter: iteration_counter,
        nfev,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linear_model(xs: &[f64], p: &[f64]) -> Vec<f64> {
        xs.iter().map(|&x| p[0].mul_add(x, p[1])).collect()
    }

    #[test]
    fn leastsq_linear_fit_recovers_exact_slope_and_intercept() {
        let xs = [0.0, 1.0, 2.0, 3.0, 4.0];
        let ys = [2.5, 5.5, 8.5, 11.5, 14.5]; // y = 3x + 2.5

        let res = leastsq(
            linear_model,
            &xs,
            &ys,
            &[1.0, 0.0],
            None,
            100,
            DEFAULT_DELTACHI,
            false,
        )
        .expect("linear fit should converge");

        assert!((res.parameters[0] - 3.0).abs() < 1e-6);
        assert!((res.parameters[1] - 2.5).abs() < 1e-6);
        assert!(res.chisq < 1e-12);
        assert!(res.reduced_chisq.is_some());
        assert!(res.niter > 0);
        assert!(res.nfev > 0);
    }

    #[test]
    fn leastsq_nonlinear_exponential_converges_with_left_and_central_derivatives() {
        let xs: Vec<f64> = (0..10).map(|i| i as f64 * 0.5).collect();
        let ys: Vec<f64> = xs.iter().map(|&x| 4.0 * (-0.5 * x).exp()).collect();
        let exp_model =
            |x: &[f64], p: &[f64]| x.iter().map(|&v| p[0] * (-p[1] * v).exp()).collect();

        for left_deriv in [false, true] {
            let res = leastsq(
                exp_model,
                &xs,
                &ys,
                &[2.0, 0.2],
                None,
                200,
                DEFAULT_DELTACHI,
                left_deriv,
            )
            .expect("exponential fit should converge");

            assert!((res.parameters[0] - 4.0).abs() < 1e-4);
            assert!((res.parameters[1] - 0.5).abs() < 1e-4);
        }
    }

    #[test]
    fn leastsq_weighted_fit_prioritizes_small_sigma_points_and_handles_zero_sigma() {
        let xs = [0.0, 1.0, 2.0, 3.0];
        // Point at x=3 is an outlier, given large uncertainty
        let ys = [1.0, 3.0, 5.0, 50.0];
        let sigma = [0.0, 0.01, 0.01, 1000.0];

        let res = leastsq(
            linear_model,
            &xs,
            &ys,
            &[1.0, 0.0],
            Some(&sigma),
            100,
            DEFAULT_DELTACHI,
            false,
        )
        .expect("weighted fit should succeed");

        assert!((res.parameters[0] - 2.0).abs() < 1e-2);
        assert!((res.parameters[1] - 1.0).abs() < 1e-2);
        assert_eq!(res.uncertainties.len(), 2);
    }

    #[test]
    fn leastsq_exact_dof_zero_returns_none_reduced_chisq() {
        let xs = [0.0, 2.0];
        let ys = [1.0, 5.0];

        let res = leastsq(
            linear_model,
            &xs,
            &ys,
            &[1.0, 0.0],
            None,
            100,
            DEFAULT_DELTACHI,
            false,
        )
        .expect("exact 2-point linear fit should succeed");

        assert!(res.reduced_chisq.is_none());
        assert!((res.parameters[0] - 2.0).abs() < 1e-6);
        assert!((res.parameters[1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn leastsq_rejects_invalid_inputs_with_specific_errors() {
        let xs = [0.0, 1.0, 2.0];
        let ys = [1.0, 2.0, 3.0];

        assert_eq!(
            leastsq(
                linear_model,
                &[0.0],
                &ys,
                &[1.0],
                None,
                50,
                DEFAULT_DELTACHI,
                false
            )
            .unwrap_err(),
            LeastSqError::LengthMismatch
        );
        assert_eq!(
            leastsq(
                linear_model,
                &xs,
                &ys,
                &[1.0, 0.0],
                Some(&[1.0]),
                50,
                DEFAULT_DELTACHI,
                false
            )
            .unwrap_err(),
            LeastSqError::LengthMismatch
        );
        assert_eq!(
            leastsq(
                linear_model,
                &xs,
                &ys,
                &[],
                None,
                50,
                DEFAULT_DELTACHI,
                false
            )
            .unwrap_err(),
            LeastSqError::NoFreeParameters
        );
        assert_eq!(
            leastsq(
                linear_model,
                &[0.0],
                &[1.0],
                &[1.0, 0.0],
                None,
                50,
                DEFAULT_DELTACHI,
                false
            )
            .unwrap_err(),
            LeastSqError::NotEnoughData
        );
        assert_eq!(
            leastsq(
                linear_model,
                &[0.0, f64::NAN, 2.0],
                &ys,
                &[1.0, 0.0],
                None,
                50,
                DEFAULT_DELTACHI,
                false
            )
            .unwrap_err(),
            LeastSqError::NonFinite
        );
        assert_eq!(
            leastsq(
                linear_model,
                &xs,
                &ys,
                &[1.0, 0.0],
                Some(&[1.0, f64::INFINITY, 1.0]),
                50,
                DEFAULT_DELTACHI,
                false
            )
            .unwrap_err(),
            LeastSqError::NonFinite
        );
        // Constant model ignores p[0] -> singular normal matrix
        let const_model = |x: &[f64], _p: &[f64]| vec![1.0; x.len()];
        assert_eq!(
            leastsq(
                const_model,
                &xs,
                &ys,
                &[1.0],
                None,
                50,
                DEFAULT_DELTACHI,
                false
            )
            .unwrap_err(),
            LeastSqError::SingularMatrix
        );
    }
}
