//! Default piecewise, cubic-spline, and monotonic polynomial energy calibration for `RaySID`.

use super::{
    DEFAULT_CHANNEL_TH_AVG, EnergyRange, MAX_CHANNEL_TH_AVG, MIN_CHANNEL_TH_AVG, NUM_CHANNELS,
    usize_to_f64,
};

const CALIB_POLY_DEGREE: usize = 12;
const CALIB_POLY_TERMS: usize = CALIB_POLY_DEGREE + 1;

fn sanitize_channel_th_avg(channel_th_avg: f64) -> f64 {
    if !channel_th_avg.is_finite() || channel_th_avg <= 0.0_f64 {
        DEFAULT_CHANNEL_TH_AVG
    } else {
        channel_th_avg.clamp(MIN_CHANNEL_TH_AVG, MAX_CHANNEL_TH_AVG)
    }
}

fn interp_kev_table(channel: f64, chs: &[f64], kevs: &[f64]) -> f64 {
    for idx in 1..chs.len() {
        let x1 = chs.get(idx).copied().unwrap_or(0.0_f64);
        if channel <= x1 {
            let x0 = chs.get(idx.saturating_sub(1)).copied().unwrap_or(0.0_f64);
            let y0 = kevs.get(idx.saturating_sub(1)).copied().unwrap_or(0.0_f64);
            let y1 = kevs.get(idx).copied().unwrap_or(y0);
            let denom = (x1 - x0).max(1e-9_f64);
            return y0 + (y1 - y0) * (channel - x0) / denom;
        }
    }
    *kevs.last().unwrap_or(&0.0_f64)
}

/// Evaluates `SpectrumUtils.channel2kevOld` (`SpectrumUtils.java:485-626`) for one `RaySID` channel.
#[must_use]
#[expect(
    clippy::suboptimal_flops,
    reason = "matches upstream SpectrumUtils.java piecewise anchor formulas verbatim"
)]
#[expect(
    clippy::min_ident_chars,
    reason = "uses upstream SpectrumUtils.java math anchor variable names (`f`, `d`)"
)]
pub fn channel_to_kev_piecewise(channel: f64, channel_th_avg: f64, range: EnergyRange) -> f64 {
    const LOW_KEVS: [f64; 15] = [
        8.0_f64, 32.0_f64, 59.5_f64, 93.0_f64, 185.7_f64, 239.0_f64, 295.0_f64, 338.0_f64,
        352.0_f64, 511.0_f64, 583.0_f64, 609.0_f64, 661.7_f64, 911.0_f64, 1000.0_f64,
    ];
    const MID_KEVS: [f64; 12] = [
        15.0_f64, 26.3_f64, 32.0_f64, 59.6_f64, 238.6_f64, 338.3_f64, 583.2_f64, 661.7_f64,
        911.2_f64, 1460.8_f64, 1609.0_f64, 2100.0_f64,
    ];
    const HIGH_KEVS: [f64; 12] = [
        20.0_f64, 32.0_f64, 59.6_f64, 238.6_f64, 338.3_f64, 583.2_f64, 661.7_f64, 930.0_f64,
        1460.8_f64, 1609.0_f64, 2614.5_f64, 3500.0_f64,
    ];
    if !(40.0_f64..=1800.0_f64).contains(&channel) {
        return 0.0_f64;
    }
    let f = sanitize_channel_th_avg(channel_th_avg);
    let d = 847.0_f64 - f;

    match range {
        EnergyRange::Low => {
            let chs = [
                40.0_f64,
                100.0_f64,
                223.0_f64 - 0.21_f64 * d,
                357.0_f64 - 0.53_f64 * d,
                685.0_f64 - 0.927_f64 * d,
                847.0_f64 - 1.0_f64 * d,
                992.0_f64 - 0.995_f64 * d,
                1081.0_f64 - 0.97_f64 * d,
                1120.0_f64 - 0.95_f64 * d,
                1381.0_f64 - 0.6_f64 * d,
                1454.0_f64 - 0.39_f64 * d,
                1474.0_f64 - 0.29_f64 * d,
                1500.0_f64,
                1700.0_f64,
                1800.0_f64,
            ];
            interp_kev_table(channel, &chs, &LOW_KEVS)
        }
        EnergyRange::Mid => {
            let chs = [
                40.0_f64,
                0.1126_f64 * f,
                100.0_f64,
                0.2023_f64 * f,
                0.6318_f64 * f,
                0.8376_f64 * f,
                1.2091_f64 * f,
                1.2749_f64 * f,
                1.5094_f64 * f,
                1.9279_f64 * f,
                2.0007_f64 * f,
                1800.0_f64,
            ];
            interp_kev_table(channel, &chs, &MID_KEVS)
        }
        EnergyRange::High => {
            let chs = [
                40.0_f64,
                100.0_f64,
                0.1556_f64 * f,
                0.378_f64 * f,
                0.4929_f64 * f,
                0.7386_f64 * f,
                0.7995_f64 * f,
                0.9892_f64 * f,
                1.2847_f64 * f,
                1.3399_f64 * f,
                1.6559_f64 * f,
                1800.0_f64,
            ];
            interp_kev_table(channel, &chs, &HIGH_KEVS)
        }
    }
}

