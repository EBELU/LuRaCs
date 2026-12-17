#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]

//! Craft UI component kit, crisp vector icons, and native [`DockWorkspace`] for `LuRaCs`.
//!
//! This crate provides reusable, token-driven `egui` workbench primitives built on
//! [`craft_theme`] via [`theme`]:
//! - [`dock`]: binary split-tree docking engine ([`DockWorkspace`], [`DockNode`], [`DockArea`],
//!   [`DockTabViewer`]) with 5-zone drop overlays ([`DropZone`], [`drop_zone_for_point`]),
//!   tear-off floating panes ([`FloatingGroup`]), and collapsible side flyouts.
//! - [`bars`]: chrome bars ([`Bar`], [`BarKind`]), [`StatusPill`], and [`StatusReadout`].
//! - [`controls`]: form controls ([`NumberField`], [`CraftSlider`], [`CraftSelect`]).
//! - [`dialog`]: modal floating dialog ([`CraftDialog`], [`CraftDialogOutput`]).
//! - [`icons`]: DPI-independent vector icons ([`IconId`], [`paint_icon`]).
//! - [`rail`]: vertical chrome tool rail ([`ToolRail`], [`RailItem`]).
//! - [`sections`]: collapsible inspector sections ([`Section`], [`SectionStack`]).
//! - [`tabs`]: custom-painted flat tab strips ([`TabStrip`], [`TabItem`], [`GripMarks`]).
//! - [`widgets`]: core widgets ([`IconButton`], [`Segmented`], [`Badge`], [`Divider`]).
//!
//! # Quickstart
//!
//! ```
//! use luracs_ui_kit::{DockWorkspace, DropZone};
//!
//! let mut workspace = DockWorkspace::new_leaf(vec!["Spectrum"]);
//! let main_leaf = workspace.first_leaf_id().unwrap();
//! let _side = workspace.split_leaf(main_leaf, DropZone::Right, 0.72, vec!["Inspector", "Log"]);
//!
//! assert_eq!(workspace.iter_tabs().len(), 3);
//! assert!(workspace.is_panel_open(&"Inspector"));
//! ```

pub mod bars;
pub mod controls;
pub mod dialog;
pub mod dock;
pub mod icons;
pub mod rail;
pub mod sections;
pub mod tabs;
pub mod theme;

#[cfg(test)]
mod tests;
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
