//! Container that switches between the single combined plot and a tabbed
//! view with one plot per spectrum. Port of
//! `luracs.gui.spectrum_plot_container.SpectrumPlotContainer`.
//!
//! All actual rendering is in `crate::gui::spectrum_plot::render`, which
//! uses **rsplot 0.6.1** via `rsplot::Plot1D`. This file only manages:
//!
//! - which mode is active (Combined vs Tabbed)
//! - the collection of `SpectrumPlotState`s (one per spectrum in tabbed mode)
//! - reconciliation against the current `SpectrumManager::spectrum_registry`
//! - nuclide → ROI matching
//! - feature-line broadcast
//!
//! ## Structural notes
//!
//! - **`render` calls `sync_spectra` internally.** It needs the wgpu
//!   `RenderState` to construct fresh tab plots anyway, so threading it
//!   through the render signature is more compact than exposing `sync_spectra`
//!   as a separate step the caller has to remember.
//! - **Feature lines are persistent.** The peak-features tool can fire
//!   `set_feature_line` at any time; we store them on the container so tabs
//!   created *after* the emission still see the line.
//! - **Per-frame ROI cleanup.** `sync_spectra` removes ROIs whose
//!   `owner_spectrum` points at a spectrum that was just dropped. Python did
//!   this in `remove_tab`, but only on the `spectrumRemoved` signal — which
//!   silently left orphans on rename. This version handles both paths
//!   uniformly.
//!
//! ## Deliberate deviations
//!
//! - **`match_nuclide_to_rois` in combined mode** filters to *all* ROIs
//!   (Python's version dereferenced `tabs.currentWidget()` unconditionally,
//!   which would `AttributeError` if no tab was visible — the modal was only
//!   safely callable from tabbed mode). Matching all ROIs is the intuitive
//!   behaviour for the combined view.
//! - **Tab order is alphabetical.** Python used insertion order, which
//!   depended on the order of `spectrumCreated` signals. We sort names to
//!   keep the tab strip deterministic across sessions.

use std::collections::{HashMap, HashSet};

use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;

use crate::gui::layout::{UiMetrics, toolbar};
use crate::gui::spectrum_plot::{self, FeatureLine, SpectrumPlotState};
use luracs_core::SpectrumManager;
use luracs_core::settings::Settings;
use luracs_core::theme;
use luracs_domain::{Emission, Roi, RoiEditDraft};

