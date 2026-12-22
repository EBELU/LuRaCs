//! Spectrum Info bottom tab listing loaded foreground and background spectra
//! with color pickers, visibility toggles, and management actions.

use craft_behavior::{ColumnKey, ColumnWidth, DisplayOrder, ItemSource};
use craft_color_ui::ui::{ColorPopover, PickedColor};
use craft_theme::{ControlSize, Variant};
use craft_ui_contract::contract::{
    Bind, CollectionEvent, ColumnAlign, ColumnEvent, ColumnSort, ColumnSpec, Props as _,
    SelectMode, Show as _, ShowCollection as _, ShowContainer as _,
};
use craft_ui_widgets::buttons::IconButton;
use craft_ui_widgets::choice::Swatch;
use craft_ui_widgets::display::Divider;
use craft_ui_widgets::list::ListRow;
use craft_ui_widgets::menu::{Menu, MenuItem};
use craft_ui_widgets::popover::Popover;
use craft_ui_widgets::table::{Table, sort_rows};
use eframe::egui::{self, Color32};
use luracs_egui_kit::theme_egui::{FromEguiColor as _, ToEguiColor as _, color32_to_srgba};
use luracs_egui_kit::widgets::IconId;
use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::table_sort::{SortDir, cmp_bool, cmp_opt_f64, cmp_str_ci};
use luracs_egui_kit::{FileDialog, PendingFileSlot};

use luracs_core::{RunManager, SpectrumManager};

const COL_ACTIONS: ColumnKey = ColumnKey::new("actions");
const COL_CALIBRATED: ColumnKey = ColumnKey::new("calibrated");
const COL_COLOR: ColumnKey = ColumnKey::new("color");
const COL_COUNTS: ColumnKey = ColumnKey::new("counts");
const COL_INSTRUMENT: ColumnKey = ColumnKey::new("instrument");
const COL_LIVE_TIME: ColumnKey = ColumnKey::new("live_time");
const COL_REAL_TIME: ColumnKey = ColumnKey::new("real_time");
const COL_SPECTRUM: ColumnKey = ColumnKey::new("spectrum");
const COL_TYPE: ColumnKey = ColumnKey::new("type");

/// Sortable table of loaded foreground and background spectra with per-row actions.
pub struct SpectrumInfoTab {
    export_slot: PendingFileSlot<(String, Option<std::path::PathBuf>)>,
    /// Outbound UI actions and core commands queued from row controls.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    open_color: Option<(SpectrumRowKey, PickedColor)>,
    open_menu: Option<SpectrumRowKey>,
    sort: ColumnSort,
}

impl std::fmt::Debug for SpectrumInfoTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpectrumInfoTab")
            .field("open_color", &self.open_color.as_ref().map(|(key, _)| key))
            .field("open_menu", &self.open_menu)
            .field("sort", &self.sort)
            .finish_non_exhaustive()
    }
}

impl SpectrumInfoTab {
    fn collect_sorted_rows(&self, spectrum_manager: &SpectrumManager) -> Vec<SpectrumInfoRow> {
        let mut names: Vec<&String> = spectrum_manager.spectrum_registry.keys().collect();
        names.sort();

        let mut rows: Vec<SpectrumInfoRow> = Vec::new();
        for name in names {
            let Some(spect) = spectrum_manager.spectrum_registry.get(name) else {
                continue;
            };
            let instrument = spect
                .instrument
                .as_ref()
                .map_or_else(|| MISSING_VALUE.to_owned(), |inst| inst.name.clone());
            if let Some(fg) = spect.foreground.as_ref() {
                rows.push(SpectrumInfoRow {
                    calibrated: spect.calibrated,
                    color: spect.color_foreground.to_egui(),
                    connection: spect.connection.clone(),
                    counts: fg.total_counts,
                    instrument: instrument.clone(),
                    key: SpectrumRowKey {
                        is_background: false,
                        name: name.clone(),
                    },
                    live_time: fg.live_time,
                    real_time: fg.real_time,
                    row_type: "Foreground",
                    show_in_plot: spect.show_in_plot,
                });
            }
            if let Some(bg) = spect.background.as_ref() {
                rows.push(SpectrumInfoRow {
                    calibrated: spect.calibrated,
                    color: spect.color_background.to_egui(),
                    connection: spect.connection.clone(),
                    counts: bg.total_counts,
                    instrument,
                    key: SpectrumRowKey {
                        is_background: true,
                        name: name.clone(),
                    },
                    live_time: bg.live_time,
                    real_time: bg.real_time,
                    row_type: "Background",
                    show_in_plot: spect.show_in_plot,
                });
            }
        }

        sort_rows(&mut rows, Some(&self.sort), compare_spectrum_rows);
        rows
    }

