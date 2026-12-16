//! Application theming, color palettes, and serde color adapters.

pub mod color_rotator;
mod manager;
pub mod serde_color;

pub use color_rotator::{ColorRotator, ColorScheme};
pub use manager::*;