fn render_empty_state(ui: &mut egui::Ui, gui_actions: &mut crate::gui::GuiActionQueue) {
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, egui::Sense::hover());

    let tokens = luracs_ui_theme::tokens_from_ctx(ui.ctx());
    let metrics = UiMetrics::from_ui(ui);
    let card_w = metrics
        .clamp_em(36.0, 300.0, 520.0)
        .min((rect.width() - 16.0).max(0.0));
    let height_id = ui.scope_id().with("spectrum_empty_card_h");
    let prev_h: f32 = ui
        .data(|d| d.get_temp(height_id))
        .unwrap_or_else(|| metrics.em(12.0));
    let top_y = prev_h
        .mul_add(-0.5, rect.center().y)
        .max(rect.min.y + 8.0)
        .min(rect.max.y);
    let left_x = card_w.mul_add(-0.5, rect.center().x).max(rect.min.x);
    let avail_card_rect = egui::Rect::from_min_max(
        egui::pos2(left_x, top_y),
        egui::pos2((left_x + card_w).min(rect.max.x), rect.max.y),
    );
    let floating_cr = egui::CornerRadius::same(
        tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8,
    );

    let card_rect = ui
        .scope_builder(egui::UiBuilder::new().max_rect(avail_card_rect), |ui| {
            egui::Frame::NONE
                .fill(tokens.colors.surface.panel)
                .stroke(egui::Stroke::new(
                    tokens.shape.stroke_width,
                    tokens.colors.line.border,
                ))
                .corner_radius(floating_cr)
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        let (icon_rect, _) = ui.allocate_exact_size(
                            egui::vec2(32.0, 32.0),
                            egui::Sense::hover(),
                        );
                        luracs_ui_kit::paint_icon(
                            ui.painter(),
                            icon_rect,
                            luracs_ui_kit::IconId::LineChart,
                            tokens.colors.accent.accent,
                        );
                        ui.add_space(6.0);
                        ui.heading("No spectra loaded");
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(
                                "Drop .n42 / .spe / .tka / .csv files onto the window, or:",
                            )
                            .color(tokens.colors.text.muted),
                        );
                        ui.add_space(12.0);
                        toolbar(ui, |ui| {
                            if luracs_ui_kit::IconButton::new(luracs_ui_kit::IconId::Plus)
                                .label("Import Spectrum…")
                                .accent(true)
                                .show(ui)
                                .clicked()
                            {
                                gui_actions.push(crate::gui::GuiAction::OpenImportDialog);
                            }
                            if luracs_ui_kit::IconButton::new(luracs_ui_kit::IconId::Library)
                                .label("Open Data Library")
                                .show(ui)
                                .clicked()
                            {
                                gui_actions.push(crate::gui::GuiAction::OpenDataLibrary(None));
                            }
                            if luracs_ui_kit::IconButton::new(luracs_ui_kit::IconId::Crosshair)
                                .label("Connect Detector…")
                                .show(ui)
                                .clicked()
                            {
                                gui_actions.push(crate::gui::GuiAction::OpenUsbConnect);
                            }
                        });
                    });
                })
                .response
                .rect
        })
        .inner;

    if (card_rect.height() - prev_h).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(height_id, card_rect.height()));
        ui.ctx().request_repaint();
    }
}

// ===========================================================================
// Mode
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlotMode {
    #[default]
    Combined,
    Tabbed,
}

// ===========================================================================
// Nuclide match (returned to the caller for the InfoModal)
// ===========================================================================

#[derive(Debug, Clone)]
pub struct NuclideMatch {
    pub alias: String,
    pub nuclide: String,
    pub energy_kev: f64,
    pub intensity_percent: f64,
}

impl NuclideMatch {
    pub fn display_line(&self) -> String {
        format!(
            "{} --> {} | [{:.1} keV - {:.2} %]",
            self.alias, self.nuclide, self.energy_kev, self.intensity_percent
        )
    }
}

/// Format the "Nuclides matched to ROIs" modal message body, sorted by
/// emission intensity (`%`) descending.
pub fn format_match_result(matches: &[NuclideMatch]) -> String {
    if matches.is_empty() {
        return "No matching nuclides were found".to_string();
    }
    let mut sorted: Vec<&NuclideMatch> = matches.iter().collect();
    sorted.sort_by(|a, b| {
        b.intensity_percent
            .total_cmp(&a.intensity_percent)
            .then_with(|| a.energy_kev.total_cmp(&b.energy_kev))
            .then_with(|| a.alias.cmp(&b.alias))
    });
    let mut out = String::from("Nuclides matched to ROIs:\n\n");
    for m in sorted {
        out.push_str(&m.display_line());
        out.push('\n');
    }
    out
}

// ===========================================================================
// SpectrumScreen
// ===========================================================================

pub struct SpectrumScreen {
    pub mode: PlotMode,

    /// Combined-mode plot (all spectra overlaid).
    pub combined: SpectrumPlotState,
    /// Tabbed-mode plots, one per spectrum.
    pub tabs: HashMap<String, SpectrumPlotState>,
    /// Stable tab order (sorted alphabetically for determinism).
    pub tab_order: Vec<String>,
    /// Which tab is currently visible in tabbed mode.
    pub current_tab: Option<String>,

