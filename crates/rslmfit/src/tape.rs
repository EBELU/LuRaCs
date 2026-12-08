//! Flat post-order bytecode tape ([`CompiledModel<X>`]) and pre-allocated
//! contiguous register/Jacobian memory slab ([`EvalScratch`]).
//!
//! All parameter indices, tie topological orders, and register liveness slots
//! are resolved once at compile time so every solver iteration runs with
//! **zero heap allocations**.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::autodiff::{Dual, Jet2};
use crate::component::{Component, ParamLinearity};
use crate::error::{FitError, Result};
use crate::expr::{BinaryOp, ExprNode, Model};
use crate::params::{CompiledTie, ParamMapping, ParamRole, Parameters};

#[derive(Debug, Clone)]
pub(crate) struct CompiledLeaf<X: Copy + Send + Sync + 'static> {
    pub(crate) component: Arc<dyn Component<X>>,
    /// Global parameter index for each local parameter `0..k`.
    pub(crate) param_indices: Vec<usize>,
    /// Linearity of each local parameter (metadata for Phase 2 VarPro).
    pub(crate) param_linearity: Vec<ParamLinearity>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum TapeOp {
    Leaf {
        leaf_idx: usize,
        dst_reg: usize,
    },
    Neg {
        reg: usize,
    },
    Binary {
        op: BinaryOp,
        lhs_reg: usize,
        rhs_reg: usize,
    },
}

/// Flat, compiled, `Send + Sync` model tape ready for zero-allocation evaluation,
/// Jacobian assembly, `Jet2` geodesic acceleration, and parallel batch fitting.
#[derive(Debug, Clone)]
pub struct CompiledModel<X = f64>
where
    X: Copy + Send + Sync + 'static,
{
    pub(crate) source_model: Model<X>,
    pub(crate) source_params: Parameters,
    pub(crate) mapping: ParamMapping,
    pub(crate) leaves: Vec<CompiledLeaf<X>>,
    pub(crate) ops: Vec<TapeOp>,
    pub(crate) n_regs: usize,
    pub(crate) max_leaf_params: usize,
    /// True when the top-level expression is purely additive/subtractive over leaves
    /// (enables exact VarPro linear-parameter projection in Phase 2).
    pub(crate) is_additive: bool,
}

