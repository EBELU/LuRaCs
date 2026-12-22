//! Shared numerical primitives for the Cash / WLS peak-detection solvers:
//! statistical loss evaluation, stack Fisher normal-equation assembly,
//! Gaussian elimination with partial pivoting, special functions (`erfc`,
//! left-EMG tail), and positive-endpoint linear baseline projection.

/// Statistical objective used inside a candidate window.
#[derive(Clone, Copy)]
pub(crate) enum LossMode<'wls> {
    /// Weighted Gaussian chi-square with per-bin inverse variances `1 / Var(y_i)`.
    GaussianWls(&'wls [f64]),
    /// Exact Cash / Baker-Cousins Poisson deviance on non-negative counts.
    PoissonCash,
}

impl LossMode<'_> {
    #[inline]
    pub(crate) const fn is_poisson(self) -> bool {
        matches!(self, Self::PoissonCash)
    }

    #[inline]
    pub(super) fn weight_at(self, idx: usize, model_val: f64) -> f64 {
        match self {
            Self::PoissonCash => 1.0_f64 / model_val.max(1e-5_f64),
            Self::GaussianWls(inv_var) => inv_var.get(idx).copied().unwrap_or(0.0_f64),
        }
    }
}

pub(super) fn accumulate_fisher_info<const DIM: usize>(
    info_mat: &mut [[f64; DIM]; DIM],
    j_row: &[f64; DIM],
    weight: f64,
) {
    for (row_idx, (info_row, &j_row_val)) in info_mat.iter_mut().zip(j_row.iter()).enumerate() {
        let w_jr = weight * j_row_val;
        if let Some((upper_cols, j_tail)) = info_row.get_mut(row_idx..).zip(j_row.get(row_idx..)) {
            for (slot, &j_col_val) in upper_cols.iter_mut().zip(j_tail.iter()) {
                *slot = w_jr.mul_add(j_col_val, *slot);
            }
        }
    }
}

pub(super) fn accumulate_fisher_system<const DIM: usize>(
    info_mat: &mut [[f64; DIM]; DIM],
    grad_vec: &mut [f64; DIM],
    j_row: &[f64; DIM],
    weight: f64,
    residual: f64,
) {
    let w_res = weight * residual;
    for (row_idx, ((grad_slot, info_row), &j_row_val)) in grad_vec
        .iter_mut()
        .zip(info_mat.iter_mut())
        .zip(j_row.iter())
        .enumerate()
    {
        *grad_slot = w_res.mul_add(j_row_val, *grad_slot);
        let w_jr = weight * j_row_val;
        if let Some((upper_cols, j_tail)) = info_row.get_mut(row_idx..).zip(j_row.get(row_idx..)) {
            for (slot, &j_col_val) in upper_cols.iter_mut().zip(j_tail.iter()) {
                *slot = w_jr.mul_add(j_col_val, *slot);
            }
        }
    }
}

fn back_substitute<const DIM: usize>(
    mat_a: &[[f64; DIM]; DIM],
    rhs_b: &[f64; DIM],
) -> Option<[f64; DIM]> {
    let mut sol_x = [0.0_f64; DIM];
    for row_idx in (0..DIM).rev() {
        let mut acc = rhs_b.get(row_idx).copied()?;
        let row = mat_a.get(row_idx)?;
        if let Some((row_tail, x_tail)) = row
            .get(row_idx.saturating_add(1)..)
            .zip(sol_x.get(row_idx.saturating_add(1)..))
        {
            for (&a_val, &x_val) in row_tail.iter().zip(x_tail.iter()) {
                acc = (-a_val).mul_add(x_val, acc);
            }
        }
        let diag_val = row.get(row_idx).copied()?;
        let x_val = acc / diag_val;
        if !x_val.is_finite() {
            return None;
        }
        *sol_x.get_mut(row_idx)? = x_val;
    }
    Some(sol_x)
}