fn build_spline_knots(range: EnergyRange, th_avg: f64) -> ([f64; 13], [f64; 13], [f64; 12]) {
    let (start_kev, end_kev) = match range {
        EnergyRange::Low => (8.0_f64, 1000.0_f64),
        EnergyRange::Mid => (15.0_f64, 2100.0_f64),
        EnergyRange::High => (20.0_f64, 3500.0_f64),
    };

    let mut xk = [0.0_f64; 13];
    let mut yk = [0.0_f64; 13];
    xk[0] = 0.0_f64;
    yk[0] = start_kev;
    for knot_idx in 1_usize..=11_usize {
        let ch = usize_to_f64(knot_idx.saturating_mul(150));
        if let Some(slot) = xk.get_mut(knot_idx) {
            *slot = ch;
        }
        if let Some(slot) = yk.get_mut(knot_idx) {
            *slot = channel_to_kev_piecewise(ch, th_avg, range);
        }
    }
    xk[12] = usize_to_f64(NUM_CHANNELS.saturating_sub(1));
    yk[12] = end_kev;

    let mut steps = [0.0_f64; 12];
    for seg in 0_usize..12_usize {
        let next_x = xk.get(seg.saturating_add(1)).copied().unwrap_or(0.0_f64);
        let cur_x = xk.get(seg).copied().unwrap_or(0.0_f64);
        if let Some(slot) = steps.get_mut(seg) {
            *slot = next_x - cur_x;
        }
    }
    (xk, yk, steps)
}

#[expect(
    clippy::suboptimal_flops,
    reason = "matches Apache Commons Math SplineInterpolator tridiagonal formulas cleanly"
)]
fn tridiagonal_forward_sweep(
    xk: &[f64; 13],
    yk: &[f64; 13],
    steps: &[f64; 12],
) -> ([f64; 12], [f64; 13]) {
    let mut mu = [0.0_f64; 12];
    let mut rhs = [0.0_f64; 13];
    for idx in 1_usize..12_usize {
        let prev = idx.saturating_sub(1);
        let next = idx.saturating_add(1);
        let h_prev = steps.get(prev).copied().unwrap_or(1.0_f64);
        let h_cur = steps.get(idx).copied().unwrap_or(1.0_f64);
        let mu_prev = mu.get(prev).copied().unwrap_or(0.0_f64);
        let span = xk.get(next).copied().unwrap_or(0.0_f64)
            - xk.get(prev).copied().unwrap_or(0.0_f64);
        let diag = 2.0_f64 * span - h_prev * mu_prev;
        if let Some(slot) = mu.get_mut(idx) {
            *slot = h_cur / diag;
        }
        let num = 3.0_f64
            * (yk.get(next).copied().unwrap_or(0.0_f64) * h_prev
                - yk.get(idx).copied().unwrap_or(0.0_f64) * span
                + yk.get(prev).copied().unwrap_or(0.0_f64) * h_cur)
            / (h_prev * h_cur);
        let z_prev = rhs.get(prev).copied().unwrap_or(0.0_f64);
        if let Some(slot) = rhs.get_mut(idx) {
            *slot = (num - h_prev * z_prev) / diag;
        }
    }
    (mu, rhs)
}