    fn dispatch_menu_action(&mut self, ui: &egui::Ui, action: MenuAction) {
        match action {
            MenuAction::None => {}
            MenuAction::ToggleVis(name, visible) => {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::SetSpectrumVisibility { name, visible });
            }
            MenuAction::ClearBackground(name) => {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::ClearSpectrumBackground { name });
            }
            MenuAction::Edit(name) => {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::OpenSpectrumEdit(name));
            }
            MenuAction::SaveToLibrary(name) => {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::SaveSpectrumToLibrary { name });
            }
            MenuAction::Export(name) => {
                let safe_name: String = name
                    .chars()
                    .map(|ch| {
                        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                            ch
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let dlg = FileDialog::save()
                    .filter("ANSI N42", &["n42", "xml"])
                    .filter("CSV", &["csv"])
                    .filter("Excel", &["xlsx"])
                    .file_name(format!("{safe_name}.n42"));
                self.export_slot
                    .ask_save(ui.ctx(), dlg, move |path| (name, path));
            }
            MenuAction::DisconnectDevice(name) => {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::DisconnectDevice {
                        name,
                        remove_spectrum: true,
                    });
            }
            MenuAction::RemoveSpectrum(name) => {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::RemoveSpectrum { name });
            }
        }
    }

    fn finish_export(&mut self, spectrum_manager: &SpectrumManager) {
        let Some((name, Some(path))) = self.export_slot.take_ready() else {
            return;
        };
        let Some(spec) = spectrum_manager.spectrum_registry.get(&name) else {
            tracing::warn!(spectrum = %name, "Export skipped: spectrum no longer loaded");
            return;
        };
        match write_spectrum_export(spec, &path) {
            Ok(()) => tracing::info!(spectrum = %name, path = %path.display(), "Exported spectrum"),
            Err(err) => {
                tracing::error!(spectrum = %name, path = %path.display(), %err, "Failed to export spectrum");
            }
        }
    }

    /// Creates a new spectrum info tab sorted by spectrum name ascending.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            export_slot: PendingFileSlot::new(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            open_color: None,
            open_menu: None,
            sort: ColumnSort::ascending(COL_SPECTRUM),
        }
    }

    /// Renders the sortable foreground/background spectrum metadata table.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        _run_manager: &RunManager,
    ) {
        self.finish_export(spectrum_manager);
        let rows = self.collect_sorted_rows(spectrum_manager);

        if rows.is_empty() {
            crate::render_empty_table(ui, "No spectra loaded.");
            return;
        }

        let clicked_menu_key: std::cell::RefCell<Option<SpectrumRowKey>> =
            std::cell::RefCell::new(None);
        let clicked_color_key: std::cell::RefCell<Option<SpectrumRowKey>> =
            std::cell::RefCell::new(None);
        let menu_anchors: std::cell::RefCell<Vec<(SpectrumRowKey, egui::Response)>> =
            std::cell::RefCell::new(Vec::new());
        let color_anchors: std::cell::RefCell<Vec<(SpectrumRowKey, egui::Response)>> =
            std::cell::RefCell::new(Vec::new());

        let source = SpectrumInfoSource(&rows);
        let out = Table::<SpectrumRowKey>::new("Spectrum Info", spectrum_info_columns())
            .select(SelectMode::None)
            .striped(true)
            .sort(Some(self.sort.clone()))
            .empty("No spectra loaded.")
            .show_items(ui, &source, &mut |_key, icx| {
                build_spectrum_info_row(
                    &rows,
                    icx,
                    &clicked_color_key,
                    &color_anchors,
                    &clicked_menu_key,
                    &menu_anchors,
                )
            });

        let clicked_menu = clicked_menu_key.into_inner();
        let clicked_color = clicked_color_key.into_inner();
        let m_anchors = menu_anchors.into_inner();
        let c_anchors = color_anchors.into_inner();

        for event in out.events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                self.sort = ColumnSort::new(key, descending);
            }
        }

        self.toggle_clicked_popovers(clicked_color, clicked_menu, &rows);

        if let Some((name, role, color)) = self.render_color_popover(ui, &rows, &c_anchors) {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetSpectrumColor {
                    name,
                    role: role.to_owned(),
                    color,
                });
        }
        let action = self.render_action_menu(ui, &rows, &m_anchors);
        self.dispatch_menu_action(ui, action);
    }

    fn render_action_menu(
        &mut self,
        ui: &mut egui::Ui,
        rows: &[SpectrumInfoRow],
        menu_anchors: &[(SpectrumRowKey, egui::Response)],
    ) -> MenuAction {
        let Some(active_key) = self.open_menu.clone() else {
            return MenuAction::None;
        };
        let (Some(row), Some((_, anchor))) = (
            rows.iter().find(|entry| entry.key == active_key),
            menu_anchors.iter().find(|(key, _)| *key == active_key),
        ) else {
            self.open_menu = None;
            return MenuAction::None;
        };

        let mut open = true;
        let mut action = MenuAction::None;
        Popover::new("Spectrum Actions", Bind::bound(&mut open))
            .opened_by(anchor)
            .show(ui, |popover_ui, _| {
                Menu::inline("Spectrum Actions").show(popover_ui, |menu_ui, _| {
                    action = render_row_menu_items(menu_ui, row);
                });
            });
        if !open || !matches!(action, MenuAction::None) {
            self.open_menu = None;
        }
        action
    }

    fn render_color_popover(
        &mut self,
        ui: &mut egui::Ui,
        rows: &[SpectrumInfoRow],
        color_anchors: &[(SpectrumRowKey, egui::Response)],
    ) -> Option<(String, &'static str, luracs_domain::Color)> {
        let (active_key, mut picked) = self.open_color.clone()?;
        let (Some(row), Some((_, anchor))) = (
            rows.iter().find(|entry| entry.key == active_key),
            color_anchors.iter().find(|(key, _)| *key == active_key),
        ) else {
            self.open_color = None;
            return None;
        };

        let mut open = true;
        let role = if row.key.is_background {
            "background"
        } else {
            "foreground"
        };
        let label = format!("{} {role} color", row.key.name);
        let out = ColorPopover::new(label, Bind::bound(&mut picked))
            .picker(|picker| picker.alpha(true))
            .anchor(anchor, Bind::bound(&mut open))
            .show(ui);

        let mut new_color = None;
        if !out.events.is_empty() {
            let [red, green, blue, alpha] = picked.color.to_rgba().0;
            let updated = luracs_domain::Color::from_rgba_unmultiplied(red, green, blue, alpha);
            if updated != row.color.to_domain() {
                new_color = Some((row.key.name.clone(), role, updated));
            }
        }
        self.open_color = open.then_some((active_key, picked));
        new_color
    }

    fn toggle_clicked_popovers(
        &mut self,
        clicked_color: Option<SpectrumRowKey>,
        clicked_menu: Option<SpectrumRowKey>,
        rows: &[SpectrumInfoRow],
    ) {
        if let Some(key) = clicked_color {
            self.open_color = if self
                .open_color
                .as_ref()
                .is_some_and(|(active, _)| active == &key)
            {
                None
            } else {
                rows.iter()
                    .find(|row| row.key == key)
                    .map(|row| (key, PickedColor::rgb(color32_to_srgba(row.color))))
            };
        }
        if let Some(key) = clicked_menu {
            self.open_menu = if self.open_menu.as_ref() == Some(&key) {
                None
            } else {
                Some(key)
            };
        }
    }
}