    /// Persistent feature lines (peak-features gamma tool). Survives tab
    /// creation: any new `SpectrumPlotState` inherits these.
    feature_lines: HashMap<String, FeatureLine>,
    plot_colors: Option<theme::ResolvedPlotColors>,
    pub gui_actions: crate::gui::GuiActionQueue,
}

impl SpectrumScreen {
    #[must_use]
    pub fn has_open_modal(&self) -> bool {
        match self.mode {
            PlotMode::Combined => self.combined.roi_view.edit_draft.is_some(),
            PlotMode::Tabbed => self
                .current_tab
                .as_deref()
                .and_then(|name| self.tabs.get(name))
                .is_some_and(|tab| tab.roi_view.edit_draft.is_some()),
        }
    }

    /// Opens the ROI edit modal on the active plot matching `spectrum`.
    pub fn open_roi_edit(&mut self, spectrum: &str, roi: &Roi) {
        let draft = RoiEditDraft::from_roi(roi);
        match self.mode {
            PlotMode::Combined => {
                self.combined.roi_view.edit_draft = Some(draft);
            }
            PlotMode::Tabbed => {
                if let Some(tab) = self.tabs.get_mut(spectrum) {
                    self.current_tab = Some(spectrum.to_owned());
                    tab.roi_view.edit_draft = Some(draft);
                } else if let Some(active) = self.current_tab.as_deref()
                    && let Some(tab) = self.tabs.get_mut(active)
                {
                    tab.roi_view.edit_draft = Some(draft);
                }
            }
        }
    }

