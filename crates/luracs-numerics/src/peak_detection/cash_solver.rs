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
//! All `D × D` Fisher normal equations and per-channel basis terms are evaluated
//! in registers / fixed stack arrays without intermediate `Vec` scratch buffers.

#![expect(
    clippy::suboptimal_flops,
    reason = "tight inner Jacobian/Fisher accumulation loops avoid scalar libm::fma overhead"
)]

/// Statistical objective used inside a candidate window.
#[derive(Clone, Copy)]
pub(super) enum LossMode<'a> {
    /// Exact Cash / Baker-Cousins Poisson deviance on non-negative counts.
    PoissonCash,
    /// Weighted Gaussian chi-square with per-bin inverse variances `1 / Var(y_i)`.
    GaussianWls(&'a [f64]),
}

impl LossMode<'_> {
    #[inline]
    pub const fn is_poisson(self) -> bool {
        matches!(self, Self::PoissonCash)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SingleFit {
    pub b0: f64,
    pub b1: f64,
    pub amp: f64,
    pub mu_u: f64,
    pub sigma_u: f64,
    pub loss: f64,
    pub se_sigma_rel: f64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DoubleFit {
    pub b0: f64,
    pub b1: f64,
    pub amp1: f64,
    pub mu1_u: f64,
    pub amp2: f64,
    pub mu2_u: f64,
    pub sigma_u: f64,
    pub loss: f64,
}

#[derive(Debug, Clone)]
pub(super) struct MultiFit {
    pub b0: f64,
    pub b1: f64,
    pub sigma_u: f64,
    /// `(mu_u, amp)` pairs sorted in ascending `mu_u` order.
    pub peaks: Vec<(f64, f64)>,
    pub loss: f64,
}

/// Solve `A x = b` via Gaussian elimination with partial pivoting on the stack.
pub(super) fn solve_linear<const D: usize>(
    mut a: [[f64; D]; D],
    mut b: [f64; D],
) -> Option<[f64; D]> {
    for col in 0..D {
        let mut pivot = col;
        let mut best = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            let v = row[col].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if !best.is_finite() || best < 1e-15 {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let inv_piv = 1.0 / a[col][col];
        let piv_row = a[col];
        let piv_b = b[col];
        for r in (col + 1)..D {
            let factor = a[r][col] * inv_piv;
            if factor != 0.0 {
                for c in col..D {
                    a[r][c] -= factor * piv_row[c];
                }
                b[r] -= factor * piv_b;
            }
        }
    }

    let mut x = [0.0_f64; D];
    for r in (0..D).rev() {
        let mut s = b[r];
        for c in (r + 1)..D {
            s -= a[r][c] * x[c];
        }
        let xv = s / a[r][r];
        if !xv.is_finite() {
            return None;
        }
        x[r] = xv;
    }
    Some(x)
}

#[inline]
fn eval_loss_with(y: &[f64], mode: LossMode<'_>, mut model_at: impl FnMut(usize) -> f64) -> f64 {
    match mode {
        LossMode::PoissonCash => {
            // NOTE: Cash / Baker-Cousins deviance C = 2 * sum(m_i - y_i - y_i * ln(m_i / y_i));
            // y_i == 0 contributes 2 * m_i by continuity.
            let mut sum = 0.0_f64;
            for (idx, &yi) in y.iter().enumerate() {
                let ms = model_at(idx).max(1e-12);
                let mut term = ms - yi;
                if yi > 0.0 {
                    term -= yi * (ms / yi).ln();
                }
                sum += term;
            }
            2.0 * sum
        }
        LossMode::GaussianWls(inv_var) => {
            let mut sum = 0.0_f64;
            for (idx, (&yi, &iv)) in y.iter().zip(inv_var.iter()).enumerate() {
                let r = yi - model_at(idx);
                sum += iv * r * r;
            }
            sum
        }
    }
}

#[inline]
fn try_eval_poisson_loss_with(
    y: &[f64],
    mut model_at: impl FnMut(usize) -> Option<f64>,
) -> Option<f64> {
    let mut sum = 0.0_f64;
    for (idx, &yi) in y.iter().enumerate() {
        let ms = model_at(idx)?.max(1e-12);
        let mut term = ms - yi;
        if yi > 0.0 {
            term -= yi * (ms / yi).ln();
        }
        sum += term;
    }
    Some(2.0 * sum)
}

fn project_positive_endpoints(b0: &mut f64, b1: &mut f64, u_first: f64, u_last: f64) -> bool {
    const EPS_M: f64 = 1e-5;
    // INVARIANT: u is sorted with u_first <= 0 <= u_last, so positivity at both
    // endpoints guarantees b0 + b1 * u >= EPS_M across the entire window.
    if *b0 + *b1 * u_first >= EPS_M && *b0 + *b1 * u_last >= EPS_M {
        return true;
    }
    if *b0 < EPS_M {
        *b0 = EPS_M;
    }
    let b1_min = if u_last > 1e-9 {
        (EPS_M - *b0) / u_last
    } else {
        f64::NEG_INFINITY
    };
    let b1_max = if u_first < -1e-9 {
        (*b0 - EPS_M) / (-u_first)
    } else {
        f64::INFINITY
    };
    if b1_min <= b1_max {
        *b1 = b1.clamp(b1_min, b1_max);
        true
    } else {
        false
    }
}

/// Fit the 2-parameter linear null continuum `m_i = b0 + b1 * u_i` (`H0`).
pub(super) fn fit_null_continuum(u: &[f64], y: &[f64], mode: LossMode<'_>) -> (f64, f64, f64) {
    let n = y.len();
    if n < 2 {
        return (0.0, 0.0, 0.0);
    }

    match mode {
        LossMode::GaussianWls(inv_var) => {
            let mut s0 = 0.0_f64;
            let mut su = 0.0_f64;
            let mut suu = 0.0_f64;
            let mut sy = 0.0_f64;
            let mut suy = 0.0_f64;
            for ((&ui, &yi), &iv) in u.iter().zip(y.iter()).zip(inv_var.iter()) {
                s0 += iv;
                su += iv * ui;
                suu += iv * ui * ui;
                sy += iv * yi;
                suy += iv * ui * yi;
            }
            let [b0, b1] = solve_linear([[s0, su], [su, suu + 1e-12]], [sy, suy])
                .unwrap_or_else(|| [sy / s0.max(1e-12), 0.0]);
            let loss = eval_loss_with(y, mode, |idx| b0 + b1 * u[idx]);
            (b0, b1, loss)
        }
        LossMode::PoissonCash => {
            let mean_y = (y.iter().sum::<f64>() / n as f64).max(1e-4);
            let mut b0 = mean_y;
            let mut b1 = 0.0_f64;
            let mut c_cur = eval_loss_with(y, mode, |_| mean_y);
            let mut lam = 1e-3_f64;

            for _ in 0..12 {
                let mut i00 = 0.0_f64;
                let mut i01 = 0.0_f64;
                let mut i11 = 0.0_f64;
                let mut g0 = 0.0_f64;
                let mut g1 = 0.0_f64;
                for (&ui, &yi) in u.iter().zip(y.iter()) {
                    let mi = (b0 + b1 * ui).max(1e-5);
                    let wi = 1.0 / mi;
                    let ri = yi - mi;
                    i00 += wi;
                    i01 += wi * ui;
                    i11 += wi * ui * ui;
                    g0 += wi * ri;
                    g1 += wi * ui * ri;
                }
                let Some([db0, db1]) = solve_linear(
                    [
                        [i00 * (1.0 + lam) + 1e-12, i01],
                        [i01, i11 * (1.0 + lam) + 1e-12],
                    ],
                    [g0, g1],
                ) else {
                    break;
                };

                let mut alpha = 1.0_f64;
                let mut accepted = false;
                let mut diff = 0.0_f64;
                for _ in 0..6 {
                    let mut nb0 = b0 + alpha * db0;
                    let mut nb1 = b1 + alpha * db1;
                    if project_positive_endpoints(&mut nb0, &mut nb1, u[0], u[n - 1]) {
                        let nc = eval_loss_with(y, mode, |idx| (nb0 + nb1 * u[idx]).max(1e-5));
                        if nc <= c_cur + 1e-9 {
                            diff = c_cur - nc;
                            b0 = nb0;
                            b1 = nb1;
                            c_cur = nc;
                            accepted = true;
                            lam = (lam * 0.3).max(1e-6);
                            break;
                        }
                    }
                    alpha *= 0.5;
                }
                if !accepted {
                    lam *= 10.0;
                    if lam > 1e5 {
                        break;
                    }
                } else if diff < 1e-5 {
                    break;
                }
            }
            (b0, b1, c_cur)
        }
    }
}

fn initial_baseline_and_peak(
    u: &[f64],
    y: &[f64],
    s_seed: f64,
    is_poisson: bool,
) -> (f64, f64, f64, f64) {
    let n = y.len();
    let edge = 3.min((n / 4).max(1));
    let y_lo = y[..edge].iter().sum::<f64>() / edge as f64;
    let y_hi = y[n - edge..].iter().sum::<f64>() / edge as f64;
    let u_lo = u[..edge].iter().sum::<f64>() / edge as f64;
    let u_hi = u[n - edge..].iter().sum::<f64>() / edge as f64;

    let mut b1 = (y_hi - y_lo) / (u_hi - u_lo).max(1e-6);
    let mut b0 = y_lo - b1 * u_lo;
    if is_poisson {
        b0 = b0.max(1e-4);
        if b0 + b1 * u[0] < 1e-5 || b0 + b1 * u[n - 1] < 1e-5 {
            b0 = y_lo.min(y_hi).max(1e-4);
            b1 = 0.0;
        }
    }

    let near_lim = 2.0 * s_seed + 2.5;
    let mut best_idx = n / 2;
    let mut best_net = f64::NEG_INFINITY;
    for (idx, (&ui, &yi)) in u.iter().zip(y.iter()).enumerate() {
        if ui.abs() <= near_lim {
            let yn = yi - (b0 + b1 * ui);
            if yn > best_net {
                best_net = yn;
                best_idx = idx;
            }
        }
    }
    if !best_net.is_finite() || best_net <= 0.0 {
        // Fallback when steep concave continuum makes wide edge chord sit above apex:
        // anchor baseline to window minimum and take net height near u=0.
        let min_y = y.iter().copied().fold(f64::INFINITY, f64::min);
        b0 = if is_poisson { min_y.max(1e-4) } else { min_y };
        b1 = 0.0;
        best_net = 0.5;
        for (idx, (&ui, &yi)) in u.iter().zip(y.iter()).enumerate() {
            if ui.abs() <= 1.5 * s_seed + 1.5 && yi - b0 > best_net {
                best_net = yi - b0;
                best_idx = idx;
            }
        }
    }

    let amp0 = best_net.max(0.5);
    let mu0 = u[best_idx].clamp(-2.0 * s_seed, 2.0 * s_seed);
    (b0, b1, amp0, mu0)
}

/// Fit the joint 5-parameter single-Gaussian model `[b0, b1, A, mu_u, ln(sigma_u)]`.
pub(super) fn fit_single_gaussian(
    u: &[f64],
    y: &[f64],
    s_seed: f64,
    sigma_bounds: (f64, f64),
    mode: LossMode<'_>,
) -> SingleFit {
    let n = y.len();
    let du = (u[n - 1] - u[0]).max(4.0);
    let (b0_init, b1_init, amp_init, mu_init) =
        initial_baseline_and_peak(u, y, s_seed, mode.is_poisson());

    let sig_lo = sigma_bounds.0.max(0.50);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02);
    let lsig_min = sig_lo.ln();
    let lsig_max = sig_hi.ln();
    let sig0 = s_seed.clamp(sig_lo, sig_hi);
    let mu_lim = (2.8 * s_seed + 2.5).min(0.42 * du);

    // NOTE: Parameterizing width as p[4] = ln(sigma) enforces sigma > 0 and makes
    // (I^-1)_{4,4} equal to (SE(sigma) / sigma)^2 directly.
    let mut p = [
        b0_init,
        b1_init,
        amp_init,
        mu_init.clamp(-mu_lim, mu_lim),
        sig0.ln(),
    ];

    let h1_point = |par: &[f64; 5], inv_s: f64, ui: f64| -> (f64, f64, f64) {
        let z = (ui - par[3]) * inv_s;
        let g = (-0.5 * z * z).exp();
        let raw_m = par[0] + par[1] * ui + par[2] * g;
        let mi = if mode.is_poisson() {
            raw_m.max(1e-5)
        } else {
            raw_m
        };
        (mi, z, g)
    };

    let inv_s0 = 1.0 / p[4].exp();
    let mut c_cur = eval_loss_with(y, mode, |idx| h1_point(&p, inv_s0, u[idx]).0);
    let mut lam = 1e-2_f64;

    for _ in 0..30 {
        let psig = p[4].exp();
        let inv_s = 1.0 / psig;
        let mut i_mat = [[0.0_f64; 5]; 5];
        let mut beta = [0.0_f64; 5];

        for idx in 0..n {
            let ui = u[idx];
            let (mi, zi, gi) = h1_point(&p, inv_s, ui);
            let wi = match mode {
                LossMode::PoissonCash => 1.0 / mi.max(1e-5),
                LossMode::GaussianWls(iv) => iv[idx],
            };
            let ri = y[idx] - mi;
            let j_row = [1.0, ui, gi, p[2] * gi * zi * inv_s, p[2] * gi * zi * zi];
            let w_ri = wi * ri;
            for r in 0..5 {
                beta[r] += w_ri * j_row[r];
                let w_jr = wi * j_row[r];
                for c in r..5 {
                    i_mat[r][c] += w_jr * j_row[c];
                }
            }
        }
        for r in 0..5 {
            for c in 0..r {
                i_mat[r][c] = i_mat[c][r];
            }
        }

        let mut i_lm = i_mat;
        for (d, row) in i_lm.iter_mut().enumerate() {
            row[d] = row[d] * (1.0 + lam) + 1e-9;
        }
        let Some(dp) = solve_linear(i_lm, beta) else {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
            continue;
        };

        let mut alpha = 1.0_f64;
        let mut accepted = false;
        let mut diff = 0.0_f64;
        for _ in 0..6 {
            let mut np_ = [
                p[0] + alpha * dp[0],
                p[1] + alpha * dp[1],
                (p[2] + alpha * dp[2]).max(0.0),
                (p[3] + alpha * dp[3]).clamp(-mu_lim, mu_lim),
                (p[4] + alpha * dp[4]).clamp(lsig_min, lsig_max),
            ];
            if mode.is_poisson() {
                let mut nb0 = np_[0];
                let mut nb1 = np_[1];
                if !project_positive_endpoints(&mut nb0, &mut nb1, u[0], u[n - 1]) {
                    alpha *= 0.5;
                    continue;
                }
                np_[0] = nb0;
                np_[1] = nb1;
            }
            let inv_s_n = 1.0 / np_[4].exp();
            let nc = eval_loss_with(y, mode, |idx| h1_point(&np_, inv_s_n, u[idx]).0);
            if nc.is_finite() && nc <= c_cur + 1e-9 {
                diff = c_cur - nc;
                p = np_;
                c_cur = nc;
                accepted = true;
                lam = (lam * 0.3).max(1e-6);
                break;
            }
            alpha *= 0.5;
        }

        if !accepted {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
        } else if diff < 1e-4 {
            break;
        }
    }

    // Evaluate final Fisher information for relative width uncertainty SE(σ)/σ = sqrt((I^-1)_{4,4}).
    let psig = p[4].exp();
    let inv_s = 1.0 / psig;
    let mut i_mat = [[0.0_f64; 5]; 5];
    for idx in 0..n {
        let ui = u[idx];
        let (mi, zi, gi) = h1_point(&p, inv_s, ui);
        let wi = match mode {
            LossMode::PoissonCash => 1.0 / mi.max(1e-5),
            LossMode::GaussianWls(iv) => iv[idx],
        };
        let j_row = [1.0, ui, gi, p[2] * gi * zi * inv_s, p[2] * gi * zi * zi];
        for r in 0..5 {
            let w_jr = wi * j_row[r];
            for c in r..5 {
                i_mat[r][c] += w_jr * j_row[c];
            }
        }
    }
    for r in 0..5 {
        for c in 0..r {
            i_mat[r][c] = i_mat[c][r];
        }
        i_mat[r][r] += 1e-9;
    }

    let se_sigma_rel =
        solve_linear(i_mat, [0.0, 0.0, 0.0, 0.0, 1.0]).map_or(999.0, |col| col[4].max(0.0).sqrt());

    SingleFit {
        b0: p[0],
        b1: p[1],
        amp: p[2],
        mu_u: p[3],
        sigma_u: psig,
        loss: c_cur,
        se_sigma_rel,
    }
}

/// Nested LRT rescue `(C0_quad, SingleFit)` on steep concave-up (`b2 >= 0`)
/// exponential Compton continua: compares `H0: b0 + b1*u + b2*u^2 (b2 >= 0)`
/// against `H1: b0 + b1*u + b2*u^2 + A * exp(-0.5 * ((u - mu)/sigma)^2) (b2 >= 0)`.
pub(super) fn fit_concave_continuum_rescue(
    u: &[f64],
    y: &[f64],
    s_seed: f64,
    sigma_bounds: (f64, f64),
) -> Option<(f64, SingleFit, f64)> {
    let n = y.len();
    if n < 12 {
        return None;
    }
    let mode = LossMode::PoissonCash;

    // 1. Fit H0_quad: m_i = b0 + b1*u_i + b2*u_i^2 with b2 >= 0 and m_i >= 1e-5.
    let edge = 3.min((n / 4).max(1));
    let y_lo = y[..edge].iter().sum::<f64>() / edge as f64;
    let y_hi = y[n - edge..].iter().sum::<f64>() / edge as f64;
    let u_lo = u[..edge].iter().sum::<f64>() / edge as f64;
    let u_hi = u[n - edge..].iter().sum::<f64>() / edge as f64;
    let b1_0 = (y_hi - y_lo) / (u_hi - u_lo).max(1e-6);
    let b0_0 = y_lo.min(y_hi).max(1.0);
    let mut p0 = [b0_0, b1_0 * 0.5, 0.0_f64];
    let mut c0_cur = eval_loss_with(y, mode, |idx| {
        let ui = u[idx];
        (p0[0] + p0[1] * ui + p0[2] * ui * ui).max(1e-5)
    });
    let mut lam0 = 1e-3_f64;

    for _ in 0..18 {
        let mut i_m = [[0.0_f64; 3]; 3];
        let mut g_v = [0.0_f64; 3];
        for (&ui, &yi) in u.iter().zip(y.iter()) {
            let u2 = ui * ui;
            let mi = (p0[0] + p0[1] * ui + p0[2] * u2).max(1e-5);
            let wi = 1.0 / mi;
            let ri = yi - mi;
            let jr = [1.0, ui, u2];
            for r in 0..3 {
                g_v[r] += wi * ri * jr[r];
                for c in r..3 {
                    i_m[r][c] += wi * jr[r] * jr[c];
                }
            }
        }
        for r in 0..3 {
            for c in 0..r {
                i_m[r][c] = i_m[c][r];
            }
            i_m[r][r] = i_m[r][r] * (1.0 + lam0) + 1e-9;
        }
        let Some(dp) = solve_linear(i_m, g_v) else {
            break;
        };
        let mut alpha = 1.0_f64;
        let mut acc = false;
        let mut diff = 0.0_f64;
        for _ in 0..6 {
            let np = [
                p0[0] + alpha * dp[0],
                p0[1] + alpha * dp[1],
                (p0[2] + alpha * dp[2]).max(0.0),
            ];
            if let Some(nc) = try_eval_poisson_loss_with(y, |idx| {
                let ui = u[idx];
                let v = np[0] + np[1] * ui + np[2] * ui * ui;
                (v >= 1e-5).then_some(v)
            }) && nc <= c0_cur + 1e-9
            {
                diff = c0_cur - nc;
                p0 = np;
                c0_cur = nc;
                acc = true;
                lam0 = (lam0 * 0.3).max(1e-6);
                break;
            }
            alpha *= 0.5;
        }
        if !acc {
            lam0 *= 10.0;
        } else if diff < 1e-5 {
            break;
        }
    }

    // 2. Initialize H1_quad from outer-wing quadratic continuum + central excess.
    let wing_cut = (1.6 * s_seed).max(3.0);
    let mut i_w = [[0.0_f64; 3]; 3];
    let mut g_w = [0.0_f64; 3];
    let mut n_wing = 0usize;
    for (&ui, &yi) in u.iter().zip(y.iter()) {
        if ui.abs() >= wing_cut {
            let wi = 1.0 / yi.max(1.0);
            let jr = [1.0, ui, ui * ui];
            for r in 0..3 {
                g_w[r] += wi * yi * jr[r];
                for c in r..3 {
                    i_w[r][c] += wi * jr[r] * jr[c];
                }
            }
            n_wing += 1;
        }
    }
    let mut b_init = p0;
    if n_wing >= 6 {
        for r in 0..3 {
            for c in 0..r {
                i_w[r][c] = i_w[c][r];
            }
            i_w[r][r] += 1e-9;
        }
        if let Some(bw) = solve_linear(i_w, g_w)
            && bw[2] >= 0.0
            && u.iter()
                .all(|&ui| bw[0] + bw[1] * ui + bw[2] * ui * ui >= 1e-4)
        {
            b_init = bw;
        }
    }

    let du = (u[n - 1] - u[0]).max(4.0);
    let sig_lo = sigma_bounds.0.max(0.50);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02);
    let lsig_min = sig_lo.ln();
    let lsig_max = sig_hi.ln();
    let mu_lim = (2.0 * s_seed + 2.0).min(0.35 * du);

    let mut amp0 = 1.0_f64;
    let mut mu0 = 0.0_f64;
    for (&ui, &yi) in u.iter().zip(y.iter()) {
        if ui.abs() <= mu_lim {
            let net = yi - (b_init[0] + b_init[1] * ui + b_init[2] * ui * ui);
            if net > amp0 {
                amp0 = net;
                mu0 = ui;
            }
        }
    }

    let mut p = [
        b_init[0],
        b_init[1],
        b_init[2].max(0.0),
        amp0,
        mu0,
        s_seed.clamp(sig_lo, sig_hi).ln(),
    ];

    let h1q_point = |par: &[f64; 6], inv_s: f64, ui: f64| -> Option<(f64, f64, f64)> {
        let base = par[0] + par[1] * ui + par[2] * ui * ui;
        if base < 1e-5 {
            return None;
        }
        let z = (ui - par[4]) * inv_s;
        let g = (-0.5 * z * z).exp();
        Some((base + par[3] * g, z, g))
    };

    let inv_s_init = 1.0 / p[5].exp();
    let mut c1_cur =
        try_eval_poisson_loss_with(y, |idx| h1q_point(&p, inv_s_init, u[idx]).map(|t| t.0))?;
    let mut lam = 1e-2_f64;

    for _ in 0..30 {
        let psig = p[5].exp();
        let inv_s = 1.0 / psig;
        let mut i_mat = [[0.0_f64; 6]; 6];
        let mut beta = [0.0_f64; 6];
        for idx in 0..n {
            let ui = u[idx];
            let (raw_m, zi, gi) = h1q_point(&p, inv_s, ui).unwrap_or_else(|| {
                let z = (ui - p[4]) * inv_s;
                let g = (-0.5 * z * z).exp();
                (1e-5 + p[3] * g, z, g)
            });
            let mi = raw_m.max(1e-5);
            let wi = 1.0 / mi;
            let ri = y[idx] - mi;
            let jr = [
                1.0,
                ui,
                ui * ui,
                gi,
                p[3] * gi * zi * inv_s,
                p[3] * gi * zi * zi,
            ];
            for r in 0..6 {
                beta[r] += wi * ri * jr[r];
                let w_jr = wi * jr[r];
                for c in r..6 {
                    i_mat[r][c] += w_jr * jr[c];
                }
            }
        }
        for r in 0..6 {
            for c in 0..r {
                i_mat[r][c] = i_mat[c][r];
            }
            i_mat[r][r] = i_mat[r][r] * (1.0 + lam) + 1e-9;
        }
        let Some(dp) = solve_linear(i_mat, beta) else {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
            continue;
        };
        let mut alpha = 1.0_f64;
        let mut acc = false;
        let mut diff = 0.0_f64;
        for _ in 0..6 {
            let np = [
                p[0] + alpha * dp[0],
                p[1] + alpha * dp[1],
                (p[2] + alpha * dp[2]).max(0.0),
                (p[3] + alpha * dp[3]).max(0.0),
                (p[4] + alpha * dp[4]).clamp(-mu_lim, mu_lim),
                (p[5] + alpha * dp[5]).clamp(lsig_min, lsig_max),
            ];
            let inv_s_n = 1.0 / np[5].exp();
            if let Some(nc) =
                try_eval_poisson_loss_with(y, |idx| h1q_point(&np, inv_s_n, u[idx]).map(|t| t.0))
                && nc.is_finite()
                && nc <= c1_cur + 1e-9
            {
                diff = c1_cur - nc;
                p = np;
                c1_cur = nc;
                acc = true;
                lam = (lam * 0.3).max(1e-6);
                break;
            }
            alpha *= 0.5;
        }
        if !acc {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
        } else if diff < 1e-4 {
            break;
        }
    }

    let psig = p[5].exp();
    let inv_s = 1.0 / psig;
    let mut i_mat = [[0.0_f64; 6]; 6];
    for &ui in u {
        let (raw_m, zi, gi) = h1q_point(&p, inv_s, ui).unwrap_or_else(|| {
            let z = (ui - p[4]) * inv_s;
            let g = (-0.5 * z * z).exp();
            (1e-5 + p[3] * g, z, g)
        });
        let wi = 1.0 / raw_m.max(1e-5);
        let jr = [
            1.0,
            ui,
            ui * ui,
            gi,
            p[3] * gi * zi * inv_s,
            p[3] * gi * zi * zi,
        ];
        for r in 0..6 {
            let w_jr = wi * jr[r];
            for c in r..6 {
                i_mat[r][c] += w_jr * jr[c];
            }
        }
    }
    for r in 0..6 {
        for c in 0..r {
            i_mat[r][c] = i_mat[c][r];
        }
        i_mat[r][r] += 1e-9;
    }
    let se_sigma_rel = solve_linear(i_mat, [0.0, 0.0, 0.0, 0.0, 0.0, 1.0])
        .map_or(999.0, |col| col[5].max(0.0).sqrt());

    let fit = SingleFit {
        b0: p[0],
        b1: p[1],
        amp: p[3],
        mu_u: p[4],
        sigma_u: psig,
        loss: c1_cur,
        se_sigma_rel,
    };
    Some((c0_cur, fit, p[2]))
}

/// Initial continuum and shared-width parameters for [`fit_double_gaussian`].
#[derive(Debug, Clone, Copy)]
pub(super) struct DoubleFitInit {
    pub b0: f64,
    pub b1: f64,
    pub sigma: f64,
}

/// Width and centroid-separation bounds for [`fit_double_gaussian`].
#[derive(Debug, Clone, Copy)]
pub(super) struct DoubleFitBounds {
    pub sigma: (f64, f64),
    pub sep_sigma: (f64, f64),
    pub min_abs_sep: f64,
}

/// Fit a 7-parameter shared-width 2-Gaussian model `[b0, b1, A1, mu1, A2, mu2, ln(sigma)]`
/// across one or more seed initializations `(mu1_0, amp1_0, mu2_0, amp2_0)`.
pub(super) fn fit_double_gaussian(
    u: &[f64],
    y: &[f64],
    init: DoubleFitInit,
    seeds: &[(f64, f64, f64, f64)], // (mu1, A1, mu2, A2) with mu1 < mu2
    bounds: DoubleFitBounds,
    mode: LossMode<'_>,
) -> Option<DoubleFit> {
    let n = y.len();
    if n < 8 || seeds.is_empty() {
        return None;
    }
    let du = (u[n - 1] - u[0]).max(4.0);
    let sig_lo = bounds.sigma.0.max(0.50);
    let sig_hi = bounds.sigma.1.max(sig_lo + 0.02);
    let lsig_min = sig_lo.ln();
    let lsig_max = sig_hi.ln();
    let mu_lim = 0.44 * du;

    let h2_point = |par: &[f64; 7], inv_s: f64, ui: f64| -> (f64, f64, f64, f64, f64) {
        let z1 = (ui - par[3]) * inv_s;
        let z2 = (ui - par[5]) * inv_s;
        let g1 = (-0.5 * z1 * z1).exp();
        let g2 = (-0.5 * z2 * z2).exp();
        let raw_m = par[0] + par[1] * ui + par[2] * g1 + par[4] * g2;
        let mi = if mode.is_poisson() {
            raw_m.max(1e-5)
        } else {
            raw_m
        };
        (mi, z1, g1, z2, g2)
    };

    let mut best_fit: Option<DoubleFit> = None;

    for &(mu1_0, a1_0, mu2_0, a2_0) in seeds {
        let sig0 = init.sigma.clamp(sig_lo, sig_hi);
        let mut p = [
            init.b0,
            init.b1,
            a1_0.max(0.5),
            mu1_0,
            a2_0.max(0.5),
            mu2_0,
            sig0.ln(),
        ];
        if p[3] > p[5] {
            p.swap(3, 5);
            p.swap(2, 4);
        }

        let inv_s0 = 1.0 / p[6].exp();
        let mut c_cur = eval_loss_with(y, mode, |idx| h2_point(&p, inv_s0, u[idx]).0);
        let mut lam = 1e-2_f64;

        for _ in 0..35 {
            let psig = p[6].exp();
            let inv_s = 1.0 / psig;
            let mut i_mat = [[0.0_f64; 7]; 7];
            let mut beta = [0.0_f64; 7];

            for idx in 0..n {
                let ui = u[idx];
                let (mi, z1, g1, z2, g2) = h2_point(&p, inv_s, ui);
                let wi = match mode {
                    LossMode::PoissonCash => 1.0 / mi.max(1e-5),
                    LossMode::GaussianWls(iv) => iv[idx],
                };
                let ri = y[idx] - mi;
                let j_row = [
                    1.0,
                    ui,
                    g1,
                    p[2] * g1 * z1 * inv_s,
                    g2,
                    p[4] * g2 * z2 * inv_s,
                    p[2] * g1 * z1 * z1 + p[4] * g2 * z2 * z2,
                ];
                let w_ri = wi * ri;
                for r in 0..7 {
                    beta[r] += w_ri * j_row[r];
                    let w_jr = wi * j_row[r];
                    for c in r..7 {
                        i_mat[r][c] += w_jr * j_row[c];
                    }
                }
            }
            for r in 0..7 {
                for c in 0..r {
                    i_mat[r][c] = i_mat[c][r];
                }
                i_mat[r][r] = i_mat[r][r] * (1.0 + lam) + 1e-9;
            }

            let Some(dp) = solve_linear(i_mat, beta) else {
                lam *= 10.0;
                if lam > 1e5 {
                    break;
                }
                continue;
            };

            let mut alpha = 1.0_f64;
            let mut accepted = false;
            let mut diff = 0.0_f64;
            for _ in 0..6 {
                let mut np_ = [
                    p[0] + alpha * dp[0],
                    p[1] + alpha * dp[1],
                    (p[2] + alpha * dp[2]).max(0.0),
                    p[3] + alpha * dp[3],
                    (p[4] + alpha * dp[4]).max(0.0),
                    p[5] + alpha * dp[5],
                    (p[6] + alpha * dp[6]).clamp(lsig_min, lsig_max),
                ];
                if np_[3] > np_[5] {
                    np_.swap(3, 5);
                    np_.swap(2, 4);
                }
                let psig_n = np_[6].exp();
                let min_sep = (bounds.sep_sigma.0 * psig_n).max(bounds.min_abs_sep);
                let max_sep = (bounds.sep_sigma.1 * psig_n).max(min_sep + 0.25);
                let sep = np_[5] - np_[3];
                let mid = 0.5 * (np_[3] + np_[5]);
                if sep < min_sep {
                    np_[3] = mid - 0.5 * min_sep;
                    np_[5] = mid + 0.5 * min_sep;
                } else if sep > max_sep {
                    np_[3] = mid - 0.5 * max_sep;
                    np_[5] = mid + 0.5 * max_sep;
                }
                if -mu_lim > mu_lim - min_sep {
                    alpha *= 0.5;
                    continue;
                }
                np_[3] = np_[3].clamp(-mu_lim, mu_lim - min_sep);
                let lo5 = (np_[3] + min_sep).min(mu_lim);
                np_[5] = np_[5].clamp(lo5, mu_lim);

                if mode.is_poisson() {
                    let mut nb0 = np_[0];
                    let mut nb1 = np_[1];
                    if !project_positive_endpoints(&mut nb0, &mut nb1, u[0], u[n - 1]) {
                        alpha *= 0.5;
                        continue;
                    }
                    np_[0] = nb0;
                    np_[1] = nb1;
                }

                let inv_s_n = 1.0 / psig_n;
                let nc = eval_loss_with(y, mode, |idx| h2_point(&np_, inv_s_n, u[idx]).0);
                if nc.is_finite() && nc <= c_cur + 1e-9 {
                    diff = c_cur - nc;
                    p = np_;
                    c_cur = nc;
                    accepted = true;
                    lam = (lam * 0.3).max(1e-6);
                    break;
                }
                alpha *= 0.5;
            }

            if !accepted {
                lam *= 10.0;
                if lam > 1e5 {
                    break;
                }
            } else if diff < 1e-4 {
                break;
            }
        }

        let cand = DoubleFit {
            b0: p[0],
            b1: p[1],
            amp1: p[2],
            mu1_u: p[3],
            amp2: p[4],
            mu2_u: p[5],
            sigma_u: p[6].exp(),
            loss: c_cur,
        };
        if best_fit.is_none_or(|bf| cand.loss < bf.loss) {
            best_fit = Some(cand);
        }
    }

    best_fit
}

/// Scaled complementary error function `erfcx(x) = exp(x²) * erfc(x)` for `x >= 0`
/// via Abramowitz & Stegun 7.1.26 (max error `< 1.5e-7`, overflow-free for all `x >= 0`).
#[inline]
fn erfcx_nonneg(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    t * (0.254_829_592
        + t * (-0.284_496_736 + t * (1.421_413_741 + t * (-1.453_152_027 + t * 1.061_405_429))))
}

/// Complementary error function `erfc(x)` via Abramowitz & Stegun 7.1.26
/// (max absolute error `< 1.5e-7`, zero external dependencies).
#[inline]
pub(super) fn erfc_approx(x: f64) -> f64 {
    let ax = x.abs();
    let r = erfcx_nonneg(ax) * (-ax * ax).exp();
    if x >= 0.0 { r } else { 2.0 - r }
}

/// Overflow-free left-side Exponentially Modified Gaussian (EMG / Hypermet) tail basis:
/// `T(z, r) = 0.5 * exp(r*z + 0.5*r²) * erfc((z + r) / sqrt(2))`, where `z = (u - mu) / sigma`
/// and `r = sigma / beta > 0`.
#[inline]
pub(super) fn left_emg_tail(z: f64, r: f64) -> f64 {
    let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
    let zr = z + r;
    // NOTE: Branch on z + r >= 0 so erfcx_nonneg's argument stays non-negative and
    // exp(r*z + 0.5*r^2) never overflows in the right tail.
    if zr >= 0.0 {
        0.5 * (-0.5 * z * z).exp() * erfcx_nonneg(zr * inv_sqrt2)
    } else {
        let arg = r * (z + 0.5 * r);
        (arg.exp() - 0.5 * (-0.5 * z * z).exp() * erfcx_nonneg(-zr * inv_sqrt2)).max(0.0)
    }
}

/// Fit a 6-parameter left-tailed singlet model (`H1_tail`) for blind CZT/CdTe and
/// high-count `HPGe` incomplete-charge-collection tailing:
/// `m_i = b0 + b1*u_i + A_g * exp(-z_i²/2) + A_t * T(z_i, r)` (`A_g >= 0, A_t >= 0`),
/// evaluated across two physical tail ratios `r = sigma / beta in {0.65, 1.25}`.
///
/// Returns the minimum loss (`C_tail`) if the fit converges to a finite value.
pub(super) fn fit_tailed_single_gaussian(
    u: &[f64],
    y: &[f64],
    init: DoubleFitInit,
    mu_init: f64,
    amp_init: f64,
    sigma_bounds: (f64, f64),
    mode: LossMode<'_>,
) -> Option<f64> {
    let n = y.len();
    if n < 8 {
        return None;
    }
    let du = (u[n - 1] - u[0]).max(4.0);
    let sig_lo = sigma_bounds.0.max(0.50);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02);
    let lsig_min = sig_lo.ln();
    let lsig_max = sig_hi.ln();
    let mu_lim = 0.44 * du;
    let inv_sqrt_2pi = 1.0 / (2.0 * std::f64::consts::PI).sqrt();

    let tail_point = |par: &[f64; 6], inv_s: f64, r_tail: f64, ui: f64| -> (f64, f64, f64, f64) {
        let z = (ui - par[4]) * inv_s;
        let g = (-0.5 * z * z).exp();
        let tv = left_emg_tail(z, r_tail);
        let raw = par[0] + par[1] * ui + par[2] * g + par[3] * tv;
        let mi = if mode.is_poisson() {
            raw.max(1e-5)
        } else {
            raw
        };
        (mi, z, g, tv)
    };

    let mut best_loss = f64::INFINITY;

    for r_tail in [0.65_f64, 1.25_f64] {
        let mut p = [
            init.b0,
            init.b1,
            (0.80 * amp_init).max(0.5),
            (0.25 * amp_init).max(0.1),
            mu_init.clamp(-mu_lim, mu_lim),
            init.sigma.clamp(sig_lo, sig_hi).ln(),
        ];

        let inv_s0 = 1.0 / p[5].exp();
        let mut c_cur = eval_loss_with(y, mode, |idx| tail_point(&p, inv_s0, r_tail, u[idx]).0);
        if !c_cur.is_finite() {
            continue;
        }
        let mut lam = 1e-2_f64;

        for _ in 0..24 {
            let inv_s = 1.0 / p[5].exp();
            let mut i_mat = [[0.0_f64; 6]; 6];
            let mut beta = [0.0_f64; 6];

            for idx in 0..n {
                let ui = u[idx];
                let (mi, zi, gi, ti) = tail_point(&p, inv_s, r_tail, ui);
                let wi = match mode {
                    LossMode::PoissonCash => 1.0 / mi.max(1e-5),
                    LossMode::GaussianWls(iv) => iv[idx],
                };
                let ri = y[idx] - mi;
                let dt_dz = r_tail * ti - inv_sqrt_2pi * gi;
                let dm_dz = -p[2] * gi * zi + p[3] * dt_dz;
                let j_row = [1.0, ui, gi, ti, -dm_dz * inv_s, -dm_dz * zi];
                let w_ri = wi * ri;
                for r in 0..6 {
                    beta[r] += w_ri * j_row[r];
                    let w_jr = wi * j_row[r];
                    for c in r..6 {
                        i_mat[r][c] += w_jr * j_row[c];
                    }
                }
            }
            for r in 0..6 {
                for c in 0..r {
                    i_mat[r][c] = i_mat[c][r];
                }
                i_mat[r][r] = i_mat[r][r] * (1.0 + lam) + 1e-9;
            }

            let Some(dp) = solve_linear(i_mat, beta) else {
                lam *= 10.0;
                if lam > 1e5 {
                    break;
                }
                continue;
            };

            let mut alpha = 1.0_f64;
            let mut accepted = false;
            let mut diff = 0.0_f64;
            for _ in 0..6 {
                let mut np_ = [
                    p[0] + alpha * dp[0],
                    p[1] + alpha * dp[1],
                    (p[2] + alpha * dp[2]).max(0.0),
                    (p[3] + alpha * dp[3]).max(0.0),
                    (p[4] + alpha * dp[4]).clamp(-mu_lim, mu_lim),
                    (p[5] + alpha * dp[5]).clamp(lsig_min, lsig_max),
                ];
                if mode.is_poisson() {
                    let mut nb0 = np_[0];
                    let mut nb1 = np_[1];
                    if !project_positive_endpoints(&mut nb0, &mut nb1, u[0], u[n - 1]) {
                        alpha *= 0.5;
                        continue;
                    }
                    np_[0] = nb0;
                    np_[1] = nb1;
                }
                let inv_s_n = 1.0 / np_[5].exp();
                let nc = eval_loss_with(y, mode, |idx| tail_point(&np_, inv_s_n, r_tail, u[idx]).0);
                if nc.is_finite() && nc <= c_cur + 1e-9 {
                    diff = c_cur - nc;
                    p = np_;
                    c_cur = nc;
                    accepted = true;
                    lam = (lam * 0.3).max(1e-6);
                    break;
                }
                alpha *= 0.5;
            }

            if !accepted {
                lam *= 10.0;
                if lam > 1e5 {
                    break;
                }
            } else if diff < 1e-4 {
                break;
            }
        }

        if c_cur.is_finite() && c_cur < best_loss {
            best_loss = c_cur;
        }
    }

    best_loss.is_finite().then_some(best_loss)
}

