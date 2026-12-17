//! Reusable `egui` and `rsplot` widgets: plots, legends, ROI overlays, menus, tables, modals, and async file pickers.

mod file_dialog;
pub mod form_grid;
pub mod menu_bar;
pub mod modals;
mod plot_bounds;
mod plot_legend;
mod plot_lines;
pub mod roi_view;
pub mod spectrum_plot;
pub mod table_sort;

pub use file_dialog::{
    PendingFileSlot, build_export_library_dialog, build_import_library_dialog,
    build_pick_files_dialog, pick_file,
};
pub use form_grid::{MISSING_VALUE, data_table, form_grid, select_all_checkbox};
pub use menu_bar::{
    MenuAction, MenuBarViewState, MenuFileDialog, MenuFileResult, draw_menu_items,
    draw_menu_items_compact, draw_menus,
};
pub use modals::*;
pub use plot_bounds::{
    Y_LIMIT_PADDING_FRACTION, apply_default_y_margins, apply_histogram_y_margins,
    padded_histogram_y_bounds, padded_histogram_y_bounds_from_iter, padded_y_bounds,
    padded_y_bounds_from_iter,
};
pub use plot_legend::{LegendEntry, draw_plot_legend};
pub use plot_lines::{VLine, add_vline};
pub use roi_view::draw_rois;
#[allow(unused_imports)]
pub use spectrum_plot::*;
