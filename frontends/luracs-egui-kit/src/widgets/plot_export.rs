//! Shared `rsplot::Plot1D` rendering helper providing consistent M1 panning (no box-zoom)
//! and right-click export to PNG, SVG, and CSV for any 1D plot in the desktop UI.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui;
use rsplot::{ItemHandle, Plot1D, PlotInteractionMode, PlotResponse, SaveFormat};

use super::file_dialog::{FileDialog, PendingFileSlot};

const DEFAULT_EXPORT_DPI: u32 = 96;
const MIN_EXPORT_HEIGHT_PX: u32 = 500;
const MIN_EXPORT_WIDTH_PX: u32 = 800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlotExportKind {
    Csv(Option<ItemHandle>),
    Png,
    Svg,
}

type ExportAnswer = (PlotExportKind, Option<PathBuf>);

thread_local! {
    static EXPORT_SLOTS: RefCell<HashMap<egui::Id, PendingFileSlot<ExportAnswer>>> =
        RefCell::new(HashMap::new());
}

/// Renders a retained `rsplot::Plot1D` in M1-pan mode (no box-zoom) with built-in
/// right-click export actions (`Export Image (PNG)…`, `Export Image (SVG)…`,
/// and `Export Data (CSV)…`).
pub fn show_plot_1d(ui: &mut egui::Ui, plot: &mut Plot1D) -> PlotResponse {
    show_plot_1d_with_mode(ui, plot, PlotInteractionMode::Pan)
}

/// Renders a retained `rsplot::Plot1D` with an explicit [`PlotInteractionMode`] and
/// right-click export actions (`PNG`, `SVG`, `CSV`).
pub fn show_plot_1d_with_mode(
    ui: &mut egui::Ui,
    plot: &mut Plot1D,
    mode: PlotInteractionMode,
) -> PlotResponse {
    plot.set_interaction_mode(mode);

    let curves = collect_exportable_curves(plot);
    let slot_id = ui.scope_id().with("luracs_plot_export");
    let ctx = ui.ctx().clone();

    let mut requested: Option<PlotExportKind> = None;
    let response = plot.show_with_context_menu(ui, |menu_ui| {
        render_export_menu_items(menu_ui, &curves, &mut requested);
    });

    if let Some(kind) = requested {
        open_export_dialog(slot_id, &ctx, kind);
    }

    if let Some((kind, Some(path))) = poll_export_answer(slot_id) {
        let size_px = export_size_px(response.response.rect.size(), ctx.pixels_per_point());
        execute_plot_export(plot, kind, &path, size_px);
    }

    response
}

fn collect_exportable_curves(plot: &Plot1D) -> Vec<(ItemHandle, String)> {
    plot.get_all_curves()
        .into_iter()
        .enumerate()
        .map(|(idx, handle)| {
            let label = plot
                .item_legend(handle)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map_or_else(
                    || format!("Curve {}", idx.saturating_add(1)),
                    ToOwned::to_owned,
                );
            (handle, label)
        })
        .collect()
}

fn render_export_menu_items(
    menu_ui: &mut egui::Ui,
    curves: &[(ItemHandle, String)],
    requested: &mut Option<PlotExportKind>,
) {
    menu_ui.separator();

    if menu_ui.button("Export Image (PNG)…").clicked() {
        *requested = Some(PlotExportKind::Png);
        menu_ui.close();
    }
    if menu_ui.button("Export Image (SVG)…").clicked() {
        *requested = Some(PlotExportKind::Svg);
        menu_ui.close();
    }

    match curves {
        [] => {}
        [(handle, _)] => {
            if menu_ui.button("Export Data (CSV)…").clicked() {
                *requested = Some(PlotExportKind::Csv(Some(*handle)));
                menu_ui.close();
            }
        }
        many => {
            menu_ui.menu_button("Export Data (CSV)…", |sub_ui| {
                for (handle, label) in many {
                    if sub_ui.button(label.as_str()).clicked() {
                        *requested = Some(PlotExportKind::Csv(Some(*handle)));
                        sub_ui.close();
                    }
                }
            });
        }
    }
}

fn build_plot_export_dialog(kind: PlotExportKind) -> FileDialog {
    match kind {
        PlotExportKind::Png => FileDialog::save()
            .title("Export Plot Image (PNG)")
            .file_name("plot.png")
            .filter("PNG Image", &["png"]),
        PlotExportKind::Svg => FileDialog::save()
            .title("Export Plot Image (SVG)")
            .file_name("plot.svg")
            .filter("SVG Image", &["svg"]),
        PlotExportKind::Csv(_) => FileDialog::save()
            .title("Export Plot Data (CSV)")
            .file_name("plot.csv")
            .filter("CSV Data", &["csv"]),
    }
}

fn open_export_dialog(slot_id: egui::Id, ctx: &egui::Context, kind: PlotExportKind) {
    let dialog = build_plot_export_dialog(kind);
    EXPORT_SLOTS.with(|slots| {
        let mut map = slots.borrow_mut();
        let slot = map.entry(slot_id).or_default();
        slot.ask_save(ctx, dialog, move |path| (kind, path));
    });
}

