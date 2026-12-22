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
use luracs_egui_kit::theme_egui::{FromEguiColor, ToEguiColor};
use luracs_egui_kit::widgets::IconId;
use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;
use luracs_egui_kit::widgets::table_sort::{SortDir, cmp_bool, cmp_opt_f64, cmp_str_ci};

use luracs_core::{RunManager, SpectrumManager};

const COL_SPECTRUM: ColumnKey = ColumnKey::new("spectrum");
const COL_TYPE: ColumnKey = ColumnKey::new("type");
const COL_COUNTS: ColumnKey = ColumnKey::new("counts");
const COL_LIVE_TIME: ColumnKey = ColumnKey::new("live_time");
const COL_REAL_TIME: ColumnKey = ColumnKey::new("real_time");
const COL_CALIBRATED: ColumnKey = ColumnKey::new("calibrated");
const COL_INSTRUMENT: ColumnKey = ColumnKey::new("instrument");
const COL_COLOR: ColumnKey = ColumnKey::new("color");
const COL_ACTIONS: ColumnKey = ColumnKey::new("actions");

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SpectrumRowKey {
    name: String,
    is_background: bool,
}

struct SpectrumInfoRow {
    key: SpectrumRowKey,
    row_type: &'static str,
    counts: u64,
    live_time: f64,
    real_time: Option<f64>,
    calibrated: bool,
    instrument: String,
    color: Color32,
    show_in_plot: bool,
    connection: Option<String>,
}

struct SpectrumInfoSource<'a>(&'a [SpectrumInfoRow]);

impl DisplayOrder<SpectrumRowKey> for SpectrumInfoSource<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> SpectrumRowKey {
        self.0[at].key.clone()
    }

    fn index_of(&self, key: &SpectrumRowKey) -> Option<usize> {
        self.0.iter().position(|row| row.key == *key)
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|row| std::borrow::Cow::Borrowed(row.key.name.as_str()))
    }
}

impl ItemSource<SpectrumRowKey> for SpectrumInfoSource<'_> {}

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

use luracs_egui_kit::theme_egui::color32_to_srgba;
use luracs_egui_kit::{FileDialog, PendingFileSlot};

/// Sortable table of loaded foreground and background spectra with per-row actions.
pub struct SpectrumInfoTab {
    sort: ColumnSort,
    open_menu: Option<SpectrumRowKey>,
    open_color: Option<(SpectrumRowKey, PickedColor)>,
    export_slot: PendingFileSlot<(String, Option<std::path::PathBuf>)>,
    /// Outbound UI actions and core commands queued from row controls.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
}

