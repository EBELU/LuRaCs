#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]

//! Craft UI component kit, crisp vector icons, and native `DockWorkspace` for LuRaCs.

pub mod bars;
pub mod controls;
pub mod dialog;
pub mod dock;
pub mod icons;
pub mod rail;
pub mod sections;
pub mod tabs;
pub mod widgets;

pub use bars::{Bar, BarKind, StatusPill, StatusReadout};
pub use controls::{CraftSelect, CraftSlider, NumberField};
pub use dialog::{CraftDialog, CraftDialogOutput};
pub use dock::{
    COLLAPSED_STRIP_WIDTH, DEFAULT_FLYOUT_WIDTH, DockArea, DockNode, DockTabViewer, DockWorkspace,
    DropZone, FloatingGroup, LeafId, MAX_FLYOUT_WIDTH, MAX_SPLIT_FRACTION, MIN_FLYOUT_WIDTH,
    MIN_SPLIT_FRACTION, SplitAxis, compass_cells, drop_zone_for_point,
};
pub use icons::{IconId, icon_rect_in, paint_icon};
pub use rail::{RailItem, RailOutput, ToolRail};
pub use sections::{Section, SectionResponse, SectionStack};
pub use tabs::{
    CollapseSide, GripMarks, TabContextAction, TabItem, TabStrip, TabStripOutput,
    compute_tab_insert_slot, paint_tab_insert_bar,
};
pub use widgets::{Badge, BadgeTone, Divider, DividerAxis, IconButton, Segmented};

#[cfg(test)]
mod tests;