fn poll_export_answer(slot_id: egui::Id) -> Option<ExportAnswer> {
    EXPORT_SLOTS.with(|slots| {
        let mut map = slots.borrow_mut();
        let answer = map
            .get_mut(&slot_id)
            .and_then(PendingFileSlot::take_ready);
        if answer.is_some()
            && map
                .get(&slot_id)
                .is_some_and(|slot| !slot.is_pending())
        {
            map.remove(&slot_id);
        }
        answer
    })
}

fn ensure_extension(path: &Path, expected_ext: &str) -> PathBuf {
    let has_expected = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(expected_ext));
    if has_expected {
        path.to_path_buf()
    } else {
        path.with_extension(expected_ext)
    }
}

fn export_size_px(logical_size: egui::Vec2, pixels_per_point: f32) -> (u32, u32) {
    let scale = if pixels_per_point.is_finite() && pixels_per_point > 0.0_f32 {
        pixels_per_point
    } else {
        1.0_f32
    };
    let width = positive_f32_to_u32(logical_size.x * scale).max(MIN_EXPORT_WIDTH_PX);
    let height = positive_f32_to_u32(logical_size.y * scale).max(MIN_EXPORT_HEIGHT_PX);
    (width, height)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Input is explicitly clamped to [0.0, u32::MAX as f32] before rounding and conversion"
)]
fn positive_f32_to_u32(value: f32) -> u32 {
    if !value.is_finite() || value <= 0.0_f32 {
        return 0;
    }
    value.round().clamp(0.0_f32, 16_384.0_f32) as u32
}

fn export_plot_image(
    plot: &Plot1D,
    raw_path: &Path,
    ext: &str,
    format: SaveFormat,
    size_px: (u32, u32),
) {
    let path = ensure_extension(raw_path, ext);
    match plot.save_graph_with_format(&path, size_px, format, DEFAULT_EXPORT_DPI) {
        Ok(()) => tracing::info!(path = %path.display(), ext, "Exported plot image"),
        Err(err) => {
            tracing::warn!(path = %path.display(), ext, error = %err, "Failed to export plot image");
        }
    }
}

fn export_plot_csv(
    plot: &mut Plot1D,
    handle_opt: Option<ItemHandle>,
    raw_path: &Path,
    size_px: (u32, u32),
) {
    let path = ensure_extension(raw_path, "csv");
    let prev_active = handle_opt.map(|_| plot.active_curve());
    if handle_opt.is_some() {
        let _ = plot.set_active_curve(handle_opt);
    }
    let result = plot.save_to_path(&path, size_px);
    if let Some(prev) = prev_active {
        let _ = plot.set_active_curve(prev);
    }
    log_csv_export_result(&path, &result);
}

fn log_csv_export_result(path: &Path, result: &Result<bool, rsplot::SaveError>) {
    match result {
        Ok(true) => tracing::info!(path = %path.display(), "Exported plot CSV"),
        Ok(false) => {
            tracing::warn!(path = %path.display(), "No curve data available to export as CSV");
        }
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "Failed to export plot CSV");
        }
    }
}

fn execute_plot_export(
    plot: &mut Plot1D,
    kind: PlotExportKind,
    raw_path: &Path,
    size_px: (u32, u32),
) {
    match kind {
        PlotExportKind::Png => export_plot_image(plot, raw_path, "png", SaveFormat::Png, size_px),
        PlotExportKind::Svg => export_plot_image(plot, raw_path, "svg", SaveFormat::Svg, size_px),
        PlotExportKind::Csv(handle_opt) => export_plot_csv(plot, handle_opt, raw_path, size_px),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_size_px_enforces_minimum_and_scales_by_dpi() {
        assert_eq!(
            export_size_px(egui::vec2(0.0, 0.0), 1.0),
            (MIN_EXPORT_WIDTH_PX, MIN_EXPORT_HEIGHT_PX)
        );
        assert_eq!(export_size_px(egui::vec2(600.0, 400.0), 2.0), (1200, 800));
        assert_eq!(
            export_size_px(egui::vec2(500.0, 300.0), f32::NAN),
            (MIN_EXPORT_WIDTH_PX, MIN_EXPORT_HEIGHT_PX)
        );
    }

    #[test]
    fn ensure_extension_appends_when_missing_and_preserves_case_insensitive_match() {
        assert_eq!(
            ensure_extension(Path::new("/tmp/spectrum"), "csv"),
            PathBuf::from("/tmp/spectrum.csv")
        );
        assert_eq!(
            ensure_extension(Path::new("/tmp/spectrum.CSV"), "csv"),
            PathBuf::from("/tmp/spectrum.CSV")
        );
        assert_eq!(
            ensure_extension(Path::new("/tmp/plot.out"), "png"),
            PathBuf::from("/tmp/plot.png")
        );
    }

    #[test]
    fn dialog_builders_succeed_for_all_export_kinds() {
        let show_fn: fn(&mut egui::Ui, &mut Plot1D) -> PlotResponse = show_plot_1d;
        let _ = std::hint::black_box(show_fn);
        drop(build_plot_export_dialog(PlotExportKind::Png));
        drop(build_plot_export_dialog(PlotExportKind::Svg));
        drop(build_plot_export_dialog(PlotExportKind::Csv(None)));
    }
}
