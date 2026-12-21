//! Spectrum screen switching between a single combined plot and a tabbed
//! per-spectrum view.
//!
//! All plot rendering is delegated to `luracs_egui_kit::spectrum_plot::render`; this
//! module owns the active [`PlotMode`], per-spectrum [`SpectrumPlotState`]
//! lifecycle, persistent peak-feature lines, and nuclide-to-ROI matching.

use std::collections::{HashMap, HashSet};

use craft_theme::variant::Variant;
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::tabs::{DocumentTab, DocumentTabs, DocumentTabsEvent};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;

use luracs_egui_kit::spectrum_plot::{self, FeatureLine, SpectrumPlotState};
use luracs_core::SpectrumManager;
use luracs_core::settings::Settings;
use luracs_core::theme;
use luracs_domain::{Emission, Roi, RoiEditDraft};

/// Single nuclide emission matched to an ROI centroid.
#[derive(Debug, Clone)]
pub struct NuclideMatch {
    /// Display alias of the matched ROI.
    pub alias: String,
    /// Parent nuclide name (e.g., `"Cs-137"`).
    pub nuclide: String,
    /// Emission energy in keV.
    pub energy_kev: f64,
    /// Emission branching intensity in percent (`0..=100`).
    pub intensity_percent: f64,
}

/// Display mode for [`SpectrumScreen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlotMode {
    /// Overlays all loaded spectra on a single plot.
    #[default]
    Combined,
    /// Displays one plot per spectrum in a horizontal tab strip.
    Tabbed,
}

/// Main spectrum plotting screen managing combined and tabbed plot views.
pub struct SpectrumScreen {
    /// Currently active display mode.
    pub mode: PlotMode,

    /// Combined-mode plot overlaying all spectra.
    pub combined: SpectrumPlotState,
    /// Tabbed-mode plots keyed by spectrum name.
    pub tabs: HashMap<String, SpectrumPlotState>,
    /// Stable tab order sorted alphabetically for determinism.
    pub tab_order: Vec<String>,
    /// Spectrum name of the currently selected tab in [`PlotMode::Tabbed`].
    pub current_tab: Option<String>,

    /// Persistent feature lines from the peak-features tool inherited by newly created tabs.
    feature_lines: HashMap<String, FeatureLine>,
    plot_colors: Option<theme::ResolvedPlotColors>,
    /// Outbound UI actions and core commands queued during rendering and interaction.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
}

/// Formats the "Nuclides matched to ROIs" modal body, sorted by emission
/// intensity (`%`) descending.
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

