//! Peak Features calculator panel computing Backscatter, Compton Edge,
//! Photopeak, and 1st/2nd Escape Peak energies and broadcasting vertical
//! reference lines to the active spectrum plot.

use craft_behavior::{ColumnKey, ColumnWidth, DisplayOrder, EditEvent, ItemSource};
use craft_color_ui::ui::{ColorPopover, PickedColor};
use craft_theme::{
    ControlSize, Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{
    Bind, CollectionEvent, ColumnAlign, ColumnKind, ColumnSpec, Props as _, SelectMode, Show as _,
    ShowCollection as _, ToggleColumn,
};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Swatch;
use craft_ui_widgets::list::{ListRow, ToggleCell, ToggleState};
use craft_ui_widgets::table::Table;
use eframe::egui::{self, Color32};

use luracs_egui_kit::chrome::render_footer_bar;
use luracs_egui_kit::theme_egui::{color32_to_srgba, srgba_to_color32};
use luracs_egui_kit::widgets::form_grid::MISSING_VALUE;

const COL_COLOR: ColumnKey = ColumnKey::new("color");
const COL_ENERGY: ColumnKey = ColumnKey::new("energy");
const COL_FEATURE: ColumnKey = ColumnKey::new("feature");
const COL_SHOW: ColumnKey = ColumnKey::new("show");

const ELECTRON_REST_MASS_KEV: f64 = 511.0;
const PAIR_PRODUCTION_THRESHOLD_KEV: f64 = 1022.0;

struct PeakFeaturesSource<'src>(&'src [PeakFeatureRow; 5]);

impl DisplayOrder<usize> for PeakFeaturesSource<'_> {
    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0
            .get(at)
            .map(|row| std::borrow::Cow::Borrowed(row.label))
    }
}

impl ItemSource<usize> for PeakFeaturesSource<'_> {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        *column == COL_SHOW && self.0.get(at).is_some_and(|row| row.enabled)
    }
}

/// Single calculated gamma-ray interaction feature row.
#[derive(Debug, Clone, Copy)]
pub struct PeakFeatureRow {
    /// Line color used when displaying this feature on spectrum plots.
    pub color: Color32,
    /// Whether this feature's vertical reference line should be shown on plots.
    pub enabled: bool,
    /// Computed feature energy in keV (`None` when below physical threshold, e.g., escape peaks < 1022 keV).
    pub energy_kev: Option<f64>,
    /// Feature display name (e.g., `"Compton Edge"`).
    pub label: &'static str,
}

/// Dockable panel computing gamma-ray peak features from an input photopeak energy.
#[derive(Debug, Clone)]
pub struct PeakFeaturesWindow {
    /// Input photopeak energy in keV (`0..=10_000`).
    pub input_energy: f64,
    open_color: Option<(usize, PickedColor)>,
    /// Calculated feature rows: Backscatter, Compton Edge, Photopeak, 1st Escape, 2nd Escape.
    pub rows: [PeakFeatureRow; 5],
}

impl PeakFeaturesWindow {
    /// Invokes `set_line` for each feature row, disabling rows with no valid energy.
    pub fn apply_with<F: FnMut(&'static str, bool, f64, Color32)>(&self, mut set_line: F) {
        for row in &self.rows {
            if let Some(val) = row.energy_kev
                && val > 0.0_f64
            {
                set_line(row.label, row.enabled, val, row.color);
            } else {
                set_line(row.label, false, 0.0_f64, row.color);
            }
        }
    }

    /// Recomputes Backscatter, Compton Edge, Photopeak, and Escape Peak energies
    /// from [`Self::input_energy`].
    pub fn calculate(&mut self) {
        let photopeak = self.input_energy.clamp(0.0_f64, 10_000.0_f64);
        let backscatter = photopeak / (1.0_f64 + 2.0_f64 * photopeak / ELECTRON_REST_MASS_KEV);
        let compton_edge = photopeak - backscatter;
        let (first_escape, second_escape) = if photopeak > PAIR_PRODUCTION_THRESHOLD_KEV {
            (
                Some(photopeak - ELECTRON_REST_MASS_KEV),
                Some(ELECTRON_REST_MASS_KEV.mul_add(-2.0_f64, photopeak)),
            )
        } else {
            (None, None)
        };

        self.rows[0].energy_kev = Some(backscatter);
        self.rows[1].energy_kev = Some(compton_edge);
        self.rows[2].energy_kev = Some(photopeak);
        self.rows[3].energy_kev = first_escape;
        self.rows[4].energy_kev = second_escape;
    }