impl<X: Copy + Send + Sync + 'static> CompiledModel<X> {
    /// Compile a [`Model<X>`] and [`Parameters`] into a flat bytecode tape.
    pub fn compile(model: &Model<X>, params: &Parameters) -> Result<Self> {
        // 1. Collect required parameter names in deterministic left-to-right order
        let raw_leaves = model.leaves();
        let mut required_names: Vec<String> = Vec::new();
        for leaf in &raw_leaves {
            let prefix = leaf.prefix();
            for spec in leaf.param_specs() {
                required_names.push(format!("{prefix}{}", spec.name));
            }
        }

        let mapping = ParamMapping::compile(&required_names, params)?;

        // 2. Flatten ExprNode DAG into post-order tape with stack register recycling
        let mut leaves: Vec<CompiledLeaf<X>> = Vec::with_capacity(raw_leaves.len());
        let mut ops: Vec<TapeOp> = Vec::new();
        let mut stack_top = 0_usize;
        let mut max_regs = 0_usize;
        let mut max_leaf_params = 0_usize;
        let mut is_additive = true;

        emit_node(
            &model.root,
            &mapping,
            &mut leaves,
            &mut ops,
            &mut stack_top,
            &mut max_regs,
            &mut max_leaf_params,
            &mut is_additive,
        )?;

        Ok(Self {
            source_model: model.clone(),
            source_params: params.clone(),
            mapping,
            leaves,
            ops,
            n_regs: max_regs.max(1),
            max_leaf_params: max_leaf_params.max(1),
            is_additive,
        })
    }

    /// Number of free (optimized) latent parameters `phi`.
    #[inline]
    pub const fn n_free(&self) -> usize {
        self.mapping.n_free()
    }

    /// Total number of model parameters (free, fixed, and tied).
    #[inline]
    pub const fn n_total_params(&self) -> usize {
        self.mapping.n_total()
    }

    /// Initial unconstrained latent parameter vector `phi` derived from the source [`Parameters`].
    #[inline]
    pub fn initial_phi(&self) -> &[f64] {
        self.mapping.initial_phi()
    }

    /// Return `true` if the top-level model expression is purely additive/subtractive over leaves.
    #[inline]
    pub const fn is_additive(&self) -> bool {
        self.is_additive
    }

    /// True if all leaves referencing `param_idx` (directly or transitively via
    /// linear ties) declare it as [`ParamLinearity::Linear`], no nonlinear tie
    /// depends on `param_idx`, and the overall expression is purely additive.
    pub fn is_linear_param(&self, param_idx: usize) -> bool {
        if !self.is_additive {
            return false;
        }
        let n_total = self.mapping.n_total();
        if param_idx >= n_total {
            return false;
        }
        // Trace forward reachability from `param_idx` through parameter ties.
        let mut reachable = vec![false; n_total];
        reachable[param_idx] = true;
        for &idx in &self.mapping.eval_order {
            if let ParamRole::Tied(tie) = &self.mapping.roles[idx] {
                match tie {
                    CompiledTie::Linear { terms, .. } => {
                        if terms.iter().any(|&(ti, c)| c != 0.0 && reachable[ti]) {
                            reachable[idx] = true;
                        }
                    }
                    CompiledTie::Nonlinear { inputs, .. } => {
                        if inputs.iter().any(|&ti| reachable[ti]) {
                            return false;
                        }
                    }
                }
            }
        }

        let mut seen = false;
        for leaf in &self.leaves {
            for (&pi, &lin) in leaf.param_indices.iter().zip(leaf.param_linearity.iter()) {
                if reachable[pi] {
                    seen = true;
                    if lin != ParamLinearity::Linear {
                        return false;
                    }
                }
            }
        }
        seen
    }

    /// Source [`Parameters`] snapshot used when compiling this tape.
    #[inline]
    pub const fn source_params(&self) -> &Parameters {
        &self.source_params
    }

    const fn validate_phi(&self, phi: &[f64]) -> Result<()> {
        if phi.len() != self.n_free() {
            return Err(FitError::LengthMismatch {
                field: "phi",
                expected: self.n_free(),
                got: phi.len(),
            });
        }
        Ok(())
    }

    /// Compiled [`ParamMapping`] translating between latent `phi` and physical `theta`.
    #[inline]
    pub const fn mapping(&self) -> &ParamMapping {
        &self.mapping
    }

    /// Evaluate the compiled model at `x` for latent vector `phi` with **zero heap allocations**.
    ///
    /// Returns a slice `&[f64]` of length `x.len()` borrowed from `scratch`.
    pub fn eval<'s>(
        &self,
        scratch: &'s mut EvalScratch,
        x: &[X],
        phi: &[f64],
    ) -> Result<&'s [f64]> {
        self.validate_phi(phi)?;
        let m = x.len();
        scratch.ensure_len(self, m);
        self.mapping
            .decode_values(phi, &mut scratch.theta, &mut scratch.tie_f64);

        for &op in &self.ops {
            match op {
                TapeOp::Leaf { leaf_idx, dst_reg } => {
                    let leaf = &self.leaves[leaf_idx];
                    let k = leaf.param_indices.len();
                    for (slot, &pi) in leaf.param_indices.iter().enumerate() {
                        scratch.local_params[slot] = scratch.theta[pi];
                    }
                    let dst = &mut scratch.reg_vals[dst_reg * m..(dst_reg + 1) * m];
                    leaf.component
                        .eval_into(x, &scratch.local_params[..k], dst);
                }
                TapeOp::Neg { reg } => {
                    let dst = &mut scratch.reg_vals[reg * m..(reg + 1) * m];
                    for v in dst.iter_mut() {
                        *v = -*v;
                    }
                }
                TapeOp::Binary {
                    op,
                    lhs_reg,
                    rhs_reg,
                } => {
                    // Register stack guarantees lhs_reg < rhs_reg.
                    let (left_part, right_part) = scratch.reg_vals.split_at_mut(rhs_reg * m);
                    let u = &mut left_part[lhs_reg * m..(lhs_reg + 1) * m];
                    let v = &right_part[..m];
                    match op {
                        BinaryOp::Add => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui += vi;
                            }
                        }
                        BinaryOp::Sub => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui -= vi;
                            }
                        }
                        BinaryOp::Mul => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui *= vi;
                            }
                        }
                        BinaryOp::Div => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui /= vi;
                            }
                        }
                    }
                }
            }
        }

        let out = &scratch.reg_vals[..m];
        if out.iter().any(|v| !v.is_finite()) {
            return Err(FitError::NonFiniteEvaluation);
        }
        Ok(out)
    }

    /// Evaluate both model values `(&[f64], len = m)` AND the column-major
    /// Jacobian w.r.t. free latent parameters `(&[f64], len = m * n_free)`
    /// with **zero heap allocations**.
    pub fn eval_and_jacobian<'s>(
        &self,
        scratch: &'s mut EvalScratch,
        x: &[X],
        phi: &[f64],
    ) -> Result<(&'s [f64], &'s [f64])> {
        self.validate_phi(phi)?;
        let m = x.len();
        let n_free = self.n_free();
        let n_total = self.n_total_params();
        scratch.ensure_len(self, m);

        self.mapping.decode_values_and_jacobian(
            phi,
            &mut scratch.theta,
            &mut scratch.m_jac,
            &mut scratch.tie_dual,
        );

        let reg_j_stride = m * n_free;

        for &op in &self.ops {
            match op {
                TapeOp::Leaf { leaf_idx, dst_reg } => {
                    let leaf = &self.leaves[leaf_idx];
                    let k = leaf.param_indices.len();
                    for (slot, &pi) in leaf.param_indices.iter().enumerate() {
                        scratch.local_params[slot] = scratch.theta[pi];
                    }
                    let dst_v = &mut scratch.reg_vals[dst_reg * m..(dst_reg + 1) * m];
                    let analytic = leaf.component.eval_and_jacobian_into(
                        x,
                        &scratch.local_params[..k],
                        dst_v,
                        &mut scratch.local_jac[..k * m],
                    );
                    if !analytic {
                        // Central finite-difference fallback (zero alloc using scratch.fd_tmp)
                        leaf.component
                            .eval_into(x, &scratch.local_params[..k], dst_v);
                        let eps = f64::EPSILON.cbrt(); // optimal central-diff step (~6e-6)
                        for l in 0..k {
                            let p0 = scratch.local_params[l];
                            let h = eps * p0.abs().max(1.0);
                            scratch.local_params[l] = p0 + h;
                            leaf.component.eval_into(
                                x,
                                &scratch.local_params[..k],
                                &mut scratch.fd_plus[..m],
                            );
                            scratch.local_params[l] = p0 - h;
                            leaf.component.eval_into(
                                x,
                                &scratch.local_params[..k],
                                &mut scratch.fd_minus[..m],
                            );
                            scratch.local_params[l] = p0;
                            let inv_2h = 0.5 / h;
                            let jcol = &mut scratch.local_jac[l * m..(l + 1) * m];
                            for ((jc, &fp), &fm) in jcol
                                .iter_mut()
                                .zip(scratch.fd_plus[..m].iter())
                                .zip(scratch.fd_minus[..m].iter())
                            {
                                *jc = (fp - fm) * inv_2h;
                            }
                        }
                    }

                    // Project local Jacobian (m x k) through M (n_total x n_free) -> dst_j (m x n_free)
                    let dst_j = &mut scratch.reg_jacs[dst_reg * reg_j_stride..(dst_reg + 1) * reg_j_stride];
                    dst_j.fill(0.0);
                    for f in 0..n_free {
                        let m_col_off = f * n_total;
                        let dst_col = &mut dst_j[f * m..(f + 1) * m];
                        for (l, &pi) in leaf.param_indices.iter().enumerate() {
                            let coeff = scratch.m_jac[m_col_off + pi];
                            if coeff != 0.0 {
                                let src_col = &scratch.local_jac[l * m..(l + 1) * m];
                                for (dj, &sj) in dst_col.iter_mut().zip(src_col.iter()) {
                                    *dj = coeff.mul_add(sj, *dj);
                                }
                            }
                        }
                    }
                }
                TapeOp::Neg { reg } => {
                    for v in &mut scratch.reg_vals[reg * m..(reg + 1) * m] {
                        *v = -*v;
                    }
                    for j in &mut scratch.reg_jacs[reg * reg_j_stride..(reg + 1) * reg_j_stride] {
                        *j = -*j;
                    }
                }
                TapeOp::Binary {
                    op,
                    lhs_reg,
                    rhs_reg,
                } => {
                    let (v_left, v_right) = scratch.reg_vals.split_at_mut(rhs_reg * m);
                    let u = &mut v_left[lhs_reg * m..(lhs_reg + 1) * m];
                    let v = &v_right[..m];

                    let (j_left, j_right) =
                        scratch.reg_jacs.split_at_mut(rhs_reg * reg_j_stride);
                    let ju = &mut j_left[lhs_reg * reg_j_stride..(lhs_reg + 1) * reg_j_stride];
                    let jv = &j_right[..reg_j_stride];

                    match op {
                        BinaryOp::Add => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui += vi;
                            }
                            for (jui, &jvi) in ju.iter_mut().zip(jv.iter()) {
                                *jui += jvi;
                            }
                        }
                        BinaryOp::Sub => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui -= vi;
                            }
                            for (jui, &jvi) in ju.iter_mut().zip(jv.iter()) {
                                *jui -= jvi;
                            }
                        }
                        BinaryOp::Mul => {
                            for f in 0..n_free {
                                let col_u = &mut ju[f * m..(f + 1) * m];
                                let col_v = &jv[f * m..(f + 1) * m];
                                for (((jui, &jvi), &ui), &vi) in col_u
                                    .iter_mut()
                                    .zip(col_v.iter())
                                    .zip(u.iter())
                                    .zip(v.iter())
                                {
                                    *jui = vi.mul_add(*jui, ui * jvi);
                                }
                            }
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui *= vi;
                            }
                        }
                        BinaryOp::Div => {
                            for f in 0..n_free {
                                let col_u = &mut ju[f * m..(f + 1) * m];
                                let col_v = &jv[f * m..(f + 1) * m];
                                for (((jui, &jvi), &ui), &vi) in col_u
                                    .iter_mut()
                                    .zip(col_v.iter())
                                    .zip(u.iter())
                                    .zip(v.iter())
                                {
                                    let inv_v = 1.0 / vi;
                                    let q = ui * inv_v;
                                    *jui = q.mul_add(-jvi, *jui) * inv_v;
                                }
                            }
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui /= vi;
                            }
                        }
                    }
                }
            }
        }

        let vals = &scratch.reg_vals[..m];
        let jac = &scratch.reg_jacs[..reg_j_stride];
        if vals.iter().any(|v| !v.is_finite()) || jac.iter().any(|v| !v.is_finite()) {
            return Err(FitError::NonFiniteEvaluation);
        }
        Ok((vals, jac))
    }

    /// Evaluate the exact directional second derivative $f_{vv}$ along latent
    /// velocity `velocity` using [`Jet2`] propagation (for Geodesic Acceleration)
    /// with **zero heap allocations**.
    ///
    /// Returns `Ok(Some(f_vv))` when all leaves support `Jet2`, or `Ok(None)` if
    /// any black-box leaf does not implement `eval_jet2_into` (callers can fall
    /// back to directional finite differences).
    pub fn eval_directional_d2<'s>(
        &self,
        scratch: &'s mut EvalScratch,
        x: &[X],
        phi: &[f64],
        velocity: &[f64],
    ) -> Result<Option<&'s [f64]>> {
        self.validate_phi(phi)?;
        if velocity.len() != self.n_free() {
            return Err(FitError::LengthMismatch {
                field: "velocity",
                expected: self.n_free(),
                got: velocity.len(),
            });
        }
        let m = x.len();
        scratch.ensure_len(self, m);

        self.mapping.decode_jet2(
            phi,
            velocity,
            &mut scratch.param_jets,
            &mut scratch.tie_jet,
        );

        for &op in &self.ops {
            match op {
                TapeOp::Leaf { leaf_idx, dst_reg } => {
                    let leaf = &self.leaves[leaf_idx];
                    let k = leaf.param_indices.len();
                    for (slot, &pi) in leaf.param_indices.iter().enumerate() {
                        scratch.local_jets[slot] = scratch.param_jets[pi];
                    }
                    let dst = &mut scratch.reg_jets[dst_reg * m..(dst_reg + 1) * m];
                    if !leaf
                        .component
                        .eval_jet2_into(x, &scratch.local_jets[..k], dst)
                    {
                        return Ok(None);
                    }
                }
                TapeOp::Neg { reg } => {
                    for v in &mut scratch.reg_jets[reg * m..(reg + 1) * m] {
                        *v = -*v;
                    }
                }
                TapeOp::Binary {
                    op,
                    lhs_reg,
                    rhs_reg,
                } => {
                    let (left, right) = scratch.reg_jets.split_at_mut(rhs_reg * m);
                    let u = &mut left[lhs_reg * m..(lhs_reg + 1) * m];
                    let v = &right[..m];
                    match op {
                        BinaryOp::Add => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui += vi;
                            }
                        }
                        BinaryOp::Sub => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui -= vi;
                            }
                        }
                        BinaryOp::Mul => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui *= vi;
                            }
                        }
                        BinaryOp::Div => {
                            for (ui, &vi) in u.iter_mut().zip(v.iter()) {
                                *ui /= vi;
                            }
                        }
                    }
                }
            }
        }

        for (slot, jet) in scratch.fd_plus[..m]
            .iter_mut()
            .zip(scratch.reg_jets[..m].iter())
        {
            if !jet.d2.is_finite() {
                return Err(FitError::NonFiniteEvaluation);
            }
            *slot = jet.d2;
        }
        Ok(Some(&scratch.fd_plus[..m]))
    }

    /// Evaluate every leaf component individually at `x` for latent vector `phi`.
    ///
    /// Keys use each component's `prefix()` (or `{kind_name}_{idx}` when empty);
    /// if two components share the same non-empty prefix, colliding keys are
    /// disambiguated as `{prefix}{kind_name}_{idx}`.
    pub fn eval_components(
        &self,
        scratch: &mut EvalScratch,
        x: &[X],
        phi: &[f64],
    ) -> Result<BTreeMap<String, Vec<f64>>> {
        self.validate_phi(phi)?;
        let m = x.len();
        scratch.ensure_len(self, m);
        self.mapping
            .decode_values(phi, &mut scratch.theta, &mut scratch.tie_f64);

        let mut out = BTreeMap::new();
        for (idx, leaf) in self.leaves.iter().enumerate() {
            let k = leaf.param_indices.len();
            for (slot, &pi) in leaf.param_indices.iter().enumerate() {
                scratch.local_params[slot] = scratch.theta[pi];
            }
            let mut buf = vec![0.0_f64; m];
            leaf.component
                .eval_into(x, &scratch.local_params[..k], &mut buf);
            let base_key = if leaf.component.prefix().is_empty() {
                format!("{}_{idx}", leaf.component.kind_name())
            } else {
                leaf.component.prefix().to_owned()
            };
            let key = if out.contains_key(&base_key) {
                format!("{base_key}{}_{idx}", leaf.component.kind_name())
            } else {
                base_key
            };
            out.insert(key, buf);
        }
        Ok(out)
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_node<X: Copy + Send + Sync + 'static>(
    node: &ExprNode<X>,
    mapping: &ParamMapping,
    leaves: &mut Vec<CompiledLeaf<X>>,
    ops: &mut Vec<TapeOp>,
    stack_top: &mut usize,
    max_regs: &mut usize,
    max_leaf_params: &mut usize,
    is_additive: &mut bool,
) -> Result<()> {
    match node {
        ExprNode::Leaf(comp) => {
            let prefix = comp.prefix();
            let specs = comp.param_specs();
            let mut param_indices = Vec::with_capacity(specs.len());
            let mut param_linearity = Vec::with_capacity(specs.len());
            for spec in specs {
                let full = format!("{prefix}{}", spec.name);
                let idx = mapping
                    .index_of(&full)
                    .ok_or(FitError::UnknownParameter(full))?;
                param_indices.push(idx);
                param_linearity.push(spec.linearity);
            }
            *max_leaf_params = (*max_leaf_params).max(param_indices.len());
            let leaf_idx = leaves.len();
            leaves.push(CompiledLeaf {
                component: Arc::clone(comp),
                param_indices,
                param_linearity,
            });
            let dst_reg = *stack_top;
            *stack_top += 1;
            *max_regs = (*max_regs).max(*stack_top);
            ops.push(TapeOp::Leaf { leaf_idx, dst_reg });
        }
        ExprNode::Neg(inner) => {
            emit_node(
                inner,
                mapping,
                leaves,
                ops,
                stack_top,
                max_regs,
                max_leaf_params,
                is_additive,
            )?;
            let reg = *stack_top - 1;
            ops.push(TapeOp::Neg { reg });
        }
        ExprNode::Binary { op, lhs, rhs } => {
            if matches!(op, BinaryOp::Mul | BinaryOp::Div) {
                *is_additive = false;
            }
            emit_node(
                lhs,
                mapping,
                leaves,
                ops,
                stack_top,
                max_regs,
                max_leaf_params,
                is_additive,
            )?;
            emit_node(
                rhs,
                mapping,
                leaves,
                ops,
                stack_top,
                max_regs,
                max_leaf_params,
                is_additive,
            )?;
            let rhs_reg = *stack_top - 1;
            let lhs_reg = *stack_top - 2;
            *stack_top -= 1;
            ops.push(TapeOp::Binary {
                op: *op,
                lhs_reg,
                rhs_reg,
            });
        }
    }
    Ok(())
}

