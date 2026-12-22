//! UI modules for the `LuRaCs` Craft workbench, screens, tabs, widgets, and dialogs.

pub mod windows;
pub mod workbench;

pub use luracs_egui_kit::chrome;
pub use luracs_egui_kit::events;
pub use luracs_egui_kit::layout;
pub use luracs_egui_kit::widgets;
pub use luracs_egui_screens as screens;
pub use luracs_egui_tabs as tabs;

pub use events::*;
pub use screens::*;
pub use tabs::*;
pub use widgets::*;
pub use windows::*;

// Re-export submodules that are referenced by path from app/gui/tests.
pub use widgets::{menu_bar, modals, spectrum_plot};