    /// Invokes `set_line` with `enabled = false` for every feature row.
    pub fn clear_lines_with<F: FnMut(&'static str, bool, f64, Color32)>(&self, mut set_line: F) {
        for row in &self.rows {
            set_line(row.label, false, 0.0_f64, row.color);
        }
    }

    fn handle_color_popover(
        &mut self,
        ui: &mut egui::Ui,
        clicked_color_idx: Option<usize>,
        color_anchors: &[(usize, egui::Response)],
    ) {
        if let Some(idx) = clicked_color_idx {
            self.open_color = if self.open_color.is_some_and(|(open_idx, _)| open_idx == idx) {
                None
            } else {
                self.rows
                    .get(idx)
                    .map(|row| (idx, PickedColor::rgb(color32_to_srgba(row.color))))
            };
        }

        if let Some((active_idx, mut picked)) = self.open_color {
            if let Some((_, anchor)) = color_anchors
                .iter()
                .find(|(anchor_idx, _)| *anchor_idx == active_idx)
                && let Some(row) = self.rows.get_mut(active_idx)
            {
                let mut open = true;
                let popover_out =
                    ColorPopover::new(format!("{} color", row.label), Bind::bound(&mut picked))
                        .picker(|picker| picker.alpha(true))
                        .anchor(anchor, Bind::bound(&mut open))
                        .show(ui);
                if !popover_out.events.is_empty() {
                    row.color = srgba_to_color32(picked.color);
                }
                self.open_color = open.then_some((active_idx, picked));
            } else {
                self.open_color = None;
            }
        }
    }

    /// Creates a new peak-features calculator initialized to Cs-137 (661.66 keV).
    #[must_use]
    pub fn new() -> Self {
        use luracs_egui_kit::theme_egui::ToEguiColor;
        let plot_colors = luracs_core::theme::ThemeManager::in_memory(None).resolved_plot_colors();
        let series = |idx: usize| -> Color32 {
            plot_colors
                .series
                .get(idx)
                .or_else(|| plot_colors.series.first())
                .copied()
                .map_or_else(|| plot_colors.axis.to_egui(), ToEguiColor::to_egui)
        };
        let mut win = Self {
            input_energy: 661.66,
            rows: [
                PeakFeatureRow {
                    label: "Backscatter",
                    enabled: true,
                    energy_kev: None,
                    color: series(0),
                },
                PeakFeatureRow {
                    label: "Compton Edge",
                    enabled: true,
                    energy_kev: None,
                    color: series(1),
                },
                PeakFeatureRow {
                    label: "Photopeak",
                    enabled: true,
                    energy_kev: None,
                    color: series(2),
                },
                PeakFeatureRow {
                    label: "1st Escape Peak",
                    enabled: true,
                    energy_kev: None,
                    color: series(6),
                },
                PeakFeatureRow {
                    label: "2nd Escape Peak",
                    enabled: true,
                    energy_kev: None,
                    color: series(4),
                },
            ],
            open_color: None,
        };
        win.calculate();
        win
    }

    /// Recalculates feature energies when opening the panel.
    pub fn open(&mut self) {
        self.calculate();
    }

    fn render_body(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5)
            .max(1.0);
        ui.horizontal(|ui| {
            ui.label("Input Energy:");
            if luracs_egui_kit::widgets::NumberField::new(&mut self.input_energy)
                .id_salt("peak_features_input_energy")
                .range(0.0_f64..=10_000.0_f64)
                .speed(1.0)
                .decimals(2)
                .suffix(" keV")
                .width(128.0 * em)
                .show(ui)
                .changed()
            {
                self.calculate();
            }
        });

        craft_ui_widgets::display::Divider::horizontal().show(ui);

