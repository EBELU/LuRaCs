mod events;
pub mod screens;
pub mod tabs;
pub mod widgets;
pub mod windows;

pub use events::{GuiEvent, GuiEventQueue};
pub use screens::*;
pub use tabs::*;
pub use widgets::*;
pub use windows::*;

// Re-export submodules that are referenced by path from app/gui/tests.
pub use screens::plot_screen;
pub use widgets::{menu_bar, modals, spectrum_plot};