fn format_hms(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "00:00:00".to_string();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn format_large_u64(val: u64) -> String {
    let s = val.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

impl SpectrumInfoTab {
    /// Creates a new spectrum info tab sorted by spectrum name ascending.
    pub const fn new() -> Self {
        Self {
            sort: ColumnSort::ascending(COL_SPECTRUM),
            open_menu: None,
            open_color: None,
            export_slot: PendingFileSlot::new(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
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
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let res: Result<(), String> = match ext.as_deref() {
            Some("csv") => luracs_io::csv_export::spectrum(spec, &path).map_err(|e| e.to_string()),
            Some("xlsx") => {
                luracs_io::xlsx_export::spectrum(spec, &path).map_err(|e| e.to_string())
            }
            _ => {
                let target: std::borrow::Cow<'_, std::path::Path> = if ext.is_none() {
                    std::borrow::Cow::Owned(path.with_extension("n42"))
                } else {
                    std::borrow::Cow::Borrowed(&path)
                };
                luracs_io::write_n42_file(spec, &target).map_err(|e| e.to_string())
            }
        };
        match res {
            Ok(()) => tracing::info!(spectrum = %name, path = %path.display(), "Exported spectrum"),
            Err(err) => {
                tracing::error!(spectrum = %name, path = %path.display(), %err, "Failed to export spectrum");
            }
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
        let mut rows: Vec<SpectrumInfoRow> = Vec::new();
        for (name, spect) in &spectrum_manager.spectrum_registry {
            let instrument = spect
                .instrument
                .as_ref()
                .map_or_else(|| MISSING_VALUE.to_string(), |i| i.name.clone());
            if let Some(fg) = spect.foreground.as_ref() {
                rows.push(SpectrumInfoRow {
                    key: SpectrumRowKey {
                        name: name.clone(),
                        is_background: false,
                    },
                    row_type: "Foreground",
                    counts: fg.total_counts,
                    live_time: fg.live_time,
                    real_time: fg.real_time,
                    calibrated: spect.calibrated,
                    instrument: instrument.clone(),
                    color: spect.color_foreground.to_egui(),
                    show_in_plot: spect.show_in_plot,
                    connection: spect.connection.clone(),
                });
            }
            if let Some(bg) = spect.background.as_ref() {
                rows.push(SpectrumInfoRow {
                    key: SpectrumRowKey {
                        name: name.clone(),
                        is_background: true,
                    },
                    row_type: "Background",
                    counts: bg.total_counts,
                    live_time: bg.live_time,
                    real_time: bg.real_time,
                    calibrated: spect.calibrated,
                    instrument,
                    color: spect.color_background.to_egui(),
                    show_in_plot: spect.show_in_plot,
                    connection: spect.connection.clone(),
                });
            }
        }

        if rows.is_empty() {
            crate::render_empty_table(ui, "No spectra loaded.");
            return;
        }

        sort_rows(&mut rows, Some(&self.sort), |a, b, col| {
            let ord = match col {
                c if *c == COL_SPECTRUM => cmp_str_ci(&a.key.name, &b.key.name, SortDir::Asc),
                c if *c == COL_TYPE => cmp_str_ci(a.row_type, b.row_type, SortDir::Asc),
                c if *c == COL_COUNTS => a.counts.cmp(&b.counts),
                c if *c == COL_LIVE_TIME => {
                    cmp_opt_f64(Some(a.live_time), Some(b.live_time), SortDir::Asc)
                }
                c if *c == COL_REAL_TIME => cmp_opt_f64(a.real_time, b.real_time, SortDir::Asc),
                c if *c == COL_CALIBRATED => cmp_bool(a.calibrated, b.calibrated, SortDir::Asc),
                c if *c == COL_INSTRUMENT => cmp_str_ci(&a.instrument, &b.instrument, SortDir::Asc),
                _ => std::cmp::Ordering::Equal,
            };
            ord.then_with(|| a.key.name.cmp(&b.key.name))
                .then_with(|| a.key.is_background.cmp(&b.key.is_background))
        });

        let mut toggle_vis: Option<(String, bool)> = None;
        let mut remove_spec: Option<String> = None;
        let mut clear_bkg: Option<String> = None;
        let mut save_spec: Option<String> = None;
        let mut edit_spec: Option<String> = None;
        let mut export_spec: Option<String> = None;
        let mut disconnect_dev: Option<String> = None;
        let mut new_color: Option<(String, &'static str, luracs_domain::Color)> = None;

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
                let clicked_color_ref = &clicked_color_key;
                let color_anchors_ref = &color_anchors;
                let clicked_menu_ref = &clicked_menu_key;
                let menu_anchors_ref = &menu_anchors;
                ListRow::new(row.key.name.clone())
                    .cells(icx.cells())
                    .state(row_state)
                    .cell(COL_TYPE, row.row_type)
                    .cell(COL_COUNTS, format_large_u64(row.counts))
                    .cell(COL_LIVE_TIME, format_hms(row.live_time))
                    .cell(
                        COL_REAL_TIME,
                        row.real_time
                            .map_or_else(|| MISSING_VALUE.to_string(), format_hms),
                    )
                    .cell(
                        COL_CALIBRATED,
                        if row.calibrated { "True" } else { "False" },
                    )
                    .cell(COL_INSTRUMENT, row.instrument.clone())
                    .cell_field(
                        COL_COLOR,
                        Swatch::new(color_label, color32_to_srgba(row.color)).size(ControlSize::Sm),
                        move |out| {
                            if out.clicked {
                                *clicked_color_ref.borrow_mut() = Some(row_key_color.clone());
                            }
                            color_anchors_ref
                                .borrow_mut()
                                .push((row_key_color, out.response));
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
            });

        let clicked_menu_key = clicked_menu_key.into_inner();
        let clicked_color_key = clicked_color_key.into_inner();
        let menu_anchors = menu_anchors.into_inner();
        let color_anchors = color_anchors.into_inner();

        for event in out.events {
            if let CollectionEvent::Column(ColumnEvent::Sort {
                key, descending, ..
            }) = event
            {
                self.sort = ColumnSort::new(key, descending);
            }
        }

        if let Some(key) = clicked_color_key {
            self.open_color = if self.open_color.as_ref().is_some_and(|(k, _)| k == &key) {
                None
            } else {
                rows.iter()
                    .find(|r| r.key == key)
                    .map(|r| (key, PickedColor::rgb(color32_to_srgba(r.color))))
            };
        }
        if let Some(key) = clicked_menu_key {
            self.open_menu = if self.open_menu.as_ref() == Some(&key) {
                None
            } else {
                Some(key)
            };
        }

        if let Some((active_key, mut picked)) = self.open_color.clone() {
            if let (Some(row), Some((_, anchor))) = (
                rows.iter().find(|r| r.key == active_key),
                color_anchors.iter().find(|(k, _)| *k == active_key),
            ) {
                let mut open = true;
                let role = if row.key.is_background {
                    "background"
                } else {
                    "foreground"
                };
                let label = format!("{} {role} color", row.key.name);
                let out = ColorPopover::new(label, Bind::bound(&mut picked))
                    .picker(|p| p.alpha(true))
                    .anchor(anchor, Bind::bound(&mut open))
                    .show(ui);

                if !out.events.is_empty() {
                    let [r, g, b, a] = picked.color.to_rgba().0;
                    let updated = luracs_domain::Color::from_rgba_unmultiplied(r, g, b, a);
                    if updated != row.color.to_domain() {
                        new_color = Some((row.key.name.clone(), role, updated));
                    }
                }
                self.open_color = open.then_some((active_key, picked));
            } else {
                self.open_color = None;
            }
        }

        if let Some(active_key) = self.open_menu.clone() {
            if let (Some(row), Some((_, anchor))) = (
                rows.iter().find(|r| r.key == active_key),
                menu_anchors.iter().find(|(k, _)| *k == active_key),
            ) {
                let mut open = true;
                let mut ran_action = false;
                Popover::new("Spectrum Actions", Bind::bound(&mut open))
                    .opened_by(anchor)
                    .show(ui, |ui, _| {
                        Menu::inline("Spectrum Actions").show(ui, |ui, _| {
                            if row.key.is_background {
                                if MenuItem::new("Remove Background").show(ui).ran {
                                    clear_bkg = Some(row.key.name.clone());
                                    ran_action = true;
                                }
                            } else {
                                let vis_label = if row.show_in_plot { "Hide" } else { "Show" };
                                if MenuItem::new(vis_label).show(ui).ran {
                                    toggle_vis = Some((row.key.name.clone(), !row.show_in_plot));
                                    ran_action = true;
                                }
                                if MenuItem::new("Edit...").show(ui).ran {
                                    edit_spec = Some(row.key.name.clone());
                                    ran_action = true;
                                }
                                if MenuItem::new("Save to Library").show(ui).ran {
                                    save_spec = Some(row.key.name.clone());
                                    ran_action = true;
                                }
                                if MenuItem::new("Export...").show(ui).ran {
                                    export_spec = Some(row.key.name.clone());
                                    ran_action = true;
                                }
                                Divider::horizontal().show(ui);
                                if let Some(conn) = &row.connection
                                    && MenuItem::new("Disconnect && Remove").show(ui).ran
                                {
                                    disconnect_dev = Some(conn.clone());
                                    ran_action = true;
                                }
                                if MenuItem::new("Remove Spectrum").show(ui).ran {
                                    remove_spec = Some(row.key.name.clone());
                                    ran_action = true;
                                }
                            }
                        });
                    });
                if !open || ran_action {
                    self.open_menu = None;
                }
            } else {
                self.open_menu = None;
            }
        }

        if let Some((name, visible)) = toggle_vis {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetSpectrumVisibility { name, visible });
        }
        if let Some((name, role, color)) = new_color {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetSpectrumColor {
                    name,
                    role: role.to_string(),
                    color,
                });
        }
        if let Some(name) = clear_bkg {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::ClearSpectrumBackground { name });
        }
        if let Some(name) = edit_spec {
            self.gui_actions
                .push(luracs_egui_kit::GuiAction::OpenSpectrumEdit(name));
        }
        if let Some(name) = save_spec {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SaveSpectrumToLibrary { name });
        }
        if let Some(name) = export_spec {
            let safe_name: String = name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                        c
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
        if let Some(name) = disconnect_dev {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::DisconnectDevice {
                    name,
                    remove_spectrum: true,
                });
        } else if let Some(name) = remove_spec {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::RemoveSpectrum { name });
        }
    }
}