        let columns = vec![
            ColumnSpec::new(COL_SHOW, "Show", ColumnWidth::Controls(1.5))
                .kind(ColumnKind::Toggle(ToggleColumn::sweepable())),
            ColumnSpec::new(
                COL_FEATURE,
                "Feature",
                ColumnWidth::fill_at_least(1.0, 120.0),
            )
            .resizable(),
            ColumnSpec::new(COL_ENERGY, "Energy", ColumnWidth::Content)
                .at_least(72.0)
                .numeric()
                .align(ColumnAlign::Start)
                .resizable(),
            ColumnSpec::new(COL_COLOR, "Color", ColumnWidth::Controls(1.85)),
        ];

        let clicked_color_idx: std::cell::RefCell<Option<usize>> = std::cell::RefCell::new(None);
        let color_anchors: std::cell::RefCell<Vec<(usize, egui::Response)>> =
            std::cell::RefCell::new(Vec::new());

        let source = PeakFeaturesSource(&self.rows);
        let table_out = Table::<usize>::new("Peak Features", columns)
            .select(SelectMode::None)
            .striped(true)
            .show_items(ui, &source, &mut |&idx, icx| {
                let row_state = icx.row.clone();
                let Some(row) = self.rows.get(idx) else {
                    return ListRow::new(MISSING_VALUE)
                        .cells(icx.cells())
                        .state(row_state);
                };
                let energy_text = row
                    .energy_kev
                    .map_or_else(|| MISSING_VALUE.to_owned(), |val| format!("{val:.2} keV"));
                let clicked_ref = &clicked_color_idx;
                let anchors_ref = &color_anchors;
                ListRow::new(row.label)
                    .cells(icx.cells())
                    .state(row_state)
                    .toggle(ToggleCell::check(
                        COL_SHOW,
                        ToggleState::of(row.enabled),
                        format!("Show {}", row.label),
                    ))
                    .cell(COL_ENERGY, energy_text)
                    .cell_field(
                        COL_COLOR,
                        Swatch::new(format!("{} color", row.label), color32_to_srgba(row.color))
                            .size(ControlSize::Sm),
                        move |swatch_out| {
                            if swatch_out.clicked {
                                *clicked_ref.borrow_mut() = Some(idx);
                            }
                            anchors_ref.borrow_mut().push((idx, swatch_out.response));
                        },
                    )
            });

        for event in table_out.events {
            if let CollectionEvent::Toggle(EditEvent::Commit { after: toggle, .. }) = event
                && toggle.column == COL_SHOW
                && let Some(row) = self.rows.get_mut(toggle.key)
            {
                row.enabled = toggle.on;
            }
        }

        self.handle_color_popover(
            ui,
            clicked_color_idx.into_inner(),
            &color_anchors.into_inner(),
        );
    }

    /// Renders the peak-features form and footer, forwarding line updates to
    /// `set_line` and returning `true` when Cancel or OK is clicked.
    pub fn render_contents_with<F: FnMut(&'static str, bool, f64, Color32)>(
        &mut self,
        ui: &mut egui::Ui,
        allow_close: bool,
        mut set_line: F,
    ) -> bool {
        let mut close_requested = false;
        let mut apply_requested = false;
        let mut clear_requested = false;

        egui::Panel::bottom(ui.make_persistent_id("peak_features_dock_footer"))
            .resizable(false)
            .show(ui, |ui| {
                render_footer_bar(
                    ui,
                    |ui| {
                        if Button::new("Remove Lines")
                            .variant(Variant::look(Emphasis::Outline, Tone::Bad))
                            .show(ui)
                            .clicked()
                        {
                            clear_requested = true;
                        }
                    },
                    |ui| {
                        if allow_close
                            && Button::new("Cancel")
                                .variant(Variant::SECONDARY)
                                .show(ui)
                                .clicked()
                        {
                            close_requested = true;
                        }
                        if Button::new("Apply")
                            .variant(if allow_close {
                                Variant::SECONDARY
                            } else {
                                Variant::PRIMARY
                            })
                            .show(ui)
                            .clicked()
                        {
                            apply_requested = true;
                        }
                        if allow_close
                            && Button::new("OK")
                                .variant(Variant::PRIMARY)
                                .show(ui)
                                .clicked()
                        {
                            apply_requested = true;
                            close_requested = true;
                        }
                    },
                );
            });

        let pad_sm = crate::f32_to_i8_clamped(
            luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
                .size
                .pad_sm,
        );
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(pad_sm)))
            .show(ui, |ui| {
                self.render_body(ui);
            });

        if clear_requested {
            self.clear_lines_with(&mut set_line);
        }
        if apply_requested {
            self.apply_with(&mut set_line);
        }
        close_requested
    }
}