#[expect(
    clippy::suboptimal_flops,
    reason = "matches Apache Commons Math SplineInterpolator tridiagonal formulas cleanly"
)]
fn tridiagonal_back_substitute(
    yk: &[f64; 13],
    steps: &[f64; 12],
    mu: &[f64; 12],
    rhs: &[f64; 13],
) -> ([f64; 12], [f64; 13], [f64; 12]) {
    let mut c_coeff = [0.0_f64; 13];
    let mut b_coeff = [0.0_f64; 12];
    let mut d_coeff = [0.0_f64; 12];
    for idx in (0_usize..12_usize).rev() {
        let next = idx.saturating_add(1);
        let c_next = c_coeff.get(next).copied().unwrap_or(0.0_f64);
        let z_cur = rhs.get(idx).copied().unwrap_or(0.0_f64);
        let mu_cur = mu.get(idx).copied().unwrap_or(0.0_f64);
        let c_cur = z_cur - mu_cur * c_next;
        if let Some(slot) = c_coeff.get_mut(idx) {
            *slot = c_cur;
        }
        let h_cur = steps.get(idx).copied().unwrap_or(1.0_f64);
        let dy =
            yk.get(next).copied().unwrap_or(0.0_f64) - yk.get(idx).copied().unwrap_or(0.0_f64);
        if let Some(slot) = b_coeff.get_mut(idx) {
            *slot = dy / h_cur - h_cur * (c_next + 2.0_f64 * c_cur) / 3.0_f64;
        }
        if let Some(slot) = d_coeff.get_mut(idx) {
            *slot = (c_next - c_cur) / (3.0_f64 * h_cur);
        }
    }
    (b_coeff, c_coeff, d_coeff)
}

#[expect(
    clippy::suboptimal_flops,
    reason = "matches Apache Commons Math SplineInterpolator evaluation formula verbatim"
)]
fn eval_cubic_spline(
    xk: &[f64; 13],
    yk: &[f64; 13],
    b_coeff: &[f64; 12],
    c_coeff: &[f64; 13],
    d_coeff: &[f64; 12],
) -> Vec<f64> {
    let mut out = Vec::with_capacity(NUM_CHANNELS);
    let mut seg = 0_usize;
    for ch_idx in 0..NUM_CHANNELS {
        let xv = usize_to_f64(ch_idx);
        while seg.saturating_add(1) < 12
            && xv >= xk.get(seg.saturating_add(1)).copied().unwrap_or(f64::MAX)
        {
            seg = seg.saturating_add(1);
        }
        let dx = xv - xk.get(seg).copied().unwrap_or(0.0_f64);
        let y_seg = yk.get(seg).copied().unwrap_or(0.0_f64);
        let b_seg = b_coeff.get(seg).copied().unwrap_or(0.0_f64);
        let c_seg = c_coeff.get(seg).copied().unwrap_or(0.0_f64);
        let d_seg = d_coeff.get(seg).copied().unwrap_or(0.0_f64);
        out.push(y_seg + dx * (b_seg + dx * (c_seg + dx * d_seg)));
    }
    out
}

/// Computes the 1,800-channel `keV` curve produced by `SpectrumUtils.recalculateEnergyCalibration`
/// (`SpectrumUtils.java:344-470`, natural cubic spline over `0, 150, ..., 1650, 1799`).
#[must_use]
pub fn default_channel_energies_kev(range: EnergyRange, channel_th_avg: f64) -> Vec<f64> {
    let th_avg = sanitize_channel_th_avg(channel_th_avg);
    let (xk, yk, steps) = build_spline_knots(range, th_avg);
    let (mu, rhs) = tridiagonal_forward_sweep(&xk, &yk, &steps);
    let (b_coeff, c_coeff, d_coeff) = tridiagonal_back_substitute(&yk, &steps, &mu, &rhs);
    eval_cubic_spline(&xk, &yk, &b_coeff, &c_coeff, &d_coeff)
}

#[expect(
    clippy::min_ident_chars,
    reason = "standard Horner polynomial evaluation parameters (`x`, `c`)"
)]
fn horner_eval(coeffs: &[f64], x: f64) -> f64 {
    coeffs.iter().fold(0.0_f64, |acc, &c| acc.mul_add(x, c))
}