impl Default for SpectrumInfoTab {
    fn default() -> Self {
        Self::new()
    }
}

enum MenuAction {
    ClearBackground(String),
    DisconnectDevice(String),
    Edit(String),
    Export(String),
    None,
    RemoveSpectrum(String),
    SaveToLibrary(String),
    ToggleVis(String, bool),
}

struct SpectrumInfoRow {
    calibrated: bool,
    color: Color32,
    connection: Option<String>,
    counts: u64,
    instrument: String,
    key: SpectrumRowKey,
    live_time: f64,
    real_time: Option<f64>,
    row_type: &'static str,
    show_in_plot: bool,
}

struct SpectrumInfoSource<'slice>(&'slice [SpectrumInfoRow]);

impl DisplayOrder<SpectrumRowKey> for SpectrumInfoSource<'_> {
    fn index_of(&self, key: &SpectrumRowKey) -> Option<usize> {
        self.0.iter().position(|row| row.key == *key)
    }

    fn key(&self, at: usize) -> SpectrumRowKey {
        self.0.get(at).map_or_else(
            || SpectrumRowKey {
                is_background: false,
                name: String::new(),
            },
            |row| row.key.clone(),
        )
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|row| std::borrow::Cow::Borrowed(row.key.name.as_str()))
    }
}