impl Default for PeakFeaturesWindow {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_features_cs137_and_k40() {
        let mut win = PeakFeaturesWindow::new();
        win.input_energy = 661.66_f64;
        win.calculate();

        let bs = win.rows[0].energy_kev.unwrap();
        let ce = win.rows[1].energy_kev.unwrap();
        let pp = win.rows[2].energy_kev.unwrap();
        assert!((pp - 661.66_f64).abs() < 1e-6_f64);
        assert!((bs - 184.33_f64).abs() < 0.05_f64);
        assert!((ce - 477.33_f64).abs() < 0.05_f64);
        assert!(win.rows[3].energy_kev.is_none());
        assert!(win.rows[4].energy_kev.is_none());

        win.input_energy = 1_460.8_f64;
        win.calculate();
        assert!((win.rows[3].energy_kev.unwrap() - 949.8_f64).abs() < 1e-6_f64);
        assert!((win.rows[4].energy_kev.unwrap() - 438.8_f64).abs() < 1e-6_f64);
    }

    #[test]
    fn peak_features_window_kittest_ui_actions() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        #[derive(Default)]
        struct State {
            calls: Vec<(&'static str, bool, f64)>,
            closed: bool,
            win: PeakFeaturesWindow,
        }

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    if !st.closed
                        && st
                            .win
                            .render_contents_with(ui, true, |label, enabled, val, _color| {
                                st.calls.push((label, enabled, val));
                            })
                    {
                        st.closed = true;
                    }
                },
                State::default(),
            );

        // Render and verify feature labels
        harness.state_mut().win.open();
        harness.run();
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::ListItem, "Backscatter")
                .is_some()
        );
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::ListItem, "Photopeak")
                .is_some()
        );

        // Click Apply -> 5 calls (3 enabled, 2 disabled for <1022 keV)
        harness.get_by_label("Apply").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 5);
        assert!(harness.state().calls.get(2).is_some_and(|row| row.1));
        assert!(harness.state().calls.get(3).is_some_and(|row| !row.1));

        // Click Remove Lines -> 5 disabled calls
        harness.state_mut().calls.clear();
        harness.get_by_label("Remove Lines").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 5);
        assert!(harness.state().calls.iter().all(|(_, en, _)| !*en));

        // Click OK -> applies and signals close
        harness.state_mut().calls.clear();
        harness.get_by_label("OK").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 5);
        assert!(harness.state().closed);

        // Re-open and click Cancel -> signals close without applying
        harness.state_mut().closed = false;
        harness.state_mut().win.open();
        harness.state_mut().calls.clear();
        harness.run();
        harness.get_by_label("Cancel").click();
        harness.run();
        assert_eq!(harness.state().calls.len(), 0);
        assert!(harness.state().closed);
    }

    #[test]
    fn peak_features_color_popover_pick_and_close() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(720.0, 560.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, win: &mut PeakFeaturesWindow| {
                    win.render_contents_with(ui, false, |_, _, _, _| {});
                },
                PeakFeaturesWindow::new(),
            );
        harness.run();

        // Click Backscatter color swatch -> opens compact ColorPopover.
        harness.get_by_label("Backscatter color").click();
        harness.run();
        assert!(
            harness.state().open_color.is_some(),
            "popover should open on swatch click"
        );
        // Hex color input should be present and focused in the compact popover.
        let hex_field = harness.get_by_label("Hex color");
        hex_field.click();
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
            .push(egui::Event::Text("ff3366".into()));
        harness.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();

        assert_eq!(
            harness.state().rows[0].color,
            Color32::from_rgb(0xff, 0x33, 0x66),
            "hex entry should update Backscatter row color"
        );

        // Clicking the same swatch again should close the popover without bouncing back open.
        harness
            .get_by_role_and_label(egui::accesskit::Role::ColorWell, "Backscatter color")
            .click();
        harness.run();
        assert!(
            harness.state().open_color.is_none(),
            "clicking active swatch should close popover"
        );
    }
}
