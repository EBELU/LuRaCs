//! Linear baseline component: $f(x) = m \cdot x + b$.

use crate::autodiff::Jet2;
use crate::component::{Component, ParamLinearity, ParamSpec};
use crate::impl_model_ops;
use crate::params::{ParamId, Parameters};

const SPECS: [ParamSpec; 2] = [
    ParamSpec::new("slope", 0.0, ParamLinearity::Linear),
    ParamSpec::new("intercept", 0.0, ParamLinearity::Linear),
];

/// 1D linear component $f(x) = \text{slope} \cdot x + \text{intercept}$.
#[derive(Debug, Clone)]
pub struct Linear {
    prefix: String,
}

impl Linear {
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    pub fn slope(&self) -> ParamId {
        self.param_id("slope")
    }

    pub fn intercept(&self) -> ParamId {
        self.param_id("intercept")
    }
}

impl Component<f64> for Linear {
    fn prefix(&self) -> &str {
        &self.prefix
    }

    fn kind_name(&self) -> &'static str {
        "Linear"
    }

    fn param_specs(&self) -> &[ParamSpec] {
        &SPECS
    }

    fn guess(&self, x: &[f64], y: &[f64], params: &mut Parameters) {
        let n = x.len();
        if n < 2 || n != y.len() {
            return;
        }
        let nf = n as f64;
        let x_mean = x.iter().sum::<f64>() / nf;
        let y_mean = y.iter().sum::<f64>() / nf;
        let (mut num, mut den) = (0.0_f64, 0.0_f64);
        for (&xi, &yi) in x.iter().zip(y.iter()) {
            let dx = xi - x_mean;
            num = dx.mul_add(yi - y_mean, num);
            den = dx.mul_add(dx, den);
        }
        let slope = if den > 0.0 { num / den } else { 0.0 };
        let intercept = slope.mul_add(-x_mean, y_mean);
        drop(params.set(self.slope(), slope));
        drop(params.set(self.intercept(), intercept));
    }

    fn eval_into(&self, x: &[f64], local_params: &[f64], out: &mut [f64]) {
        let m = local_params[0];
        let b = local_params[1];
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = m.mul_add(xi, b);
        }
    }

    fn eval_and_jacobian_into(
        &self,
        x: &[f64],
        local_params: &[f64],
        out: &mut [f64],
        jac_col_major: &mut [f64],
    ) -> bool {
        let n = x.len();
        let m = local_params[0];
        let b = local_params[1];
        let (col_m, col_b) = jac_col_major.split_at_mut(n);
        for i in 0..n {
            out[i] = m.mul_add(x[i], b);
            col_m[i] = x[i];
            col_b[i] = 1.0;
        }
        true
    }

    fn eval_jet2_into(&self, x: &[f64], local_jets: &[Jet2], out: &mut [Jet2]) -> bool {
        let m = local_jets[0];
        let b = local_jets[1];
        for (&xi, oi) in x.iter().zip(out.iter_mut()) {
            *oi = m * Jet2::constant(xi) + b;
        }
        true
    }
}

impl_model_ops!(Linear);