fn render_empty_state(ui: &mut egui::Ui, gui_actions: &mut luracs_egui_kit::GuiActionQueue) {
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, egui::Sense::hover());

    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let metrics = luracs_egui_kit::layout::UiMetrics::from_ui(ui);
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
    let floating_cr =
        egui::CornerRadius::same(tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8);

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
                        let (icon_rect, _) =
                            ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                        luracs_egui_kit::widgets::paint_icon(
                            ui.painter(),
                            icon_rect,
                            luracs_egui_kit::widgets::IconId::LineChart,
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
                        luracs_egui_kit::layout::toolbar(ui, |ui| {
                            if Button::new("Import Spectrum…")
                                .icon(luracs_egui_kit::widgets::IconId::Plus.spec())
                                .variant(Variant::PRIMARY)
                                .show(ui)
                                .response
                                .clicked()
                            {
                                gui_actions.push(luracs_egui_kit::GuiAction::OpenImportDialog);
                            }
                            if Button::new("Open Data Library")
                                .icon(luracs_egui_kit::widgets::IconId::Library.spec())
                                .variant(Variant::GHOST)
                                .show(ui)
                                .response
                                .clicked()
                            {
                                gui_actions
                                    .push(luracs_egui_kit::GuiAction::OpenDataLibrary(None));
                            }
                            if Button::new("Connect Detector…")
                                .icon(luracs_egui_kit::widgets::IconId::Crosshair.spec())
                                .variant(Variant::GHOST)
                                .show(ui)
                                .response
                                .clicked()
                            {
                                gui_actions.push(luracs_egui_kit::GuiAction::OpenUsbConnect);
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

fn render_tab_strip(
    tab_order: &[String],
    current_tab: &mut Option<String>,
    ui: &mut egui::Ui,
) -> Option<String> {
    let tabs: Vec<DocumentTab<String>> = tab_order
        .iter()
        .map(|name| {
            DocumentTab::new(name.clone(), name.clone())
                .closable(true)
                .close_label(format!("Close {name}"))
        })
        .collect();

    let mut strip = DocumentTabs::new("Spectrum Tabs", &tabs);
    if let Some(selected) = current_tab.clone() {
        strip = strip.selected(selected);
    }

    let out = strip.show(ui);
    let mut close_requested = None;
    for event in out.events {
        match event {
            DocumentTabsEvent::Selected(name)
            | DocumentTabsEvent::Activated(name)
            | DocumentTabsEvent::Picked(name) => {
                *current_tab = Some(name);
            }
            DocumentTabsEvent::CloseRequested(name) => {
                close_requested = Some(name);
            }
            _ => {}
        }
    }
    close_requested
}

/// `true` when any spectrum already holds a fit for ROI `tag`.
fn roi_already_fitted(spectrum_manager: &SpectrumManager, tag: &str) -> bool {
    spectrum_manager
        .spectrum_registry
        .values()
        .any(|s| s.rois.get(tag).is_some_and(|r| r.fit.is_some()))
}

impl NuclideMatch {
    /// Formats this match as a single human-readable summary line.
    pub fn display_line(&self) -> String {
        format!(
            "{} --> {} | [{:.1} keV - {:.2} %]",
            self.alias, self.nuclide, self.energy_kev, self.intensity_percent
        )
    }
}

impl SpectrumScreen {
    /// Returns the active spectrum owner in tabbed mode, or `None` in combined mode.
    pub fn current_owner(&self) -> Option<&str> {
        match self.mode {
            PlotMode::Combined => None,
            PlotMode::Tabbed => self.current_tab.as_deref(),
        }
    }

    /// Returns `true` if the active plot currently has an open ROI edit modal.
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

    /// Matches ROIs against the nuclide library and queues emission updates.
    ///
    /// In [`PlotMode::Tabbed`], only ROIs owned by [`Self::current_tab`] and
    /// unowned ROIs are matched; in [`PlotMode::Combined`], all ROIs are
    /// matched. Returns matches sorted by intensity descending.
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

    /// Creates a new spectrum screen initialized in [`PlotMode::Combined`].
    pub fn new(render_state: Option<&RenderState>) -> Self {
        Self {
            mode: PlotMode::Combined,
            combined: SpectrumPlotState::new(render_state),
            tabs: HashMap::new(),
            tab_order: Vec::new(),
            current_tab: None,
            feature_lines: HashMap::new(),
            plot_colors: None,
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
        }
    }
    /// Handles ROI creation events by adopting the active tab as owner and
    /// triggering an initial fit when not already fitted.
    ///
    /// In tabbed mode, an unowned ROI (such as an imported ROI) adopts
    /// [`Self::current_tab`]. A `FitRoi` command is queued unless the creating
    /// command already fitted the ROI.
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
    /// Renders the spectrum screen, synchronizing tabs against `spectrum_manager`
    /// before drawing.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        settings: &Settings,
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
                    &mut commands,
                );
            }
            PlotMode::Tabbed => {
                let mut close_requested = None;
                let modal_open = self.has_open_modal();
                ui.add_enabled_ui(!modal_open, |ui| {
                    close_requested = render_tab_strip(&self.tab_order, &mut self.current_tab, ui);
                });
                if let Some(name) = close_requested {
                    self.gui_actions
                        .push_cmd(luracs_core::AppCommand::RemoveSpectrum { name });
                }
                craft_ui_widgets::display::Divider::horizontal().show(ui);

                match self.current_tab.clone() {
                    Some(current) => {
                        if let Some(state) = self.tabs.get_mut(&current) {
                            spectrum_plot::render(
                                ui,
                                state,
                                spectrum_manager,
                                roi_manager,
                                settings,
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
    /// Applies updated plot theme colors to the combined plot and all tab plots.
    pub fn retheme(&mut self, colors: &theme::ResolvedPlotColors) {
        self.combined.retheme(colors);
        for state in self.tabs.values_mut() {
            state.retheme(colors);
        }
        self.plot_colors = Some(colors.clone());
    }

    /// Broadcasts a peak-feature reference line to all plots and stores it so
    /// tabs created later inherit it.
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
    /// Switches between [`PlotMode::Combined`] and [`PlotMode::Tabbed`],
    /// clearing all ROIs and active edit drafts.
    pub fn set_mode(&mut self, mode: PlotMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;

        // INVARIANT: ROI ownership is mode-specific (`None` in Combined,
        // `Some(name)` in Tabbed), so switching modes clears all ROIs and any
        // open edit draft to prevent orphaned ownership or stranded modals.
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

    /// Reconciles `tabs`, `tab_order`, and `current_tab` with the current
    /// spectrum registry; safe to call every frame.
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

        // Remove dead tabs and queue cleanup of any ROIs they owned.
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

        // Add new tabs in alphabetical order, inheriting persistent feature lines.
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

        if self.current_tab.as_ref().is_none_or(|n| !alive.contains(n)) {
            self.current_tab = self.tab_order.first().cloned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn fit_roi_tags(actions: &[luracs_egui_kit::GuiAction]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|a| match a {
                luracs_egui_kit::GuiAction::Command(cmd) => match cmd.as_ref() {
                    luracs_core::AppCommand::FitRoi { tag, .. } => Some(tag.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn spectrum_empty_state_and_tabs_do_not_clip_at_800x600() {
        // 1. Empty state card at 800x600 must fit cleanly without clipping its action buttons.
        struct EmptyState {
            actions: luracs_egui_kit::GuiActionQueue,
            viewport_rect: egui::Rect,
        }
        let mut empty_harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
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
                    actions: luracs_egui_kit::GuiActionQueue::new(),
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
        let mut tab_harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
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

        // 0 tabs: renders cleanly without panicking.
        let mut zero_harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (tabs, cur, closed): &mut (Vec<String>, Option<String>, Option<String>)| {
                    *closed = render_tab_strip(tabs, cur, ui);
                },
                (Vec::new(), None, None),
            );
        zero_harness.run();
        assert_eq!(zero_harness.state().1, None);
        assert_eq!(zero_harness.state().2, None);

        // 1 tab: renders and handles close callback.
        let mut single_harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (tabs, cur, closed): &mut (Vec<String>, Option<String>, Option<String>)| {
                    if let Some(name) = render_tab_strip(tabs, cur, ui) {
                        *closed = Some(name);
                    }
                },
                (
                    vec!["OnlySpec".to_string()],
                    Some("OnlySpec".to_string()),
                    None,
                ),
            );
        single_harness.run();
        single_harness.get_by_label("Close OnlySpec").click();
        single_harness.run();
        assert_eq!(single_harness.state().2.as_deref(), Some("OnlySpec"));

        // Multiple tabs: selection and close callbacks both fire cleanly.
        let tabs = vec!["SpecA".to_string(), "SpecB".to_string()];
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (tabs, cur, closed): &mut (Vec<String>, Option<String>, Option<String>)| {
                    if let Some(name) = render_tab_strip(tabs, cur, ui) {
                        *closed = Some(name);
                    }
                },
                (tabs, Some("SpecA".to_string()), None),
            );
        harness.run();
        harness.get_by_label("SpecB").click();
        harness.run();
        assert_eq!(harness.state().1.as_deref(), Some("SpecB"));

        harness.get_by_label("Close SpecA").click();
        harness.run();
        assert_eq!(harness.state().2.as_deref(), Some("SpecA"));
    }
}
