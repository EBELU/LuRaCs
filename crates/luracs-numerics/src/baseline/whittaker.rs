fn assemble_whittaker_system(
    y: &[f64],
    w: &[f64],
    lam_d2: &[f64],
) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = y.len();
    let mut d0 = vec![0.0_f64; n];
    let mut d1 = vec![0.0_f64; n]; // A[i, i+1]
    let mut d2 = vec![0.0_f64; n]; // A[i, i+2]
    let mut rhs = vec![0.0_f64; n];

    for ((d0_slot, rhs_slot), (&y_val, &w_val)) in d0
        .iter_mut()
        .zip(rhs.iter_mut())
        .zip(y.iter().zip(w.iter()))
    {
        *d0_slot = w_val.max(1e-12_f64);
        *rhs_slot = w_val * y_val;
    }
    for (idx, &lam_val) in lam_d2.iter().take(n.saturating_sub(2)).enumerate() {
        let lam = lam_val.max(0.0_f64);
        // D2 row idx has entries (+1, -2, +1) at (idx, idx+1, idx+2)
        if let Some([d0_0, d0_1, d0_2]) = d0.get_mut(idx..idx.saturating_add(3)) {
            *d0_0 += lam;
            *d0_1 = 4.0_f64.mul_add(lam, *d0_1);
            *d0_2 += lam;
        }
        if let Some([d1_0, d1_1]) = d1.get_mut(idx..idx.saturating_add(2)) {
            *d1_0 = 2.0_f64.mul_add(-lam, *d1_0);
            *d1_1 = 2.0_f64.mul_add(-lam, *d1_1);
        }
        if let Some(d2_slot) = d2.get_mut(idx) {
            *d2_slot += lam;
        }
    }
    (d0, d1, d2, rhs)
}

fn factorize_banded_cholesky(d0: &[f64], d1: &[f64], d2: &[f64]) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let n = d0.len();
    let mut l0 = vec![0.0_f64; n];
    let mut l1 = vec![0.0_f64; n];
    let mut l2 = vec![0.0_f64; n];

    for idx in 0..n {
        let mut sum_diag = d0.get(idx).copied().unwrap_or(0.0_f64);
        if let Some(prev) = idx.checked_sub(1) {
            let l1_prev = l1.get(prev).copied().unwrap_or(0.0_f64);
            sum_diag = l1_prev.mul_add(-l1_prev, sum_diag);
        }
        if let Some(prev2) = idx.checked_sub(2) {
            let l2_prev = l2.get(prev2).copied().unwrap_or(0.0_f64);
            sum_diag = l2_prev.mul_add(-l2_prev, sum_diag);
        }
        let diag = sum_diag.max(1e-15_f64).sqrt();
        if let Some(slot) = l0.get_mut(idx) {
            *slot = diag;
        }
        let inv = 1.0_f64 / diag;
        if idx.saturating_add(1) < n {
            let mut sum_off = d1.get(idx).copied().unwrap_or(0.0_f64);
            if let Some(prev) = idx.checked_sub(1) {
                let l1_prev = l1.get(prev).copied().unwrap_or(0.0_f64);
                let l2_prev = l2.get(prev).copied().unwrap_or(0.0_f64);
                sum_off = l1_prev.mul_add(-l2_prev, sum_off);
            }
            if let Some(slot) = l1.get_mut(idx) {
                *slot = sum_off * inv;
            }
        }
        if idx.saturating_add(2) < n {
            let d2_val = d2.get(idx).copied().unwrap_or(0.0_f64);
            if let Some(slot) = l2.get_mut(idx) {
                *slot = d2_val * inv;
            }
        }
    }
    (l0, l1, l2)
}

fn backsolve_banded_cholesky(l0: &[f64], l1: &[f64], l2: &[f64], rhs: &[f64]) -> Vec<f64> {
    let n = rhs.len();
    // Forward substitution: L fwd = rhs
    let mut fwd = vec![0.0_f64; n];
    for idx in 0..n {
        let mut acc = rhs.get(idx).copied().unwrap_or(0.0_f64);
        if let Some(prev) = idx.checked_sub(1) {
            let l1_prev = l1.get(prev).copied().unwrap_or(0.0_f64);
            let fwd_prev = fwd.get(prev).copied().unwrap_or(0.0_f64);
            acc = l1_prev.mul_add(-fwd_prev, acc);
        }
        if let Some(prev2) = idx.checked_sub(2) {
            let l2_prev = l2.get(prev2).copied().unwrap_or(0.0_f64);
            let fwd_prev2 = fwd.get(prev2).copied().unwrap_or(0.0_f64);
            acc = l2_prev.mul_add(-fwd_prev2, acc);
        }
        let diag = l0.get(idx).copied().unwrap_or(1.0_f64);
        if let Some(slot) = fwd.get_mut(idx) {
            *slot = acc / diag;
        }
    }

    // Back substitution: L^T sol = fwd
    let mut sol = vec![0.0_f64; n];
    for idx in (0..n).rev() {
        let mut acc = fwd.get(idx).copied().unwrap_or(0.0_f64);
        let next1 = idx.saturating_add(1);
        if next1 < n {
            let l1_cur = l1.get(idx).copied().unwrap_or(0.0_f64);
            let sol_1 = sol.get(next1).copied().unwrap_or(0.0_f64);
            acc = l1_cur.mul_add(-sol_1, acc);
        }
        let next2 = idx.saturating_add(2);
        if next2 < n {
            let l2_cur = l2.get(idx).copied().unwrap_or(0.0_f64);
            let sol_2 = sol.get(next2).copied().unwrap_or(0.0_f64);
            acc = l2_cur.mul_add(-sol_2, acc);
        }
        let diag = l0.get(idx).copied().unwrap_or(1.0_f64);
        if let Some(slot) = sol.get_mut(idx) {
            *slot = acc / diag;
        }
    }
    sol
}

/// Solves `(diag(w) + D2^T diag(lam_d2) D2) z = w * y` in O(N) via symmetric banded Cholesky.
pub(super) fn solve_whittaker_banded(y: &[f64], w: &[f64], lam_d2: &[f64]) -> Vec<f64> {
    if y.len() < 3 {
        return y.to_vec();
    }
    let (d0, d1, d2, rhs) = assemble_whittaker_system(y, w, lam_d2);
    let (l0, l1, l2) = factorize_banded_cholesky(&d0, &d1, &d2);
    backsolve_banded_cholesky(&l0, &l1, &l2, &rhs)
}