    pub fn new(render_state: Option<&RenderState>) -> Self {
        Self {
            mode: PlotMode::Combined,
            combined: SpectrumPlotState::new(render_state),
            tabs: HashMap::new(),
            tab_order: Vec::new(),
            current_tab: None,
            feature_lines: HashMap::new(),
            plot_colors: None,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }
    pub fn retheme(&mut self, colors: &theme::ResolvedPlotColors) {
        self.combined.retheme(colors);
        for state in self.tabs.values_mut() {
            state.retheme(colors);
        }
        self.plot_colors = Some(colors.clone());
    }
    /// Switch modes. Clears all ROIs (Python's `sigModeChanged → clear_all`)
    /// because ROI ownership is mode-specific: combined uses `None`, tabbed
    /// uses `Some(name)`.
    pub fn set_mode(&mut self, mode: PlotMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;

        // Clear any open Edit ROI modal so mode transitions cannot strand a hidden draft.
        self.combined.roi_view.edit_draft = None;
        for state in self.tabs.values_mut() {
            state.roi_view.edit_draft = None;
        }

        self.gui_actions
            .push_cmd(luracs_core::AppCommand::ClearAllRois);

        if mode == PlotMode::Combined {
            self.combined.request_reset();
        } else if let Some(name) = &self.current_tab
            && let Some(state) = self.tabs.get_mut(name)
        {
            state.request_reset();
        }
    }
    /// Sync `tabs` / `tab_order` / `current_tab` against the current
    /// spectrum registry. Safe to call every frame.
    pub fn sync_spectra(
        &mut self,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        render_state: Option<&RenderState>,
    ) {
        let alive: HashSet<String> = spectrum_manager
            .get_spectra_dict()
            .keys()
            .cloned()
            .collect();

        // --- Remove dead tabs (and their owned ROIs) ---
        let dead: Vec<String> = self
            .tab_order
            .iter()
            .filter(|n| !alive.contains(*n))
            .cloned()
            .collect();

        for name in &dead {
            self.tabs.remove(name);

            let doomed: Vec<String> = roi_manager
                .registry()
                .values()
                .filter(|r| r.owner_spectrum.as_deref() == Some(name.as_str()))
                .map(|r| r.tag.clone())
                .collect();

            for tag in doomed {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::RemoveRoi { tag });
            }
        }

        self.tab_order.retain(|n| alive.contains(n));

        // --- Add new tabs, inheriting feature lines ---
        let mut new_names: Vec<String> = alive
            .iter()
            .filter(|n| !self.tabs.contains_key(*n))
            .cloned()
            .collect();
        new_names.sort();

        for name in &new_names {
            let mut state = SpectrumPlotState::for_spectrum(render_state, name.clone());
            state.feature_lines = self.feature_lines.clone();
            if let Some(colors) = &self.plot_colors {
                state.retheme(colors);
            }
            self.tabs.insert(name.clone(), state);
            self.tab_order.push(name.clone());
        }

        // New spectra appeared — force a re-fit on the combined plot so its curve
        // is visible without the user having to toggle Tabbed → Combined. In tabbed
        // mode this is harmless (each new tab already starts with reset_pending:
        // true), and in combined mode it's what makes data visible on first arrival.
        if !new_names.is_empty() {
            self.combined.request_reset();
        }

        // --- Fix current_tab if it points at a removed spectrum ---
        if self.current_tab.as_ref().is_none_or(|n| !alive.contains(n)) {
            self.current_tab = self.tab_order.first().cloned();
        }
    }
    /// Broadcast a feature line to every existing plot, and remember it so
    /// future tabs inherit it. Called from the peak-features dialog.
    pub fn set_feature_line(&mut self, name: &str, enabled: bool, value: f64, color: Color32) {
        if enabled {
            let line = FeatureLine { value, color };
            self.feature_lines.insert(name.to_string(), line.clone());

            self.combined
                .feature_lines
                .insert(name.to_string(), line.clone());
            for state in self.tabs.values_mut() {
                state.feature_lines.insert(name.to_string(), line.clone());
            }
        } else {
            self.feature_lines.remove(name);

            self.combined.feature_lines.remove(name);
            for state in self.tabs.values_mut() {
                state.feature_lines.remove(name);
            }
        }
    }
    /// Called from `App::dispatch_all_events` on
    /// `RoiManagerEvent::Created`. In tabbed mode, an imported ROI without
    /// an owner adopts the current tab; then the fit is evaluated unless the
    /// creating command already fitted it (`AddAndFitRoi` / `AddAndFitRois`).
    ///
    /// (Button-created ROIs already carry `owner_spectrum = current tab`,
    /// so the adoption step is a no-op for them — harmless. `SetRoiOwner`
    /// refits on its own.)
    pub fn on_roi_created(
        &mut self,
        tag: &str,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
    ) {
        if self.mode == PlotMode::Tabbed {
            if spectrum_manager.spectrum_registry.is_empty() {
                return;
            }
            let needs_owner = roi_manager
                .get_roi(tag)
                .map(|r| r.owner_spectrum.is_none())
                .unwrap_or(false);

            if needs_owner && let Some(current) = self.current_tab.clone() {
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::SetRoiOwner {
                        tag: tag.to_string(),
                        owner: Some(current),
                    });
            }
        }

