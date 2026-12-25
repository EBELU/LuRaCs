//! Reusable `egui` and `rsplot` widgets: plots, legends, ROI overlays, menus, tables, modals, and async file pickers.

pub mod craft;
mod file_dialog;
pub mod form_grid;
pub mod icons;
pub mod menu_bar;
pub mod modals;
mod plot_bounds;
mod plot_export;
mod plot_legend;
mod plot_lines;
pub mod roi_view;
pub mod spectrum_bkg_options;
pub mod spectrum_plot;
pub mod table_sort;

pub use craft::{CraftSelect, IconButton, NumberField};
pub use file_dialog::{
    FileDialog, PendingFileSlot, build_export_library_dialog, build_import_library_dialog,
    build_pick_file_dialog, build_pick_files_dialog,
};
pub use form_grid::{MISSING_VALUE, data_table, form_grid, select_all_checkbox};
pub use icons::{
    IconId, LUCIDE_FONT_FAMILY, LucideIcon, icon_rect_in, lucide_font_data, paint_icon,
    paint_lucide_icon,
};
pub use menu_bar::{
    MenuAction, MenuBarSpectrumFlags, MenuBarViewFlags, MenuBarViewState, MenuFileDialog,
    MenuFileResult, build_craft_menu_bar, draw_menu_items, draw_menus,
};
pub use modals::*;
pub use plot_bounds::{
    Y_LIMIT_PADDING_FRACTION, apply_default_y_margins, apply_histogram_y_margins,
    padded_histogram_y_bounds, padded_histogram_y_bounds_from_iter, padded_y_bounds,
    padded_y_bounds_from_iter,
};
pub use plot_export::{show_plot_1d, show_plot_1d_with_mode};
pub use plot_legend::{LegendEntry, draw_plot_legend};
pub use plot_lines::{VLine, add_vline};
pub use roi_view::{draw_rois, should_suppress_plot_pan};
pub use spectrum_bkg_options::{BkgOverlayOptions, BkgScaleMode, CachedBkgEval};
pub use spectrum_plot::*;
