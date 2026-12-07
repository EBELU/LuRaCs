//! Dedicated integration test verifying that `CompiledModel::eval`,
//! `CompiledModel::eval_and_jacobian`, and `CompiledModel::eval_directional_d2`
//! perform **zero heap allocations** after `EvalScratch` initialization.

#![allow(clippy::cargo_common_metadata, clippy::multiple_crate_versions)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use luracs_fit::models::{Gaussian, Linear};
use luracs_fit::{EvalScratch, Tie};

struct CountingAlloc;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn compiled_tape_hot_loop_performs_zero_heap_allocations() {
    let p1 = Gaussian::new("p1_");
    let p2 = Gaussian::new("p2_");
    let bkg = Linear::new("bkg_");
    let model = p1.clone() + p2.clone() + bkg;

    let mut params = model.make_params().unwrap();
    params.set(p1.center(), 661.7).unwrap();
    params.set(p1.sigma(), 2.1).unwrap();
    params.set(p2.center(), 670.0).unwrap();
    params.tie(p2.sigma(), Tie::alias(p1.sigma())).unwrap();

    let compiled = model.compile(&params).unwrap();
    let x: Vec<f64> = (0..128).map(|i| 620.0 + i as f64).collect();
    let phi = compiled.initial_phi().to_vec();
    let vel = vec![0.01_f64; compiled.n_free()];
    let mut scratch = EvalScratch::new(&compiled, x.len());

    // Warm up once, then measure 50 iterations of eval + eval_and_jacobian + eval_directional_d2
    let _ = compiled.eval_and_jacobian(&mut scratch, &x, &phi).unwrap();

    let before = ALLOC_COUNT.load(Ordering::SeqCst);
    for _ in 0..50 {
        let _ = compiled.eval(&mut scratch, &x, &phi).unwrap();
        let _ = compiled.eval_and_jacobian(&mut scratch, &x, &phi).unwrap();
        let d2 = compiled
            .eval_directional_d2(&mut scratch, &x, &phi, &vel)
            .unwrap();
        assert!(d2.is_some());
    }
    let after = ALLOC_COUNT.load(Ordering::SeqCst);

    assert_eq!(
        after - before,
        0,
        "expected 0 heap allocations in hot loop, observed {}",
        after - before
    );
}