        if roi_already_fitted(spectrum_manager, tag) {
            return;
        }
        self.gui_actions.push_cmd(luracs_core::AppCommand::FitRoi {
            tag: tag.to_string(),
            update_all: true,
        });
    }
    /// Current owner spectrum in tabbed mode; `None` in combined mode.
    pub fn current_owner(&self) -> Option<&str> {
        match self.mode {
            PlotMode::Combined => None,
            PlotMode::Tabbed => self.current_tab.as_deref(),
        }
    }
    /// Match ROIs against `nuclide_library`, updating each ROI's `emission`
    /// in place. Returns one `NuclideMatch` per successful match.
    ///
    /// Scope:
    /// - **Tabbed mode**: only ROIs owned by `current_tab`, plus unowned ROIs.
    /// - **Combined mode**: all ROIs (they're all visible).
    ///
    /// The caller formats via `format_match_result` and pushes a
    /// `Modal::root(ModalKind::Info(...))`.
    pub fn match_nuclide_to_rois(
        &mut self,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        energy_search_window: f64,
    ) -> Vec<NuclideMatch> {
        let current_owner: Option<String> = self.current_owner().map(String::from);

        let mut pending: Vec<(String, Emission)> = Vec::new();
        let mut results: Vec<NuclideMatch> = Vec::new();

        let roi_tags: Vec<String> = roi_manager.registry().keys().cloned().collect();

        for tag in &roi_tags {
            let Some(roi) = roi_manager.get_roi(tag) else {
                continue;
            };

            // Owner filter: in tabbed mode, only unowned ROIs and ROIs owned
            // by the current tab qualify. Combined mode matches everything.
            if let Some(owner) = &current_owner
                && let Some(r_owner) = &roi.owner_spectrum
                && r_owner != owner
            {
                continue;
            }
            let alias = roi.alias.clone();

            // Build a list of resolved ROI data for this tag across all
            // spectra that hold one. `match_roi_to_nuclide` uses their fit
            // centroids (counts common nuclide across spectra).
            let data = roi_manager.get_data_from_roi(&spectrum_manager.spectrum_registry, tag);
            let rois_refs: Vec<&Roi> = data.iter().map(|(_, r)| *r).collect();
            if rois_refs.is_empty() {
                continue;
            }

            let matched = spectrum_manager
                .nuclide_library
                .match_roi_to_nuclide(rois_refs.iter().copied(), energy_search_window);
            let Some(em) = matched else { continue };

            let parent = em.parent_nuclide.map(|id| id.to_name()).unwrap_or_default();
            let energy_kev = em
                .energy_kev
                .as_ref()
                .map(|q| q.value.mean())
                .unwrap_or(0.0);
            let intensity_percent = em
                .intensity_percent
                .as_ref()
                .map(|q| q.value.mean())
                .unwrap_or(0.0);

            results.push(NuclideMatch {
                alias,
                nuclide: parent,
                energy_kev,
                intensity_percent,
            });
            pending.push((tag.clone(), em));
        }

        // Apply in a second pass (mutable borrow of spectrum_manager).
        for (tag, em) in pending {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetRoiEmission {
                    tag,
                    emission: Some(em),
                });
        }

        results.sort_by(|a, b| {
            b.intensity_percent
                .total_cmp(&a.intensity_percent)
                .then_with(|| a.energy_kev.total_cmp(&b.energy_kev))
                .then_with(|| a.alias.cmp(&b.alias))
        });

        results
    }
    /// Render the whole screen. Internally calls `sync_spectra` so callers
    /// only need to invoke this once per frame.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        settings: &Settings,
        theme_def: &theme::ThemeDefinition,
        render_state: Option<&RenderState>,
    ) {
        self.sync_spectra(spectrum_manager, roi_manager, render_state);

        if spectrum_manager.get_spectra_dict().is_empty() {
            render_empty_state(ui, &mut self.gui_actions);
            return;
        }

        let mut commands = Vec::new();
        match self.mode {
            PlotMode::Combined => {
                spectrum_plot::render(
                    ui,
                    &mut self.combined,
                    spectrum_manager,
                    roi_manager,
                    settings,
                    theme_def,
                    &mut commands,
                );
            }
            PlotMode::Tabbed => {
                let modal_open = self.has_open_modal();
                ui.add_enabled_ui(!modal_open, |ui| {
                    render_tab_strip(&self.tab_order, &mut self.current_tab, ui);
                });
                luracs_ui_kit::Divider::horizontal().show(ui);

                match self.current_tab.clone() {
                    Some(current) => {
                        if let Some(state) = self.tabs.get_mut(&current) {
                            spectrum_plot::render(
                                ui,
                                state,
                                spectrum_manager,
                                roi_manager,
                                settings,
                                theme_def,
                                &mut commands,
                            );
                        } else {
                            ui.label("Selected tab is stale — please reload");
                        }
                    }
                    None => {
                        render_empty_state(ui, &mut self.gui_actions);
                    }
                }
            }
        }
        for cmd in commands {
            self.gui_actions.push_cmd(cmd);
        }
    }
}