fn find_pivot_row(
    mat: &[[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    col: usize,
) -> Option<usize> {
    let mut pivot_row = col;
    let mut pivot_abs = mat
        .get(col)
        .and_then(|row_slice| row_slice.get(col))
        .copied()
        .unwrap_or(0.0_f64)
        .abs();
    for (row, mat_row) in mat.iter().enumerate().skip(col.saturating_add(1)) {
        let cand = mat_row.get(col).copied().unwrap_or(0.0_f64).abs();
        if cand > pivot_abs {
            pivot_abs = cand;
            pivot_row = row;
        }
    }
    if !pivot_abs.is_finite() || pivot_abs < 1e-15_f64 {
        return None;
    }
    Some(pivot_row)
}

fn eliminate_pivot_column(
    mat: &mut [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    rhs: &mut [f64; CALIB_POLY_TERMS],
    col: usize,
) -> Option<()> {
    let diag = mat
        .get(col)
        .and_then(|row_slice| row_slice.get(col))
        .copied()
        .unwrap_or(0.0_f64);
    let pivot_vals = *mat.get(col)?;
    let b_col = *rhs.get(col)?;
    for row in col.saturating_add(1)..CALIB_POLY_TERMS {
        let row_slice = mat.get_mut(row)?;
        let factor = row_slice.get(col).copied().unwrap_or(0.0_f64) / diag;
        if let Some(cell) = row_slice.get_mut(col) {
            *cell = 0.0_f64;
        }
        for col_k in col.saturating_add(1)..CALIB_POLY_TERMS {
            let pivot_k = pivot_vals.get(col_k).copied().unwrap_or(0.0_f64);
            if let Some(cell) = row_slice.get_mut(col_k) {
                *cell = (-factor).mul_add(pivot_k, *cell);
            }
        }
        if let Some(b_row) = rhs.get_mut(row) {
            *b_row = (-factor).mul_add(b_col, *b_row);
        }
    }
    Some(())
}

fn back_substitute_13(
    mat: &[[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    rhs: &[f64; CALIB_POLY_TERMS],
) -> Option<[f64; CALIB_POLY_TERMS]> {
    let mut sol = [0.0_f64; CALIB_POLY_TERMS];
    for row in (0..CALIB_POLY_TERMS).rev() {
        let mut sum = *rhs.get(row)?;
        let row_slice = mat.get(row)?;
        for col in row.saturating_add(1)..CALIB_POLY_TERMS {
            let a_rc = row_slice.get(col).copied().unwrap_or(0.0_f64);
            let x_c = sol.get(col).copied().unwrap_or(0.0_f64);
            sum = (-a_rc).mul_add(x_c, sum);
        }
        let diag = row_slice.get(row).copied().unwrap_or(0.0_f64);
        let val = sum / diag;
        if !val.is_finite() {
            return None;
        }
        if let Some(slot) = sol.get_mut(row) {
            *slot = val;
        }
    }
    Some(sol)
}

fn solve_linear_13(
    mut mat: [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    mut rhs: [f64; CALIB_POLY_TERMS],
) -> Option<[f64; CALIB_POLY_TERMS]> {
    for col in 0..CALIB_POLY_TERMS {
        let pivot_row = find_pivot_row(&mat, col)?;
        if pivot_row != col {
            mat.swap(col, pivot_row);
            rhs.swap(col, pivot_row);
        }
        eliminate_pivot_column(&mut mat, &mut rhs, col)?;
    }
    back_substitute_13(&mat, &rhs)
}

fn eval_basis_rows(norm_ch: f64) -> ([f64; CALIB_POLY_TERMS], [f64; CALIB_POLY_TERMS]) {
    let mut upow = [1.0_f64; CALIB_POLY_TERMS];
    for exp in 1..CALIB_POLY_TERMS {
        let prev = upow.get(exp.saturating_sub(1)).copied().unwrap_or(1.0_f64);
        if let Some(slot) = upow.get_mut(exp) {
            *slot = prev * norm_ch;
        }
    }
    let mut v_row = [0.0_f64; CALIB_POLY_TERMS];
    let mut d2_row = [0.0_f64; CALIB_POLY_TERMS];
    for col in 0..CALIB_POLY_TERMS {
        let exp = CALIB_POLY_DEGREE.saturating_sub(col);
        if let Some(slot) = v_row.get_mut(col) {
            *slot = upow.get(exp).copied().unwrap_or(0.0_f64);
        }
        if exp >= 2 {
            let p_prev2 = upow.get(exp.saturating_sub(2)).copied().unwrap_or(0.0_f64);
            let deriv2 = usize_to_f64(exp.saturating_mul(exp.saturating_sub(1)));
            if let Some(slot) = d2_row.get_mut(col) {
                *slot = deriv2 * p_prev2;
            }
        }
    }
    (v_row, d2_row)
}

fn accumulate_normal_row(
    v_row: &[f64; CALIB_POLY_TERMS],
    d2_row: &[f64; CALIB_POLY_TERMS],
    target_kev: f64,
    vtv: &mut [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    dtd: &mut [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    rhs: &mut [f64; CALIB_POLY_TERMS],
) {
    for row in 0..CALIB_POLY_TERMS {
        let v_i = v_row.get(row).copied().unwrap_or(0.0_f64);
        let d_i = d2_row.get(row).copied().unwrap_or(0.0_f64);
        if let Some(slot) = rhs.get_mut(row) {
            *slot = v_i.mul_add(target_kev, *slot);
        }
        for col in row..CALIB_POLY_TERMS {
            let v_j = v_row.get(col).copied().unwrap_or(0.0_f64);
            let d_j = d2_row.get(col).copied().unwrap_or(0.0_f64);
            if let Some(cell) = vtv.get_mut(row).and_then(|row_slice| row_slice.get_mut(col)) {
                *cell = v_i.mul_add(v_j, *cell);
            }
            if let Some(cell) = dtd.get_mut(row).and_then(|row_slice| row_slice.get_mut(col)) {
                *cell = d_i.mul_add(d_j, *cell);
            }
        }
    }
}

fn mirror_upper_triangle(mat: &mut [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS]) {
    for row in 0..CALIB_POLY_TERMS {
        for col in 0..row {
            let upper = mat
                .get(col)
                .and_then(|row_slice| row_slice.get(row))
                .copied()
                .unwrap_or(0.0_f64);
            if let Some(cell) = mat.get_mut(row).and_then(|row_slice| row_slice.get_mut(col)) {
                *cell = upper;
            }
        }
    }
}

fn build_calibration_normal_equations(
    ys: &[f64],
    scale: f64,
) -> (
    [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    [f64; CALIB_POLY_TERMS],
) {
    let mut vtv = [[0.0_f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS];
    let mut dtd = [[0.0_f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS];
    let mut rhs = [0.0_f64; CALIB_POLY_TERMS];

    for (ch_idx, &target_kev) in ys.iter().enumerate() {
        let (v_row, d2_row) = eval_basis_rows(usize_to_f64(ch_idx) / scale);
        accumulate_normal_row(&v_row, &d2_row, target_kev, &mut vtv, &mut dtd, &mut rhs);
    }
    mirror_upper_triangle(&mut vtv);
    mirror_upper_triangle(&mut dtd);
    (vtv, dtd, rhs)
}

fn regularized_matrix(
    vtv: &[[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    dtd: &[[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS],
    lam: f64,
) -> [[f64; CALIB_POLY_TERMS]; CALIB_POLY_TERMS] {
    let mut mat = *vtv;
    if lam > 0.0_f64 {
        for (row, d_row) in dtd.iter().enumerate() {
            for (col, &d_val) in d_row.iter().enumerate() {
                if let Some(cell) = mat.get_mut(row).and_then(|row_slice| row_slice.get_mut(col)) {
                    *cell = lam.mul_add(d_val, *cell);
                }
            }
        }
    }
    mat
}

fn is_strictly_monotonic_on_channels(coeffs: &[f64]) -> bool {
    let mut prev = horner_eval(coeffs, 0.0_f64);
    if !prev.is_finite() {
        return false;
    }
    for ch_idx in 1..NUM_CHANNELS {
        let cur = horner_eval(coeffs, usize_to_f64(ch_idx));
        if !cur.is_finite() || cur <= prev {
            return false;
        }
        prev = cur;
    }
    true
}

/// Fits a strictly monotonic descending-degree polynomial `[a_d, ..., a_1, a_0]` (`keV` vs channel)
/// to [`default_channel_energies_kev`] for the given [`EnergyRange`] and `channelThAvg`.
#[must_use]
pub fn default_calibration_coefficients(range: EnergyRange, channel_th_avg: f64) -> Vec<f64> {
    let ys = default_channel_energies_kev(range, channel_th_avg);
    let scale = usize_to_f64(NUM_CHANNELS.saturating_sub(1));
    let (vtv, dtd, rhs) = build_calibration_normal_equations(&ys, scale);

    for lam in [
        0.0_f64, 1e-8_f64, 5e-8_f64, 2e-7_f64, 1e-6_f64, 5e-6_f64, 2e-5_f64,
    ] {
        let mat = regularized_matrix(&vtv, &dtd, lam);
        let Some(cu) = solve_linear_13(mat, rhs) else {
            continue;
        };
        let mut coeffs = Vec::with_capacity(CALIB_POLY_TERMS);
        for (col, &c_val) in cu.iter().enumerate() {
            let exp = i32::try_from(CALIB_POLY_DEGREE.saturating_sub(col)).unwrap_or(0_i32);
            coeffs.push(c_val / scale.powi(exp));
        }
        if coeffs.iter().all(|val| val.is_finite()) && is_strictly_monotonic_on_channels(&coeffs) {
            return coeffs;
        }
    }

    // Guaranteed monotonic linear fallback if ill-conditioned:
    let y0 = ys.first().copied().unwrap_or(0.0_f64);
    let y1 = ys.last().copied().unwrap_or(scale);
    vec![(y1 - y0) / scale, y0]
}
