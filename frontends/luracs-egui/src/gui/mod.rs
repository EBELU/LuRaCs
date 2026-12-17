//! UI modules for the `LuRaCs` Craft workbench, screens, tabs, widgets, and dialogs.

pub mod chrome;
mod events;
pub mod layout;
pub mod screens;
pub mod tabs;
pub mod widgets;
pub mod windows;
pub mod workbench;

pub use events::*;
pub use screens::*;
pub use tabs::*;
pub use widgets::*;
pub use windows::*;

// Re-export submodules that are referenced by path from app/gui/tests.
pub use widgets::{menu_bar, modals, spectrum_plot};
