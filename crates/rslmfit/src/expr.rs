//! Composable algebraic [`Model<X = f64>`] expression DAG with `+`, `-`, `*`, `/`
//! operator overloading and iterator summation.

use std::collections::BTreeMap;
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};
use std::sync::Arc;

use crate::autodiff::Jet2;
use crate::component::{Component, ParamSpec};
use crate::error::Result;
use crate::params::{Parameter, Parameters};
use crate::solver::FitBuilder;
use crate::tape::{CompiledModel, EvalScratch};

/// Binary algebraic operation between two sub-models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    /// Pointwise addition `lhs + rhs`.
    Add,
    /// Pointwise subtraction `lhs - rhs`.
    Sub,
    /// Pointwise multiplication `lhs * rhs`.
    Mul,
    /// Pointwise division `lhs / rhs`.
    Div,
}

/// Internal expression tree node for [`Model`].
#[derive(Debug)]
pub enum ExprNode<X = f64>
where
    X: Copy + Send + Sync + 'static,
{
    /// Leaf component node.
    Leaf(Arc<dyn Component<X>>),
    /// Pointwise negation `-inner`.
    Neg(Arc<Self>),
    /// Binary algebraic combination of two sub-expressions.
    Binary {
        /// Binary operator applied pointwise.
        op: BinaryOp,
        /// Left-hand operand expression.
        lhs: Arc<Self>,
        /// Right-hand operand expression.
        rhs: Arc<Self>,
    },
}

/// Composable, cloneable, thread-safe algebraic model expression over domain `X`.
///
/// Supports arbitrary inline operator algebra (`a + b + c`, `env * (p1 + p2) + bkg`)
/// as well as dynamic runtime loops (`model += peak`) and `Iterator::sum()`.
#[derive(Debug)]
pub struct Model<X = f64>
where
    X: Copy + Send + Sync + 'static,
{
    pub(crate) root: Arc<ExprNode<X>>,
}

impl<X: Copy + Send + Sync + 'static> Clone for Model<X> {
    fn clone(&self) -> Self {
        Self {
            root: Arc::clone(&self.root),
        }
    }
}

impl<X: Copy + Send + Sync + 'static> Model<X> {
    /// Wrap any [`Component<X>`] into a [`Model<X>`].
    pub fn leaf<C: Component<X>>(component: C) -> Self {
        Self {
            root: Arc::new(ExprNode::Leaf(Arc::new(component))),
        }
    }

    /// Collect all leaf components in left-to-right traversal order.
    pub fn leaves(&self) -> Vec<Arc<dyn Component<X>>> {
        let mut out = Vec::new();
        collect_leaves(&self.root, &mut out);
        out
    }

    /// Build a [`Parameters`] table populated with default values and bounds
    /// from every leaf component in this model.
    pub fn make_params(&self) -> Result<Parameters> {
        let mut params = Parameters::new();
        for leaf in self.leaves() {
            let prefix = leaf.prefix();
            for spec in leaf.param_specs() {
                let mut p = Parameter::new(format!("{prefix}{}", spec.name), spec.default);
                p.bounds(spec.min, spec.max)?;
                params.insert(p)?;
            }
        }
        Ok(params)
    }

    /// Run each leaf component's initial-parameter `.guess(x, y, params)` hook.
    pub fn guess(&self, x: &[X], y: &[f64], params: &mut Parameters) {
        for leaf in self.leaves() {
            leaf.guess(x, y, params);
        }
    }

    /// Compile this model and its [`Parameters`] into a flat, zero-allocation
    /// [`CompiledModel<X>`] bytecode tape.
    pub fn compile(&self, params: &Parameters) -> Result<CompiledModel<X>> {
        CompiledModel::compile(self, params)
    }

    /// Convenience one-shot evaluation at `x` using `params`.
    pub fn eval(&self, params: &Parameters, x: &[X]) -> Result<Vec<f64>> {
        let compiled = self.compile(params)?;
        let mut scratch = EvalScratch::new(&compiled, x.len());
        let values = compiled.eval(&mut scratch, x, compiled.initial_phi())?;
        Ok(values.to_vec())
    }

    /// Evaluate every leaf component individually at `x`, keyed by component prefix.
    pub fn eval_components(
        &self,
        params: &Parameters,
        x: &[X],
    ) -> Result<BTreeMap<String, Vec<f64>>> {
        let compiled = self.compile(params)?;
        let mut scratch = EvalScratch::new(&compiled, x.len());
        compiled.eval_components(&mut scratch, x, compiled.initial_phi())
    }

    /// Start configuring a fit of this model to `(x, y)` data.
    pub fn fit<'a>(&self, params: &'a Parameters, x: &'a [X], y: &'a [f64]) -> FitBuilder<'a, X> {
        FitBuilder::new(self.clone(), params, x, y)
    }
}

fn collect_leaves<X: Copy + Send + Sync + 'static>(
    node: &ExprNode<X>,
    out: &mut Vec<Arc<dyn Component<X>>>,
) {
    match node {
        ExprNode::Leaf(c) => out.push(Arc::clone(c)),
        ExprNode::Neg(inner) => collect_leaves(inner, out),
        ExprNode::Binary { lhs, rhs, .. } => {
            collect_leaves(lhs, out);
            collect_leaves(rhs, out);
        }
    }
}

// ===========================================================================
// Algebraic Operators on Model<X>
// ===========================================================================

impl<X: Copy + Send + Sync + 'static> Neg for Model<X> {
    type Output = Self;
    fn neg(self) -> Self::Output {
        Self {
            root: Arc::new(ExprNode::Neg(self.root)),
        }
    }
}