/// Fit the 4-parameter flat-shelf-to-flat-floor downward step null model (`H0_step`)
/// for Compton-edge rejection:
/// `m_i = b0 + 0.5 * S * erfc((u_i - u0) / (sqrt(2) * sigma_s))`, with `S >= 0`.
///
/// Fixing the linear slope to zero ensures `H0_step` only matches true shelf-to-floor
/// Compton edges and cannot mimic a real photopeak shoulder sitting on a steep downward
/// continuum. Returns the minimum loss (`C_step`) if the fit converges to a finite value.
pub(super) fn fit_step_continuum(
    u: &[f64],
    y: &[f64],
    sigma_seed: f64,
    sigma_bounds: (f64, f64),
    mode: LossMode<'_>,
) -> Option<f64> {
    let n = y.len();
    if n < 8 {
        return None;
    }

    let edge = 3.min((n / 4).max(1));
    let y_lo = y[..edge].iter().sum::<f64>() / edge as f64;
    let y_hi = y[n - edge..].iter().sum::<f64>() / edge as f64;
    let step_init = (y_lo - y_hi).max(1.0);
    let b0_init = if mode.is_poisson() {
        y_hi.max(1e-4)
    } else {
        y_hi
    };

    let du = (u[n - 1] - u[0]).max(4.0);
    let sig_lo = sigma_bounds.0.max(0.50);
    let sig_hi = sigma_bounds.1.max(sig_lo + 0.02);
    let lsig_min = sig_lo.ln();
    let lsig_max = sig_hi.ln();
    let u0_lim = 0.44 * du;
    let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
    let inv_sqrt_2pi = 1.0 / (2.0 * std::f64::consts::PI).sqrt();

    let mut p = [
        b0_init,
        step_init,
        0.0_f64,
        sigma_seed.clamp(sig_lo, sig_hi).ln(),
    ];

    let step_point = |par: &[f64; 4], inv_s: f64, ui: f64| -> (f64, f64, f64) {
        let z = (ui - par[2]) * inv_s;
        let sf = 0.5 * erfc_approx(z * inv_sqrt2);
        let raw = par[0] + par[1] * sf;
        let mi = if mode.is_poisson() {
            raw.max(1e-5)
        } else {
            raw
        };
        (mi, z, sf)
    };

    let inv_s0 = 1.0 / p[3].exp();
    let mut c_cur = eval_loss_with(y, mode, |idx| step_point(&p, inv_s0, u[idx]).0);
    if !c_cur.is_finite() {
        return None;
    }
    let mut lam = 1e-2_f64;

    for _ in 0..24 {
        let inv_s = 1.0 / p[3].exp();
        let mut i_mat = [[0.0_f64; 4]; 4];
        let mut beta = [0.0_f64; 4];

        for idx in 0..n {
            let (mi, zi, si) = step_point(&p, inv_s, u[idx]);
            let wi = match mode {
                LossMode::PoissonCash => 1.0 / mi.max(1e-5),
                LossMode::GaussianWls(iv) => iv[idx],
            };
            let ri = y[idx] - mi;
            let phi = (-0.5 * zi * zi).exp() * inv_sqrt_2pi;
            let j_row = [1.0, si, p[1] * phi * inv_s, p[1] * phi * zi];
            let w_ri = wi * ri;
            for r in 0..4 {
                beta[r] += w_ri * j_row[r];
                let w_jr = wi * j_row[r];
                for c in r..4 {
                    i_mat[r][c] += w_jr * j_row[c];
                }
            }
        }
        for r in 0..4 {
            for c in 0..r {
                i_mat[r][c] = i_mat[c][r];
            }
            i_mat[r][r] = i_mat[r][r] * (1.0 + lam) + 1e-9;
        }

        let Some(dp) = solve_linear(i_mat, beta) else {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
            continue;
        };

        let mut alpha = 1.0_f64;
        let mut accepted = false;
        let mut diff = 0.0_f64;
        for _ in 0..6 {
            let np_ = [
                if mode.is_poisson() {
                    (p[0] + alpha * dp[0]).max(1e-5)
                } else {
                    p[0] + alpha * dp[0]
                },
                (p[1] + alpha * dp[1]).max(0.0),
                (p[2] + alpha * dp[2]).clamp(-u0_lim, u0_lim),
                (p[3] + alpha * dp[3]).clamp(lsig_min, lsig_max),
            ];
            let inv_s_n = 1.0 / np_[3].exp();
            let nc = eval_loss_with(y, mode, |idx| step_point(&np_, inv_s_n, u[idx]).0);
            if nc.is_finite() && nc <= c_cur + 1e-9 {
                diff = c_cur - nc;
                p = np_;
                c_cur = nc;
                accepted = true;
                lam = (lam * 0.3).max(1e-6);
                break;
            }
            alpha *= 0.5;
        }

        if !accepted {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
        } else if diff < 1e-4 {
            break;
        }
    }

    c_cur.is_finite().then_some(c_cur)
}