/// Complementary error function `erfc(x)` via Abramowitz & Stegun 7.1.26
/// (max absolute error `< 1.5e-7`, zero external dependencies).
#[inline]
pub(crate) fn erfc_approx(x_val: f64) -> f64 {
    let abs_x = x_val.abs();
    let res = erfcx_nonneg(abs_x) * (-abs_x * abs_x).exp();
    if x_val >= 0.0_f64 { res } else { 2.0_f64 - res }
}

/// Scaled complementary error function `erfcx(x) = exp(x²) * erfc(x)` for `x >= 0`
/// via Abramowitz & Stegun 7.1.26 (max error `< 1.5e-7`, overflow-free for all `x >= 0`).
#[inline]
fn erfcx_nonneg(x_val: f64) -> f64 {
    let t_val = 1.0_f64 / 0.327_591_1_f64.mul_add(x_val, 1.0_f64);
    let poly = 1.061_405_429_f64.mul_add(t_val, -1.453_152_027_f64);
    let poly = poly.mul_add(t_val, 1.421_413_741_f64);
    let poly = poly.mul_add(t_val, -0.284_496_736_f64);
    t_val * poly.mul_add(t_val, 0.254_829_592_f64)
}

#[inline]
pub(super) fn eval_loss_with(
    y_vals: &[f64],
    mode: LossMode<'_>,
    mut model_at: impl FnMut(usize) -> f64,
) -> f64 {
    match mode {
        LossMode::PoissonCash => {
            // INVARIANT: Baker–Cousins / Cash Poisson deviance
            // `C = 2 * sum(m_i - y_i - y_i * ln(m_i / y_i))` with `m_i >= 1e-12` floor;
            // exact for zero-count bins (`0 * ln(...) = 0`) and non-negative everywhere.
            let mut sum = 0.0_f64;
            for (idx, &yi) in y_vals.iter().enumerate() {
                let model = model_at(idx).max(1e-12_f64);
                let mut term = model - yi;
                if yi > 0.0_f64 {
                    term = (-yi).mul_add((model / yi).ln(), term);
                }
                sum += term;
            }
            2.0_f64 * sum
        }
        LossMode::GaussianWls(inv_var) => {
            let mut sum = 0.0_f64;
            for (idx, (&yi, &inv_v)) in y_vals.iter().zip(inv_var.iter()).enumerate() {
                let res = yi - model_at(idx);
                sum = (inv_v * res).mul_add(res, sum);
            }
            sum
        }
    }
}

pub(super) fn finalize_symmetric_fisher<const DIM: usize>(
    info_mat: &mut [[f64; DIM]; DIM],
    lam: f64,
) {
    for row_idx in 0..DIM {
        if let Some(diag_slot) = info_mat
            .get_mut(row_idx)
            .and_then(|row| row.get_mut(row_idx))
        {
            *diag_slot = diag_slot.mul_add(1.0_f64 + lam, 1e-9_f64);
        }
        for col_idx in 0..row_idx {
            if let Some(val) = info_mat
                .get(col_idx)
                .and_then(|row| row.get(row_idx))
                .copied()
                && let Some(slot) = info_mat
                    .get_mut(row_idx)
                    .and_then(|row| row.get_mut(col_idx))
            {
                *slot = val;
            }
        }
    }
}