/// Pre-allocated contiguous register & Jacobian scratchpad reused across every
/// solver iteration so inner evaluation performs **zero heap allocations**.
#[derive(Debug, Clone)]
pub struct EvalScratch {
    n_points: usize,
    pub(crate) theta: Vec<f64>,
    pub(crate) m_jac: Vec<f64>,
    pub(crate) param_jets: Vec<Jet2>,
    pub(crate) local_params: Vec<f64>,
    pub(crate) local_jets: Vec<Jet2>,
    pub(crate) local_jac: Vec<f64>,
    pub(crate) tie_f64: Vec<f64>,
    pub(crate) tie_dual: Vec<Dual>,
    pub(crate) tie_jet: Vec<Jet2>,
    pub(crate) reg_vals: Vec<f64>,
    pub(crate) reg_jacs: Vec<f64>,
    pub(crate) reg_jets: Vec<Jet2>,
    pub(crate) fd_plus: Vec<f64>,
    pub(crate) fd_minus: Vec<f64>,
}

impl EvalScratch {
    /// Allocate a scratchpad sized for `compiled` and `n_points`.
    pub fn new<X: Copy + Send + Sync + 'static>(
        compiled: &CompiledModel<X>,
        n_points: usize,
    ) -> Self {
        let n_total = compiled.n_total_params();
        let n_free = compiled.n_free();
        let n_regs = compiled.n_regs;
        let max_k = compiled.max_leaf_params;
        let max_tie = compiled.mapping.max_tie_arity.max(1);

        Self {
            n_points,
            theta: vec![0.0; n_total],
            m_jac: vec![0.0; n_total * n_free],
            param_jets: vec![Jet2::constant(0.0); n_total],
            local_params: vec![0.0; max_k],
            local_jets: vec![Jet2::constant(0.0); max_k],
            local_jac: vec![0.0; max_k * n_points],
            tie_f64: vec![0.0; max_tie],
            tie_dual: vec![Dual::constant(0.0); max_tie],
            tie_jet: vec![Jet2::constant(0.0); max_tie],
            reg_vals: vec![0.0; n_regs * n_points],
            reg_jacs: vec![0.0; n_regs * n_free * n_points],
            reg_jets: vec![Jet2::constant(0.0); n_regs * n_points],
            fd_plus: vec![0.0; n_points],
            fd_minus: vec![0.0; n_points],
        }
    }

    /// Resize buffers if any dimension of `compiled` or `n_points` exceeds current capacity
    /// (zero-overhead no-op when reusing across matching or smaller dimensions).
    fn ensure_len<X: Copy + Send + Sync + 'static>(
        &mut self,
        compiled: &CompiledModel<X>,
        n_points: usize,
    ) {
        let n_total = compiled.n_total_params();
        let n_free = compiled.n_free();
        let n_regs = compiled.n_regs;
        let max_k = compiled.max_leaf_params;
        let max_tie = compiled.mapping.max_tie_arity.max(1);

        if n_points <= self.n_points
            && self.theta.len() >= n_total
            && self.m_jac.len() >= n_total * n_free
            && self.param_jets.len() >= n_total
            && self.local_params.len() >= max_k
            && self.local_jets.len() >= max_k
            && self.local_jac.len() >= max_k * n_points
            && self.tie_f64.len() >= max_tie
            && self.tie_dual.len() >= max_tie
            && self.tie_jet.len() >= max_tie
            && self.reg_vals.len() >= n_regs * n_points
            && self.reg_jacs.len() >= n_regs * n_free * n_points
            && self.reg_jets.len() >= n_regs * n_points
            && self.fd_plus.len() >= n_points
            && self.fd_minus.len() >= n_points
        {
            return;
        }
        *self = Self::new(compiled, n_points.max(self.n_points));
    }
}
