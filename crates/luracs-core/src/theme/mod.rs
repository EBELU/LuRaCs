//! Application theming, color palettes, and color serialization helpers.
//!
//! Exposes [`ThemeManager`], [`ThemeRegistry`], built-in [`ThemeDefinition`]
//! presets, [`ColorRotator`], and `serde` color adapters in [`serde_color`].

pub mod color_rotator;
mod manager;
pub mod serde_color;

pub use color_rotator::{ColorRotator, ColorScheme};
pub use manager::*;
