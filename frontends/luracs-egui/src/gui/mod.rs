//! GUI building blocks: chrome, layout, screens, bottom tabs, reusable widgets, and floating windows.

pub mod chrome;
mod events;
pub mod layout;
pub mod screens;
pub mod tabs;
pub mod widgets;
pub mod windows;

pub use events::*;
pub use screens::*;
pub use tabs::*;
pub use widgets::*;
pub use windows::*;

// Re-export submodules referenced by path from `app`, `gui`, and tests.
pub use widgets::{menu_bar, modals, spectrum_plot};