/// Fit a shared-width `K`-Gaussian multiplet (`D = 2*K + 3` parameters:
/// `[b0, b1, ln(sigma), A_0, mu_0, ..., A_{K-1}, mu_{K-1}]`) under exact Cash Poisson
/// deviance or Gaussian WLS using damped Fisher scoring.
pub(super) fn fit_multi_gaussian<const K: usize, const D: usize>(
    u: &[f64],
    y: &[f64],
    init: DoubleFitInit,
    peak_seeds: &[(f64, f64); K], // (mu_u, amp)
    bounds: DoubleFitBounds,
    mode: LossMode<'_>,
) -> Option<MultiFit> {
    debug_assert_eq!(D, 2 * K + 3);
    let n = y.len();
    if n < D + 2 || K < 2 {
        return None;
    }

    let du = (u[n - 1] - u[0]).max(4.0);
    let sig_lo = bounds.sigma.0.max(0.50);
    let sig_hi = bounds.sigma.1.max(sig_lo + 0.02);
    let lsig_min = sig_lo.ln();
    let lsig_max = sig_hi.ln();
    let mu_lim = 0.46 * du;

    let mut sorted_seeds = *peak_seeds;
    sorted_seeds.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut p = [0.0_f64; D];
    p[0] = init.b0;
    p[1] = init.b1;
    p[2] = init.sigma.clamp(sig_lo, sig_hi).ln();
    for (k, &(mu_k, amp_k)) in sorted_seeds.iter().enumerate() {
        p[3 + 2 * k] = amp_k.max(0.5);
        p[4 + 2 * k] = mu_k.clamp(-mu_lim, mu_lim);
    }

    let mk_point = |par: &[f64; D], inv_s: f64, ui: f64| -> (f64, [f64; K], [f64; K]) {
        let mut z_k = [0.0_f64; K];
        let mut g_k = [0.0_f64; K];
        let mut raw = par[0] + par[1] * ui;
        for k in 0..K {
            let z = (ui - par[4 + 2 * k]) * inv_s;
            let g = (-0.5 * z * z).exp();
            z_k[k] = z;
            g_k[k] = g;
            raw += par[3 + 2 * k] * g;
        }
        let mi = if mode.is_poisson() {
            raw.max(1e-5)
        } else {
            raw
        };
        (mi, z_k, g_k)
    };

    let inv_s0 = 1.0 / p[2].exp();
    let mut c_cur = eval_loss_with(y, mode, |idx| mk_point(&p, inv_s0, u[idx]).0);
    if !c_cur.is_finite() {
        return None;
    }
    let mut lam = 1e-2_f64;

    for _ in 0..35 {
        let inv_s = 1.0 / p[2].exp();
        let mut i_mat = [[0.0_f64; D]; D];
        let mut beta = [0.0_f64; D];

        for idx in 0..n {
            let ui = u[idx];
            let (mi, z_k, g_k) = mk_point(&p, inv_s, ui);
            let wi = match mode {
                LossMode::PoissonCash => 1.0 / mi.max(1e-5),
                LossMode::GaussianWls(iv) => iv[idx],
            };
            let ri = y[idx] - mi;
            let mut j_row = [0.0_f64; D];
            j_row[0] = 1.0;
            j_row[1] = ui;
            let mut d_lsig = 0.0_f64;
            for k in 0..K {
                let ak = p[3 + 2 * k];
                let gk = g_k[k];
                let zk = z_k[k];
                j_row[3 + 2 * k] = gk;
                j_row[4 + 2 * k] = ak * gk * zk * inv_s;
                d_lsig += ak * gk * zk * zk;
            }
            j_row[2] = d_lsig;

            let w_ri = wi * ri;
            for r in 0..D {
                beta[r] += w_ri * j_row[r];
                let w_jr = wi * j_row[r];
                for c in r..D {
                    i_mat[r][c] += w_jr * j_row[c];
                }
            }
        }
        for r in 0..D {
            for c in 0..r {
                i_mat[r][c] = i_mat[c][r];
            }
            i_mat[r][r] = i_mat[r][r] * (1.0 + lam) + 1e-9;
        }

        let Some(dp) = solve_linear(i_mat, beta) else {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
            continue;
        };

        let mut alpha = 1.0_f64;
        let mut accepted = false;
        let mut diff = 0.0_f64;
        for _ in 0..6 {
            let mut np_ = [0.0_f64; D];
            np_[0] = p[0] + alpha * dp[0];
            np_[1] = p[1] + alpha * dp[1];
            np_[2] = (p[2] + alpha * dp[2]).clamp(lsig_min, lsig_max);

            let mut pairs = [(0.0_f64, 0.0_f64); K];
            for k in 0..K {
                pairs[k] = (
                    (p[4 + 2 * k] + alpha * dp[4 + 2 * k]).clamp(-mu_lim, mu_lim),
                    (p[3 + 2 * k] + alpha * dp[3 + 2 * k]).max(0.0),
                );
            }
            // INVARIANT: Centroids stay sorted and separated by >= min_sep inside [-mu_lim, mu_lim]
            // after every step to prevent component collapse or label swapping.
            pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

            let psig_n = np_[2].exp();
            let min_sep = (bounds.sep_sigma.0 * psig_n).max(bounds.min_abs_sep);
            let mut feasible = true;
            for k in 1..K {
                if pairs[k].0 - pairs[k - 1].0 < min_sep {
                    pairs[k].0 = pairs[k - 1].0 + min_sep;
                }
            }
            if pairs[K - 1].0 > mu_lim {
                let shift = pairs[K - 1].0 - mu_lim;
                for pair in &mut pairs {
                    pair.0 -= shift;
                }
                if pairs[0].0 < -mu_lim {
                    feasible = false;
                }
            }
            if !feasible {
                alpha *= 0.5;
                continue;
            }
            for (k, &(mu_k, amp_k)) in pairs.iter().enumerate() {
                np_[3 + 2 * k] = amp_k;
                np_[4 + 2 * k] = mu_k;
            }

            if mode.is_poisson() {
                let mut nb0 = np_[0];
                let mut nb1 = np_[1];
                if !project_positive_endpoints(&mut nb0, &mut nb1, u[0], u[n - 1]) {
                    alpha *= 0.5;
                    continue;
                }
                np_[0] = nb0;
                np_[1] = nb1;
            }

            let nc = eval_loss_with(y, mode, |idx| mk_point(&np_, 1.0 / psig_n, u[idx]).0);
            if nc.is_finite() && nc <= c_cur + 1e-9 {
                diff = c_cur - nc;
                p = np_;
                c_cur = nc;
                accepted = true;
                lam = (lam * 0.3).max(1e-6);
                break;
            }
            alpha *= 0.5;
        }

        if !accepted {
            lam *= 10.0;
            if lam > 1e5 {
                break;
            }
        } else if diff < 1e-4 {
            break;
        }
    }

    let mut peaks: Vec<(f64, f64)> = (0..K).map(|k| (p[4 + 2 * k], p[3 + 2 * k])).collect();
    peaks.sort_by(|a, b| a.0.total_cmp(&b.0));

    c_cur.is_finite().then_some(MultiFit {
        b0: p[0],
        b1: p[1],
        sigma_u: p[2].exp(),
        peaks,
        loss: c_cur,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fit_concave_continuum_rescue_separates_peak_from_curved_baseline() {
        let u: Vec<f64> = (-12..=12).map(f64::from).collect();
        let y: Vec<f64> = u
            .iter()
            .map(|&ui| {
                let cont = 0.35_f64.mul_add(ui * ui, (-2.5_f64).mul_add(ui, 60.0));
                let peak = 250.0 * (-0.5 * (ui / 1.8).powi(2)).exp();
                cont + peak
            })
            .collect();

        // Short slice returns None
        assert!(fit_concave_continuum_rescue(&u[..8], &y[..8], 1.8, (0.6, 5.0)).is_none());

        let (c0, fit, _b2) = fit_concave_continuum_rescue(&u, &y, 1.8, (0.6, 5.0))
            .expect("concave continuum rescue should converge on synthetic peak");
        assert!(c0.is_finite() && fit.loss.is_finite());
        assert!(c0 > fit.loss + 50.0, "peak model should improve Cash deviance over H0");
        assert!(fit.mu_u.abs() < 0.5);
        assert!((fit.sigma_u - 1.8).abs() < 0.5);
        assert!(fit.amp > 150.0);
    }
}