impl ItemSource<SpectrumRowKey> for SpectrumInfoSource<'_> {}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SpectrumRowKey {
    is_background: bool,
    name: String,
}

fn build_spectrum_info_row<'row>(
    rows: &[SpectrumInfoRow],
    icx: &craft_ui_contract::contract::ItemCx<'_, 'row, SpectrumRowKey>,
    clicked_color_ref: &'row std::cell::RefCell<Option<SpectrumRowKey>>,
    color_anchors_ref: &'row std::cell::RefCell<Vec<(SpectrumRowKey, egui::Response)>>,
    clicked_menu_ref: &'row std::cell::RefCell<Option<SpectrumRowKey>>,
    menu_anchors_ref: &'row std::cell::RefCell<Vec<(SpectrumRowKey, egui::Response)>>,
) -> ListRow<'row> {
    let row_state = icx.row.clone();
    let Some(row) = rows.get(icx.at) else {
        return ListRow::new("").cells(icx.cells()).state(row_state);
    };
    let color_label = format!(
        "{} {} color",
        row.key.name,
        if row.key.is_background {
            "background"
        } else {
            "foreground"
        }
    );
    let row_key_color = row.key.clone();
    let row_key_menu = row.key.clone();
    ListRow::new(row.key.name.clone())
        .cells(icx.cells())
        .state(row_state)
        .cell(COL_TYPE, row.row_type)
        .cell(COL_COUNTS, format_large_u64(row.counts))
        .cell(COL_LIVE_TIME, format_hms(row.live_time))
        .cell(
            COL_REAL_TIME,
            row.real_time
                .map_or_else(|| MISSING_VALUE.to_owned(), format_hms),
        )
        .cell(
            COL_CALIBRATED,
            if row.calibrated { "True" } else { "False" },
        )
        .cell(COL_INSTRUMENT, row.instrument.clone())
        .cell_field(
            COL_COLOR,
            Swatch::new(color_label, color32_to_srgba(row.color)).size(ControlSize::Sm),
            move |swatch_out| {
                if swatch_out.clicked {
                    *clicked_color_ref.borrow_mut() = Some(row_key_color.clone());
                }
                color_anchors_ref
                    .borrow_mut()
                    .push((row_key_color, swatch_out.response));
            },
        )
        .cell_field(
            COL_ACTIONS,
            IconButton::new(IconId::MoreHorizontal.spec())
                .label("...")
                .variant(Variant::SECONDARY)
                .size(ControlSize::Sm),
            move |resp| {
                if resp.clicked() {
                    *clicked_menu_ref.borrow_mut() = Some(row_key_menu.clone());
                }
                menu_anchors_ref
                    .borrow_mut()
                    .push((row_key_menu, resp.response));
            },
        )
}