impl<X: Copy + Send + Sync + 'static, R: Into<Self>> Add<R> for Model<X> {
    type Output = Self;
    fn add(self, rhs: R) -> Self::Output {
        Self {
            root: Arc::new(ExprNode::Binary {
                op: BinaryOp::Add,
                lhs: self.root,
                rhs: rhs.into().root,
            }),
        }
    }
}

impl<X: Copy + Send + Sync + 'static, R: Into<Self>> AddAssign<R> for Model<X> {
    fn add_assign(&mut self, rhs: R) {
        self.root = Arc::new(ExprNode::Binary {
            op: BinaryOp::Add,
            lhs: Arc::clone(&self.root),
            rhs: rhs.into().root,
        });
    }
}

impl<X: Copy + Send + Sync + 'static, R: Into<Self>> Sub<R> for Model<X> {
    type Output = Self;
    fn sub(self, rhs: R) -> Self::Output {
        Self {
            root: Arc::new(ExprNode::Binary {
                op: BinaryOp::Sub,
                lhs: self.root,
                rhs: rhs.into().root,
            }),
        }
    }
}

impl<X: Copy + Send + Sync + 'static, R: Into<Self>> SubAssign<R> for Model<X> {
    fn sub_assign(&mut self, rhs: R) {
        self.root = Arc::new(ExprNode::Binary {
            op: BinaryOp::Sub,
            lhs: Arc::clone(&self.root),
            rhs: rhs.into().root,
        });
    }
}

impl<X: Copy + Send + Sync + 'static, R: Into<Self>> Mul<R> for Model<X> {
    type Output = Self;
    fn mul(self, rhs: R) -> Self::Output {
        Self {
            root: Arc::new(ExprNode::Binary {
                op: BinaryOp::Mul,
                lhs: self.root,
                rhs: rhs.into().root,
            }),
        }
    }
}

impl<X: Copy + Send + Sync + 'static, R: Into<Self>> Div<R> for Model<X> {
    type Output = Self;
    fn div(self, rhs: R) -> Self::Output {
        Self {
            root: Arc::new(ExprNode::Binary {
                op: BinaryOp::Div,
                lhs: self.root,
                rhs: rhs.into().root,
            }),
        }
    }
}

struct ZeroLeaf<X>(std::marker::PhantomData<fn(X)>);

impl<X> std::fmt::Debug for ZeroLeaf<X> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ZeroLeaf")
    }
}

impl<X: Copy + Send + Sync + 'static> Component<X> for ZeroLeaf<X> {
    fn prefix(&self) -> &str {
        ""
    }
    fn kind_name(&self) -> &'static str {
        "Zero"
    }
    fn param_specs(&self) -> &[ParamSpec] {
        &[]
    }
    fn eval_into(&self, _x: &[X], _local_params: &[f64], out: &mut [f64]) {
        out.fill(0.0);
    }
    fn eval_and_jacobian_into(
        &self,
        _x: &[X],
        _local_params: &[f64],
        out: &mut [f64],
        _jac_col_major: &mut [f64],
    ) -> bool {
        out.fill(0.0);
        true
    }
    fn eval_jet2_into(&self, _x: &[X], _local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        out.fill(Jet2::constant(0.0));
        true
    }
}

impl<X: Copy + Send + Sync + 'static> std::iter::Sum for Model<X> {
    fn sum<I: Iterator<Item = Self>>(mut iter: I) -> Self {
        let Some(mut acc) = iter.next() else {
            return Self::leaf(ZeroLeaf(std::marker::PhantomData));
        };
        for item in iter {
            acc += item;
        }
        acc
    }
}

/// Macro that implements `Into<Model<X>>` and `Add` / `Sub` / `Mul` / `Div` / `Neg`
/// directly on a concrete [`Component`] type so users can write `a + b + c`
/// without wrapping in `Model::leaf(...)`.
#[macro_export]
macro_rules! impl_model_ops {
    ($ty:ty $(, $x:ty)?) => {
        $crate::impl_model_ops!(@inner $ty, $crate::impl_model_ops!(@default_x $($x)?));
    };
    (@default_x) => { f64 };
    (@default_x $x:ty) => { $x };
    (@inner $ty:ty, $x:ty) => {
        impl From<$ty> for $crate::expr::Model<$x> {
            fn from(c: $ty) -> Self {
                Self::leaf(c)
            }
        }
        impl std::ops::Neg for $ty {
            type Output = $crate::expr::Model<$x>;
            fn neg(self) -> Self::Output {
                -$crate::expr::Model::<$x>::from(self)
            }
        }
        impl<R: Into<$crate::expr::Model<$x>>> std::ops::Add<R> for $ty {
            type Output = $crate::expr::Model<$x>;
            fn add(self, rhs: R) -> Self::Output {
                $crate::expr::Model::<$x>::from(self) + rhs.into()
            }
        }
        impl<R: Into<$crate::expr::Model<$x>>> std::ops::Sub<R> for $ty {
            type Output = $crate::expr::Model<$x>;
            fn sub(self, rhs: R) -> Self::Output {
                $crate::expr::Model::<$x>::from(self) - rhs.into()
            }
        }
        impl<R: Into<$crate::expr::Model<$x>>> std::ops::Mul<R> for $ty {
            type Output = $crate::expr::Model<$x>;
            fn mul(self, rhs: R) -> Self::Output {
                $crate::expr::Model::<$x>::from(self) * rhs.into()
            }
        }
        impl<R: Into<$crate::expr::Model<$x>>> std::ops::Div<R> for $ty {
            type Output = $crate::expr::Model<$x>;
            fn div(self, rhs: R) -> Self::Output {
                $crate::expr::Model::<$x>::from(self) / rhs.into()
            }
        }
    };
}
