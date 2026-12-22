use std::collections::VecDeque;

#[derive(Clone, Copy)]
enum ExtremaKind {
    Max,
    Min,
}

fn should_evict_back(back_val: f64, cand_val: f64, kind: ExtremaKind) -> bool {
    match kind {
        ExtremaKind::Min => back_val >= cand_val,
        ExtremaKind::Max => back_val <= cand_val,
    }
}

fn push_monotonic_candidate(
    deq: &mut VecDeque<usize>,
    y: &[f64],
    cand: usize,
    kind: ExtremaKind,
) {
    let cand_val = y.get(cand).copied().unwrap_or(0.0_f64);
    while let Some(&back) = deq.back() {
        let back_val = y.get(back).copied().unwrap_or(0.0_f64);
        if should_evict_back(back_val, cand_val, kind) {
            deq.pop_back();
        } else {
            break;
        }
    }
    deq.push_back(cand);
}

fn evict_expired_front(deq: &mut VecDeque<usize>, lo: usize) {
    while deq.front().is_some_and(|&front| front < lo) {
        deq.pop_front();
    }
}

fn sliding_extrema(y: &[f64], radius: usize, kind: ExtremaKind) -> Vec<f64> {
    let n = y.len();
    if n == 0 || radius == 0 {
        return y.to_vec();
    }
    let cap = radius.saturating_mul(2).saturating_add(2);
    let mut deq: VecDeque<usize> = VecDeque::with_capacity(cap);
    let mut out = vec![0.0_f64; n];
    let last_idx = n.saturating_sub(1);
    let mut next_push = 0_usize;

    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = idx.saturating_add(radius).min(last_idx);
        for cand in next_push..=hi {
            push_monotonic_candidate(&mut deq, y, cand, kind);
        }
        next_push = hi.saturating_add(1);
        evict_expired_front(&mut deq, idx.saturating_sub(radius));
        if let Some(&val) = deq.front().and_then(|&front_idx| y.get(front_idx)) {
            *slot = val;
        }
    }
    out
}

pub(super) fn morph_opening(y: &[f64], radius: usize) -> Vec<f64> {
    let eroded = sliding_extrema(y, radius, ExtremaKind::Min);
    sliding_extrema(&eroded, radius, ExtremaKind::Max)
}

pub(super) fn imor_impl(y: &[f64], radius: usize, max_iter: usize, tol: f64) -> Vec<f64> {
    let mut base = morph_opening(y, radius);
    let mut work = y.to_vec();
    for _ in 0..max_iter {
        for (work_slot, &base_val) in work.iter_mut().zip(base.iter()) {
            *work_slot = work_slot.min(base_val);
        }
        let opened = morph_opening(&work, radius);
        let mut diff_sq = 0.0_f64;
        let mut norm_sq = 0.0_f64;
        for ((base_slot, &open_val), &work_val) in
            base.iter_mut().zip(opened.iter()).zip(work.iter())
        {
            let next_b = f64::midpoint(open_val, work_val);
            diff_sq += (next_b - *base_slot).powi(2);
            norm_sq += base_slot.powi(2);
            *base_slot = next_b;
        }
        if (diff_sq / norm_sq.max(1e-12_f64)).sqrt() < tol {
            break;
        }
    }
    base
}