fn render_tab_strip(tab_order: &[String], current_tab: &mut Option<String>, ui: &mut egui::Ui) {
    let mut clicked: Option<String> = None;

    egui::ScrollArea::horizontal()
        .id_salt("spectrum_tab_strip_scroll")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for tab_name in tab_order {
                    let is_current = current_tab.as_deref() == Some(tab_name.as_str());
                    if ui.selectable_label(is_current, tab_name).clicked() {
                        clicked = Some(tab_name.clone());
                    }
                }
            });
        });

    if let Some(name) = clicked {
        *current_tab = Some(name);
    }
}

/// `true` when any spectrum already holds a fit for ROI `tag`.
fn roi_already_fitted(spectrum_manager: &SpectrumManager, tag: &str) -> bool {
    spectrum_manager
        .spectrum_registry
        .values()
        .any(|s| s.rois.get(tag).is_some_and(|r| r.fit.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn test_plot_screen_format_and_tab_strip_kittest() {
        assert_eq!(format_match_result(&[]), "No matching nuclides were found");
        let m = NuclideMatch {
            alias: "ROI_0".into(),
            nuclide: "Cs-137".into(),
            energy_kev: 661.66,
            intensity_percent: 85.1,
        };
        assert_eq!(m.display_line(), "ROI_0 --> Cs-137 | [661.7 keV - 85.10 %]");
        let body = format_match_result(&[m]);
        assert!(body.contains("Nuclides matched to ROIs:"));
        assert!(body.contains("Cs-137"));

        let unsorted = vec![
            NuclideMatch {
                alias: "ROI_low".into(),
                nuclide: "K-40".into(),
                energy_kev: 1460.8,
                intensity_percent: 10.66,
            },
            NuclideMatch {
                alias: "ROI_high".into(),
                nuclide: "Co-60".into(),
                energy_kev: 1332.5,
                intensity_percent: 99.98,
            },
            NuclideMatch {
                alias: "ROI_mid".into(),
                nuclide: "Cs-137".into(),
                energy_kev: 661.7,
                intensity_percent: 85.1,
            },
        ];
        let sorted_body = format_match_result(&unsorted);
        let pos_high = sorted_body.find("ROI_high").unwrap();
        let pos_mid = sorted_body.find("ROI_mid").unwrap();
        let pos_low = sorted_body.find("ROI_low").unwrap();
        assert!(pos_high < pos_mid && pos_mid < pos_low);

        let tabs = vec!["SpecA".to_string(), "SpecB".to_string()];
        let mut harness = Harness::builder()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (tabs, cur): &mut (Vec<String>, Option<String>)| {
                    render_tab_strip(tabs, cur, ui);
                },
                (tabs, Some("SpecA".to_string())),
            );
        harness.run();
        harness.get_by_label("SpecB").click();
        harness.run();
        assert_eq!(harness.state().1.as_deref(), Some("SpecB"));
    }

    #[test]
    fn spectrum_empty_state_and_tabs_do_not_clip_at_800x600() {
        // 1. Empty state card at 800x600 must fit cleanly without clipping its action buttons.
        struct EmptyState {
            actions: crate::gui::GuiActionQueue,
            viewport_rect: egui::Rect,
        }
        let mut empty_harness = Harness::builder()
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut EmptyState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    st.viewport_rect = ui.available_rect_before_wrap();
                    render_empty_state(ui, &mut st.actions);
                },
                EmptyState {
                    actions: crate::gui::GuiActionQueue::new(),
                    viewport_rect: egui::Rect::NOTHING,
                },
            );
        empty_harness.run();

        let vp = empty_harness.state().viewport_rect;
        let heading_rect = empty_harness.get_by_label("No spectra loaded").rect();
        for label in ["Import Spectrum…", "Open Data Library", "Connect Detector…"] {
            let btn_rect = empty_harness.get_by_label(label).rect();
            assert!(
                vp.contains_rect(btn_rect),
                "empty state button '{label}' ({btn_rect:?}) must fit inside viewport ({vp:?})"
            );
            // Content spans from heading top to button bottom + Frame inner margin (40px);
            // ensure it is not clipped to an old 120px card box.
            assert!(
                btn_rect.max.y - heading_rect.min.y > 40.0,
                "empty state layout should have natural vertical spacing"
            );
        }

        // 2. 20 spectrum tabs must scroll inside a bounded single-row strip at 800x600.
        let tabs: Vec<String> = (1..=20)
            .map(|i| format!("Spectrum_Long_Sample_Name_{i:02}"))
            .collect();
        struct TabState {
            tabs: Vec<String>,
            cur: Option<String>,
            strip_rect: egui::Rect,
        }
        let mut tab_harness = Harness::builder()
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut TabState| {
                    let top = ui.cursor().min.y;
                    let left = ui.available_rect_before_wrap().min.x;
                    let right = ui.available_rect_before_wrap().max.x;
                    render_tab_strip(&st.tabs, &mut st.cur, ui);
                    let bottom = ui.cursor().min.y;
                    st.strip_rect =
                        egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom));
                },
                TabState {
                    tabs,
                    cur: Some("Spectrum_Long_Sample_Name_01".to_string()),
                    strip_rect: egui::Rect::NOTHING,
                },
            );
        tab_harness.run();
        let strip_h = tab_harness.state().strip_rect.height();
        assert!(
            strip_h <= 48.0,
            "20 spectrum tabs must stay in a bounded horizontal scroll strip (height <= 48px), got {strip_h}"
        );
    }

    fn fit_roi_tags(actions: &[crate::gui::GuiAction]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|a| match a {
                crate::gui::GuiAction::Command(cmd) => match cmd.as_ref() {
                    luracs_core::AppCommand::FitRoi { tag, .. } => Some(tag.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_on_roi_created_skips_refit_for_already_fitted_roi() {
        use luracs_core::theme::ColorScheme;
        use luracs_core::{ForegroundInput, NewRoi, RoiManager};
        use luracs_domain::SpectrumData;
        use ndarray::Array1;
        use std::path::Path;

        let dir = std::env::temp_dir().join("luracs_test_plot_on_roi_created");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        sm.create_spectrum("S", 120, None, false).unwrap();
        let y: Array1<f64> = (0..120)
            .map(|i| {
                let d = i as f64 - 60.0;
                400.0f64.mul_add((-0.5 * d * d / 9.0).exp(), 5.0)
            })
            .collect();
        sm.set_foreground_spectrum(
            "S",
            ForegroundInput::Raw(SpectrumData {
                y_axis: y,
                channels: 120,
                total_counts: 1000,
                live_time: 10.0,
                real_time: Some(10.0),
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            }),
        )
        .unwrap();

        let mut rm = RoiManager::new();
        let fitted =
            rm.add_and_fit_rois([NewRoi::new(48.0, 72.0)], &mut sm.spectrum_registry, true);
        let unfitted = rm.add_rois([NewRoi::new(5.0, 20.0)]);
        assert!(
            roi_already_fitted(&sm, &fitted[0]),
            "batch add-and-fit must store a fit"
        );
        assert!(!roi_already_fitted(&sm, &unfitted[0]));

        let mut screen = SpectrumScreen::new(None);

        // Already fitted by AddAndFitRois: no redundant FitRoi.
        screen.on_roi_created(&fitted[0], &sm, &rm);
        assert!(fit_roi_tags(&screen.gui_actions.drain()).is_empty());

        // Plain AddRoi (e.g. import): still fitted on creation.
        screen.on_roi_created(&unfitted[0], &sm, &rm);
        assert_eq!(
            fit_roi_tags(&screen.gui_actions.drain()),
            vec![unfitted[0].clone()]
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