fn compare_spectrum_rows(
    lhs: &SpectrumInfoRow,
    rhs: &SpectrumInfoRow,
    col: &ColumnKey,
) -> std::cmp::Ordering {
    let ord = match col {
        key if *key == COL_SPECTRUM => cmp_str_ci(&lhs.key.name, &rhs.key.name, SortDir::Asc),
        key if *key == COL_TYPE => cmp_str_ci(lhs.row_type, rhs.row_type, SortDir::Asc),
        key if *key == COL_COUNTS => lhs.counts.cmp(&rhs.counts),
        key if *key == COL_LIVE_TIME => {
            cmp_opt_f64(Some(lhs.live_time), Some(rhs.live_time), SortDir::Asc)
        }
        key if *key == COL_REAL_TIME => cmp_opt_f64(lhs.real_time, rhs.real_time, SortDir::Asc),
        key if *key == COL_CALIBRATED => cmp_bool(lhs.calibrated, rhs.calibrated, SortDir::Asc),
        key if *key == COL_INSTRUMENT => cmp_str_ci(&lhs.instrument, &rhs.instrument, SortDir::Asc),
        _ => std::cmp::Ordering::Equal,
    };
    ord.then_with(|| lhs.key.name.cmp(&rhs.key.name))
        .then_with(|| lhs.key.is_background.cmp(&rhs.key.is_background))
}

