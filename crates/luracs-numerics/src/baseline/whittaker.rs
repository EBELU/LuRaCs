/// Reusable O(N) scratch buffers for iterative Whittaker banded Cholesky solves.
pub(super) struct WhittakerWorkspace {
    d0: Vec<f64>,
    d1: Vec<f64>,
    d2: Vec<f64>,
    fwd: Vec<f64>,
    l0: Vec<f64>,
    l1: Vec<f64>,
    l2: Vec<f64>,
    rhs: Vec<f64>,
}

impl WhittakerWorkspace {
    fn ensure_len(&mut self, n: usize) {
        if self.d0.len() != n {
            self.d0.resize(n, 0.0_f64);
            self.d1.resize(n, 0.0_f64);
            self.d2.resize(n, 0.0_f64);
            self.fwd.resize(n, 0.0_f64);
            self.l0.resize(n, 0.0_f64);
            self.l1.resize(n, 0.0_f64);
            self.l2.resize(n, 0.0_f64);
            self.rhs.resize(n, 0.0_f64);
        }
    }

    pub(super) fn new(n: usize) -> Self {
        Self {
            d0: vec![0.0_f64; n],
            d1: vec![0.0_f64; n],
            d2: vec![0.0_f64; n],
            fwd: vec![0.0_f64; n],
            l0: vec![0.0_f64; n],
            l1: vec![0.0_f64; n],
            l2: vec![0.0_f64; n],
            rhs: vec![0.0_f64; n],
        }
    }
}

fn assemble_whittaker_system(
    y: &[f64],
    w: &[f64],
    lam_d2: &[f64],
    ws: &mut WhittakerWorkspace,
) {
    let n = y.len();
    ws.d1.fill(0.0_f64);
    ws.d2.fill(0.0_f64);

    for ((d0_slot, rhs_slot), (&y_val, &w_val)) in ws
        .d0
        .iter_mut()
        .zip(ws.rhs.iter_mut())
        .zip(y.iter().zip(w.iter()))
    {
        *d0_slot = w_val.max(1e-12_f64);
        *rhs_slot = w_val * y_val;
    }
    for (idx, &lam_val) in lam_d2.iter().take(n.saturating_sub(2)).enumerate() {
        let lam = lam_val.max(0.0_f64);
        // D2 row idx has entries (+1, -2, +1) at (idx, idx+1, idx+2)
        if let Some([d0_0, d0_1, d0_2]) = ws.d0.get_mut(idx..idx.saturating_add(3)) {
            *d0_0 += lam;
            *d0_1 = 4.0_f64.mul_add(lam, *d0_1);
            *d0_2 += lam;
        }
        if let Some([d1_0, d1_1]) = ws.d1.get_mut(idx..idx.saturating_add(2)) {
            *d1_0 = 2.0_f64.mul_add(-lam, *d1_0);
            *d1_1 = 2.0_f64.mul_add(-lam, *d1_1);
        }
        if let Some(d2_slot) = ws.d2.get_mut(idx) {
            *d2_slot += lam;
        }
    }
}

fn factorize_banded_cholesky(ws: &mut WhittakerWorkspace) {
    let n = ws.d0.len();
    for idx in 0..n {
        let mut sum_diag = ws.d0.get(idx).copied().unwrap_or(0.0_f64);
        if let Some(prev) = idx.checked_sub(1) {
            let l1_prev = ws.l1.get(prev).copied().unwrap_or(0.0_f64);
            sum_diag = l1_prev.mul_add(-l1_prev, sum_diag);
        }
        if let Some(prev2) = idx.checked_sub(2) {
            let l2_prev = ws.l2.get(prev2).copied().unwrap_or(0.0_f64);
            sum_diag = l2_prev.mul_add(-l2_prev, sum_diag);
        }
        let diag = sum_diag.max(1e-15_f64).sqrt();
        if let Some(slot) = ws.l0.get_mut(idx) {
            *slot = diag;
        }
        let inv = 1.0_f64 / diag;
        if idx.saturating_add(1) < n {
            let mut sum_off = ws.d1.get(idx).copied().unwrap_or(0.0_f64);
            if let Some(prev) = idx.checked_sub(1) {
                let l1_prev = ws.l1.get(prev).copied().unwrap_or(0.0_f64);
                let l2_prev = ws.l2.get(prev).copied().unwrap_or(0.0_f64);
                sum_off = l1_prev.mul_add(-l2_prev, sum_off);
            }
            if let Some(slot) = ws.l1.get_mut(idx) {
                *slot = sum_off * inv;
            }
        }
        if idx.saturating_add(2) < n {
            let d2_val = ws.d2.get(idx).copied().unwrap_or(0.0_f64);
            if let Some(slot) = ws.l2.get_mut(idx) {
                *slot = d2_val * inv;
            }
        }
    }
}

