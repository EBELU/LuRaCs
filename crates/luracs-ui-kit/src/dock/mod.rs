//! Native Craft docking engine (`DockWorkspace`, `DockNode`, `DockArea`, `DockTabViewer`).
//!
//! Zero external `egui_dock` dependency: provides a clean, serde-serializable binary split tree
//! with custom-painted Craft tab strips, 1 px hairline splitters, 5-zone drag-to-dock overlays,
//! tear-off floating windows, and locked SI Mode.

pub mod area;
pub mod drop;
pub mod workspace;

pub use area::{DockArea, DockTabViewer};
pub use drop::{
    DropZone, SplitAxis, compass_cells, drop_preview_rect, drop_zone_for_point, paint_drop_overlay,
};
pub use workspace::{
    DockNode, DockWorkspace, FloatingGroup, LeafId, MAX_SPLIT_FRACTION, MIN_SPLIT_FRACTION,
};