fn f64_to_u32_clamped(val: f64) -> u32 {
    let clamped = val.round().clamp(0.0_f64, f64::from(u32::MAX));
    let mut out = 0_u32;
    for bit in (0_u8..32_u8).rev() {
        let candidate = out | (1_u32 << bit);
        if f64::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

fn format_hms(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0_f64 {
        return "00:00:00".to_owned();
    }
    let total = f64_to_u32_clamped(secs);
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let rem_secs = total % 60;
    format!("{hours:02}:{mins:02}:{rem_secs:02}")
}

fn format_large_u64(val: u64) -> String {
    let digits = val.to_string();
    let mut out = String::with_capacity(digits.len().saturating_add(digits.len() / 3));
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn render_row_menu_items(ui: &mut egui::Ui, row: &SpectrumInfoRow) -> MenuAction {
    if row.key.is_background {
        return if MenuItem::new("Remove Background").show(ui).ran {
            MenuAction::ClearBackground(row.key.name.clone())
        } else {
            MenuAction::None
        };
    }

    let vis_label = if row.show_in_plot { "Hide" } else { "Show" };
    if MenuItem::new(vis_label).show(ui).ran {
        return MenuAction::ToggleVis(row.key.name.clone(), !row.show_in_plot);
    }
    if MenuItem::new("Edit...").show(ui).ran {
        return MenuAction::Edit(row.key.name.clone());
    }
    if MenuItem::new("Save to Library").show(ui).ran {
        return MenuAction::SaveToLibrary(row.key.name.clone());
    }
    if MenuItem::new("Export...").show(ui).ran {
        return MenuAction::Export(row.key.name.clone());
    }
    Divider::horizontal().show(ui);
    if let Some(conn) = &row.connection
        && MenuItem::new("Disconnect && Remove").show(ui).ran
    {
        return MenuAction::DisconnectDevice(conn.clone());
    }
    if MenuItem::new("Remove Spectrum").show(ui).ran {
        return MenuAction::RemoveSpectrum(row.key.name.clone());
    }
    MenuAction::None
}

fn spectrum_info_columns() -> Vec<ColumnSpec> {
    vec![
        ColumnSpec::new(COL_SPECTRUM, "Spectrum", ColumnWidth::Content)
            .at_least(72.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_TYPE, "Type", ColumnWidth::Content)
            .at_least(56.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_COUNTS, "Counts", ColumnWidth::Content)
            .at_least(64.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_LIVE_TIME, "Live Time", ColumnWidth::Content)
            .at_least(72.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_REAL_TIME, "Real Time", ColumnWidth::Content)
            .at_least(72.0)
            .numeric()
            .align(ColumnAlign::Start)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_CALIBRATED, "Calibrated", ColumnWidth::Content)
            .at_least(72.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_INSTRUMENT, "Instrument", ColumnWidth::Content)
            .at_least(72.0)
            .sortable()
            .resizable(),
        ColumnSpec::new(COL_COLOR, "Color", ColumnWidth::Controls(1.85)),
        ColumnSpec::new(COL_ACTIONS, "", ColumnWidth::Controls(1.4)),
    ]
}

fn write_spectrum_export(
    spec: &luracs_domain::Spectrum,
    path: &std::path::Path,
) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|ext_os| ext_os.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("csv") => luracs_io::csv_export::spectrum(spec, path).map_err(|err| err.to_string()),
        Some("xlsx") => luracs_io::xlsx_export::spectrum(spec, path).map_err(|err| err.to_string()),
        _ => {
            let target: std::borrow::Cow<'_, std::path::Path> = if ext.is_none() {
                std::borrow::Cow::Owned(path.with_extension("n42"))
            } else {
                std::borrow::Cow::Borrowed(path)
            };
            luracs_io::write_n42_file(spec, &target).map_err(|err| err.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use luracs_clients::PollConfig;
    use luracs_core::ForegroundInput;
    use luracs_core::theme::ColorScheme;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;

    use super::*;

    #[test]
    fn spectrum_info_columns_are_resizable_content_and_left_aligned() {
        for col in spectrum_info_columns() {
            assert_eq!(
                col.align,
                ColumnAlign::Start,
                "column {:?} must be left-aligned",
                col.key
            );
            if col.resizable {
                assert!(
                    matches!(col.width, ColumnWidth::Content | ColumnWidth::Fill { .. }),
                    "resizable column {:?} must use Content or Fill width so Craft honors drag-resizing",
                    col.key
                );
            }
        }
    }

    #[test]
    fn spectrum_info_tab_and_formatters() {
        assert_eq!(format_hms(f64::NAN), "00:00:00");
        assert_eq!(format_hms(-5.0), "00:00:00");
        assert_eq!(format_hms(3665.0), "01:01:05");
        assert_eq!(format_large_u64(1_234_567), "1 234 567");

        let dir = std::env::temp_dir().join("luracs_test_spec_info_tab");
        let mut harness = build_spec_info_harness(&dir);
        harness.run();
        assert!(harness.query_by_label("No spectra loaded.").is_some());

        add_test_spectrum(&mut harness.state_mut().1);
        harness.run();
        assert!(harness.query_by_label("Foreground").is_some());
        assert!(harness.query_by_label("Background").is_some());
        assert!(harness.query_by_label("1 234").is_some());
        assert!(harness.query_by_label("01:01:05").is_some());

        verify_color_popover(&mut harness);
        verify_menu_actions(&mut harness);

        drop(std::fs::remove_dir_all(&dir));
    }

    fn add_test_spectrum(spectrum_mgr: &mut SpectrumManager) {
        spectrum_mgr
            .create_spectrum("SpecA", 4, Some("Conn1"), false)
            .unwrap();
        spectrum_mgr
            .set_foreground_spectrum(
                "SpecA",
                ForegroundInput::Raw(make_data(1234, 3665.0, Some(3_700.0_f64))),
            )
            .unwrap();
        spectrum_mgr
            .set_background_spectrum("SpecA", make_data(500, 60.0, None))
            .unwrap();
    }

    fn build_spec_info_harness(
        dir: &Path,
    ) -> Harness<'static, (SpectrumInfoTab, SpectrumManager, RunManager)> {
        drop(std::fs::remove_dir_all(dir));
        std::fs::create_dir_all(dir).unwrap();

        let run_mgr = RunManager::new(8, PollConfig::default()).unwrap();
        let spectrum_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.to_path_buf(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .build_ui_state(
                |ui, (tab, spec_mgr, r_mgr): &mut (SpectrumInfoTab, SpectrumManager, RunManager)| {
                    tab.render(ui, spec_mgr, r_mgr);
                    for ev in tab.gui_actions.drain() {
                        if let luracs_egui_kit::GuiAction::Command(cmd) = ev {
                            spec_mgr.handle_command(&cmd, false);
                        }
                    }
                },
                (SpectrumInfoTab::new(), spectrum_mgr, run_mgr),
            )
    }

    fn make_data(counts: u64, live_time: f64, real_time: Option<f64>) -> SpectrumData {
        SpectrumData {
            y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
            channels: 4,
            total_counts: counts,
            live_time,
            real_time,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        }
    }

    fn verify_color_popover(
        harness: &mut Harness<'static, (SpectrumInfoTab, SpectrumManager, RunManager)>,
    ) {
        harness.get_by_label("SpecA foreground color").click();
        harness.run();
        assert!(
            harness.state().0.open_color.is_some(),
            "foreground color popover should open on swatch click"
        );
        harness.get_by_label("Hex color").click();
        harness.run();
        harness.input_mut().events.push(egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        });
        harness
            .input_mut()
            .events
            .push(egui::Event::Text("22aa88".into()));
        harness.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert_eq!(
            harness
                .state()
                .1
                .spectrum_registry
                .get("SpecA")
                .map(|spec| spec.color_foreground),
            Some(luracs_domain::Color::from_rgb(0x22, 0xaa, 0x88)),
            "hex entry should update spectrum foreground color"
        );
        harness
            .get_by_role_and_label(egui::accesskit::Role::ColorWell, "SpecA foreground color")
            .click();
        harness.run();
        assert!(
            harness.state().0.open_color.is_none(),
            "clicking active spectrum swatch should close popover"
        );
    }

    fn verify_menu_actions(
        harness: &mut Harness<'static, (SpectrumInfoTab, SpectrumManager, RunManager)>,
    ) {
        harness.query_all_by_label("...").next().unwrap().click();
        harness.run();
        harness.get_by_label("Hide").click();
        harness.run();
        assert!(
            !harness
                .state()
                .1
                .spectrum_registry
                .get("SpecA")
                .is_some_and(|spec| spec.show_in_plot)
        );

        harness.query_all_by_label("...").next().unwrap().click();
        harness.run();
        harness.get_by_label("Show").click();
        harness.run();
        assert!(
            harness
                .state()
                .1
                .spectrum_registry
                .get("SpecA")
                .is_some_and(|spec| spec.show_in_plot)
        );

        harness.query_all_by_label("...").nth(1).unwrap().click();
        harness.run();
        harness.get_by_label("Remove Background").click();
        harness.run();
        assert!(
            harness
                .state()
                .1
                .spectrum_registry
                .get("SpecA")
                .is_some_and(|spec| spec.background.is_none())
        );

        harness.get_by_label("...").click();
        harness.run();
        harness.get_by_label("Disconnect & Remove").click();
        harness.run();

        harness.get_by_label("...").click();
        harness.run();
        harness.get_by_label("Remove Spectrum").click();
        harness.run();
        assert!(harness.state().1.spectrum_registry.is_empty());
    }
}