fn backsolve_banded_cholesky(ws: &mut WhittakerWorkspace, sol: &mut [f64]) {
    let n = ws.rhs.len();
    // Forward substitution: L fwd = rhs
    for idx in 0..n {
        let mut acc = ws.rhs.get(idx).copied().unwrap_or(0.0_f64);
        if let Some(prev) = idx.checked_sub(1) {
            let l1_prev = ws.l1.get(prev).copied().unwrap_or(0.0_f64);
            let fwd_prev = ws.fwd.get(prev).copied().unwrap_or(0.0_f64);
            acc = l1_prev.mul_add(-fwd_prev, acc);
        }
        if let Some(prev2) = idx.checked_sub(2) {
            let l2_prev = ws.l2.get(prev2).copied().unwrap_or(0.0_f64);
            let fwd_prev2 = ws.fwd.get(prev2).copied().unwrap_or(0.0_f64);
            acc = l2_prev.mul_add(-fwd_prev2, acc);
        }
        let diag = ws.l0.get(idx).copied().unwrap_or(1.0_f64);
        if let Some(slot) = ws.fwd.get_mut(idx) {
            *slot = acc / diag;
        }
    }

    // Back substitution: L^T sol = fwd
    for idx in (0..n).rev() {
        let mut acc = ws.fwd.get(idx).copied().unwrap_or(0.0_f64);
        let next1 = idx.saturating_add(1);
        if next1 < n {
            let l1_cur = ws.l1.get(idx).copied().unwrap_or(0.0_f64);
            let sol_1 = sol.get(next1).copied().unwrap_or(0.0_f64);
            acc = l1_cur.mul_add(-sol_1, acc);
        }
        let next2 = idx.saturating_add(2);
        if next2 < n {
            let l2_cur = ws.l2.get(idx).copied().unwrap_or(0.0_f64);
            let sol_2 = sol.get(next2).copied().unwrap_or(0.0_f64);
            acc = l2_cur.mul_add(-sol_2, acc);
        }
        let diag = ws.l0.get(idx).copied().unwrap_or(1.0_f64);
        if let Some(slot) = sol.get_mut(idx) {
            *slot = acc / diag;
        }
    }
}

/// Solves `(diag(w) + D2^T diag(lam_d2) D2) out = w * y` in O(N) with zero per-call allocations.
pub(super) fn solve_whittaker_banded_into(
    y: &[f64],
    w: &[f64],
    lam_d2: &[f64],
    ws: &mut WhittakerWorkspace,
    out: &mut [f64],
) {
    let n = y.len();
    if n < 3 {
        if let Some(dst) = out.get_mut(..n) {
            dst.copy_from_slice(y);
        }
        return;
    }
    ws.ensure_len(n);
    assemble_whittaker_system(y, w, lam_d2, ws);
    factorize_banded_cholesky(ws);
    backsolve_banded_cholesky(ws, out);
}

/// Solves `(diag(w) + D2^T diag(lam_d2) D2) z = w * y` in O(N) via symmetric banded Cholesky.
pub(super) fn solve_whittaker_banded(y: &[f64], w: &[f64], lam_d2: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0_f64; y.len()];
    let mut ws = WhittakerWorkspace::new(y.len());
    solve_whittaker_banded_into(y, w, lam_d2, &mut ws, &mut out);
    out
}