fn forward_eliminate_column<const DIM: usize>(
    mat_a: &mut [[f64; DIM]; DIM],
    rhs_b: &mut [f64; DIM],
    col_idx: usize,
) -> Option<()> {
    let mut pivot = col_idx;
    let mut best = mat_a
        .get(col_idx)
        .and_then(|row| row.get(col_idx))
        .copied()?
        .abs();
    for (row_idx, row) in mat_a.iter().enumerate().skip(col_idx.saturating_add(1)) {
        let val = row.get(col_idx).copied()?.abs();
        if val > best {
            best = val;
            pivot = row_idx;
        }
    }
    if !best.is_finite() || best < 1e-15_f64 {
        return None;
    }
    if pivot != col_idx {
        mat_a.swap(col_idx, pivot);
        rhs_b.swap(col_idx, pivot);
    }
    let inv_piv = 1.0_f64
        / mat_a
            .get(col_idx)
            .and_then(|row| row.get(col_idx))
            .copied()?;
    let piv_row = mat_a.get(col_idx).copied()?;
    let piv_b = rhs_b.get(col_idx).copied()?;
    let next_row = col_idx.saturating_add(1);
    if let Some((lower_rows, lower_rhs)) = mat_a.get_mut(next_row..).zip(rhs_b.get_mut(next_row..))
    {
        for (row, b_slot) in lower_rows.iter_mut().zip(lower_rhs.iter_mut()) {
            let factor = row.get(col_idx).copied()? * inv_piv;
            if factor == 0.0_f64 {
                continue;
            }
            if let Some((row_tail, piv_tail)) = row.get_mut(col_idx..).zip(piv_row.get(col_idx..)) {
                for (cell, &piv_val) in row_tail.iter_mut().zip(piv_tail.iter()) {
                    *cell = (-factor).mul_add(piv_val, *cell);
                }
            }
            *b_slot = (-factor).mul_add(piv_b, *b_slot);
        }
    }
    Some(())
}

/// Overflow-free left-side Exponentially Modified Gaussian (EMG / Hypermet) tail basis:
/// `T(z, r) = 0.5 * exp(r*z + 0.5*r²) * erfc((z + r) / sqrt(2))`, where `z = (u - mu) / sigma`
/// and `r = sigma / beta > 0`.
#[inline]
pub(crate) fn left_emg_tail(z_val: f64, r_ratio: f64) -> f64 {
    let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
    let zr = z_val + r_ratio;
    if zr >= 0.0_f64 {
        0.5_f64 * (-0.5_f64 * z_val * z_val).exp() * erfcx_nonneg(zr * inv_sqrt2)
    } else {
        let arg = r_ratio * 0.5_f64.mul_add(r_ratio, z_val);
        let gauss_erfcx =
            0.5_f64 * (-0.5_f64 * z_val * z_val).exp() * erfcx_nonneg(-zr * inv_sqrt2);
        (arg.exp() - gauss_erfcx).max(0.0_f64)
    }
}

pub(super) fn project_positive_endpoints(
    b0: &mut f64,
    b1: &mut f64,
    u_first: f64,
    u_last: f64,
) -> bool {
    const EPS_M: f64 = 1e-5_f64;
    if b1.mul_add(u_first, *b0) >= EPS_M && b1.mul_add(u_last, *b0) >= EPS_M {
        return true;
    }
    if *b0 < EPS_M {
        *b0 = EPS_M;
    }
    let b1_min = if u_last > 1e-9_f64 {
        (EPS_M - *b0) / u_last
    } else {
        f64::NEG_INFINITY
    };
    let b1_max = if u_first < -1e-9_f64 {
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

/// Solve `A x = b` via Gaussian elimination with partial pivoting on the stack.
pub(crate) fn solve_linear<const DIM: usize>(
    mut mat_a: [[f64; DIM]; DIM],
    mut rhs_b: [f64; DIM],
) -> Option<[f64; DIM]> {
    for col_idx in 0..DIM {
        forward_eliminate_column(&mut mat_a, &mut rhs_b, col_idx)?;
    }
    back_substitute(&mat_a, &rhs_b)
}

#[inline]
pub(super) fn try_eval_poisson_loss_with(
    y_vals: &[f64],
    mut model_at: impl FnMut(usize) -> Option<f64>,
) -> Option<f64> {
    let mut sum = 0.0_f64;
    for (idx, &yi) in y_vals.iter().enumerate() {
        let model = model_at(idx)?.max(1e-12_f64);
        let mut term = model - yi;
        if yi > 0.0_f64 {
            term = (-yi).mul_add((model / yi).ln(), term);
        }
        sum += term;
    }
    Some(2.0_f64 * sum)
}
