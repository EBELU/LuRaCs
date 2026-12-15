//! Native Craft docking engine (`DockWorkspace`, `DockNode`, `DockArea`, `DockTabViewer`).
//!
//! Zero external `egui_dock` dependency: provides a clean, serde-serializable binary split tree
//! with custom-painted Craft tab strips, 1 px hairline splitters, 5-zone drag-to-dock overlays,
//! tear-off floating windows, and locked SI Mode.

pub mod area;
pub mod drop;
mod floating;
mod flyout;
mod overlay;
pub mod workspace;

pub use area::{COLLAPSED_STRIP_WIDTH, DockArea, DockTabViewer};
pub use drop::{
    DropZone, SplitAxis, compass_cells, drop_preview_rect, drop_zone_for_point, paint_drop_overlay,
};
pub use workspace::{
    DEFAULT_FLYOUT_WIDTH, DockNode, DockWorkspace, FloatingGroup, LeafId, MAX_FLYOUT_WIDTH,
    MAX_SPLIT_FRACTION, MIN_FLYOUT_WIDTH, MIN_SPLIT_FRACTION,
};
