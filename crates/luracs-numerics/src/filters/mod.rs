//! One-dimensional digital filters for gamma-ray spectrum smoothing and differentiation.
//!
//! Includes Savitzky–Golay polynomial smoothing and derivative filters ([`savgol`]),
//! Gaussian smoothing ([`gaussian`]), sliding mean/median/convolution filters
//! ([`simple`]), and boundary padding helpers ([`edge`]).

pub mod edge;
pub mod error;
pub mod gaussian;
pub mod savgol;
pub mod simple;

#[allow(unused_imports)]
pub use edge::*;
#[allow(unused_imports)]
pub use error::*;
#[allow(unused_imports)]
pub use gaussian::*;
#[allow(unused_imports)]
pub use savgol::*;
#[allow(unused_imports)]
pub use simple::*;