impl Default for SpectrumInfoTab {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_clients::PollConfig;
    use luracs_core::ForegroundInput;
    use luracs_core::theme::ColorScheme;
    use luracs_domain::SpectrumData;
    use ndarray::Array1;
    use std::path::Path;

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

    #[test]
    fn test_spectrum_info_tab_and_formatters() {
        assert_eq!(format_hms(f64::NAN), "00:00:00");
        assert_eq!(format_hms(-5.0), "00:00:00");
        assert_eq!(format_hms(3665.0), "01:01:05");
        assert_eq!(format_large_u64(1_234_567), "1 234 567");

        let dir = std::env::temp_dir().join("luracs_test_spec_info_tab");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let rm = RunManager::new(8, PollConfig::default()).unwrap();
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .build_ui_state(
                |ui, (tab, sm, rm): &mut (SpectrumInfoTab, SpectrumManager, RunManager)| {
                    tab.render(ui, sm, rm);
                    for ev in tab.gui_actions.drain() {
                        if let luracs_egui_kit::GuiAction::Command(cmd) = ev {
                            sm.handle_command(&cmd, false);
                        }
                    }
                },
                (SpectrumInfoTab::new(), sm, rm),
            );
        harness.run();
        assert!(harness.query_by_label("No spectra loaded.").is_some());

        // Add spectrum with foreground + background + connection
        {
            let sm = &mut harness.state_mut().1;
            sm.create_spectrum("SpecA", 4, Some("Conn1"), false)
                .unwrap();
            sm.set_foreground_spectrum(
                "SpecA",
                ForegroundInput::Raw(make_data(1234, 3665.0, Some(3700.0))),
            )
            .unwrap();
            sm.set_background_spectrum("SpecA", make_data(500, 60.0, None))
                .unwrap();
        }
        harness.run();
        assert!(harness.query_by_label("Foreground").is_some());
        assert!(harness.query_by_label("Background").is_some());
        assert!(harness.query_by_label("1 234").is_some());
        assert!(harness.query_by_label("01:01:05").is_some());

        // Open foreground color popover, enter a hex color, and verify SetSpectrumColor updates it.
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
        harness.input_mut().events.push(egui::Event::Text("22aa88".into()));
        harness.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
        assert_eq!(
            harness.state().1.spectrum_registry["SpecA"].color_foreground,
            luracs_domain::Color::from_rgb(0x22, 0xaa, 0x88),
            "hex entry should update spectrum foreground color"
        );
        // Close popover via same swatch click.
        harness
            .get_by_role_and_label(egui::accesskit::Role::ColorWell, "SpecA foreground color")
            .click();
        harness.run();
        assert!(
            harness.state().0.open_color.is_none(),
            "clicking active spectrum swatch should close popover"
        );

        // Toggle Hide -> Show via foreground "..." menu
        harness.query_all_by_label("...").next().unwrap().click();
        harness.run();
        harness.get_by_label("Hide").click();
        harness.run();
        assert!(!harness.state().1.spectrum_registry["SpecA"].show_in_plot);

        harness.query_all_by_label("...").next().unwrap().click();
        harness.run();
        harness.get_by_label("Show").click();
        harness.run();
        assert!(harness.state().1.spectrum_registry["SpecA"].show_in_plot);

        // Remove Background via background "..." menu (2nd "...")
        harness.query_all_by_label("...").nth(1).unwrap().click();
        harness.run();
        harness.get_by_label("Remove Background").click();
        harness.run();
        assert!(
            harness.state().1.spectrum_registry["SpecA"]
                .background
                .is_none()
        );

        // Disconnect & Remove
        harness.get_by_label("...").click();
        harness.run();
        harness.get_by_label("Disconnect & Remove").click();
        harness.run();

        // Remove Spectrum
        harness.get_by_label("...").click();
        harness.run();
        harness.get_by_label("Remove Spectrum").click();
        harness.run();
        assert!(harness.state().1.spectrum_registry.is_empty());

        drop(std::fs::remove_dir_all(&dir));
    }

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
}
