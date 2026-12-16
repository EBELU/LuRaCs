//! Iterative spectrum deconvolution and sparse detector response matrices.
//!
//! Provides a compressed sparse row matrix ([`csr::CsrMatrix`]), multiplicative
//! Maximum-Likelihood Expectation-Maximization ([`ml_em::ml_em`]), Gaussian
//! point-spread Richardson–Lucy deconvolution ([`richardson_lucy::richardson_lucy`]),
//! and energy-interpolated response-matrix construction ([`process_matrix::process_matrix`]).

pub mod csr;
pub mod ml_em;
pub mod process_matrix;
pub mod richardson_lucy;

#[allow(unused_imports)]
pub use csr::*;
pub use ml_em::*;
pub use process_matrix::*;
pub use richardson_lucy::*;
