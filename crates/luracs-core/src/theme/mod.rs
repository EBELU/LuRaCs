//! Application theming, color palettes, and color serialization helpers.
//!
//! Backed by [`craft_theme`] and [`craft_theme_store`]. Exposes [`ThemeManager`],
//! [`ThemeRegistry`], built-in [`craft_theme::ThemeDef`] presets, [`ColorRotator`],
//! [`ResolvedPlotColors`], and `serde` color adapters in [`serde_color`].

pub mod color_rotator;
mod manager;
pub mod serde_color;

pub use color_rotator::{ColorRotator, ColorScheme};
pub use craft_theme;
pub use craft_theme_store;
pub use manager::*;
