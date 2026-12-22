//! Isotopics tab providing a fuzzy-searchable nuclide and decay-chain browser,
//! nuclear data info viewer, automated peak search, and a 3-pane derivative
//! diagnostic view.

use std::collections::HashMap;

use craft_color_ui::ui::{ColorPopover, PickedColor};
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::kinetics::format_half_life;
use iridium::{DataSource, DecayModeKind, Element, EmissionKind, Lang, NuclideId};
use luracs_egui_kit::theme_egui::{
    FromEguiColor as _, ResolvedPlotColorsExt as _, color32_to_srgba, srgba_to_color32,
};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher as NucleoMatcher, Utf32Str};
use rsplot::{Plot1D, YAxis};

use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics};
use luracs_egui_kit::{VLine, add_vline, apply_default_y_margins};

use luracs_core::settings::Settings;
use luracs_core::{NewRoi, NuclideLibrary, SpectrumManager};
use luracs_domain::{EmissionSummary, NuclideView};
use luracs_numerics::{PeakFinderConfig, PeakSearchDiagnostics, find_peaks_with_config};

const DEFAULT_ROW_COLOR: Color32 = Color32::from_rgb(120, 180, 255);
const MAX_MANUAL_WINDOW: usize = 1001;
/// Smallest / largest manual Savitzky-Golay window (both odd).
const MIN_MANUAL_WINDOW: usize = 5;
const ROW_HEIGHT: f32 = 30.0;

/// Allowed range of the sensitivity (σ) control.
const SENSITIVITY_RANGE: std::ops::RangeInclusive<f64> = 2.5_f64..=10.0_f64;

/// State for the 3-pane peak-search derivative/SNR diagnostic panel.
pub struct DebugViewState {
    d1_plot: Option<Plot1D>,
    d2_plot: Option<Plot1D>,
    diagnostics: Option<PeakSearchDiagnostics>,
    #[cfg(test)]
    last_plot_rects: [egui::Rect; 3],
    peaks: Option<Vec<(usize, usize, usize)>>,
    spectrum_plot: Option<Plot1D>,
    spectrum_y: Option<Vec<f64>>,
}

impl std::fmt::Debug for DebugViewState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DebugViewState")
            .field("has_diagnostics", &self.diagnostics.is_some())
            .field("peaks", &self.peaks)
            .finish_non_exhaustive()
    }
}

impl DebugViewState {
    /// Plot titles for the primary and secondary diagnostic panes.
    const fn curve_labels(&self) -> (&'static str, &'static str) {
        if let Some(diag) = &self.diagnostics
            && diag.is_multiscale()
        {
            ("Adaptive Continuum", "Multi-Scale Peak SNR")
        } else {
            ("First Derivative", "Second Derivative")
        }
    }

    fn new(render_state: Option<&RenderState>) -> Self {
        let make_plot = |rs: &RenderState, id: u64| {
            let mut plot = Plot1D::new(rs, id);
            apply_default_y_margins(&mut plot);
            plot
        };
        Self {
            d1_plot: render_state.map(|rs| make_plot(rs, 0x1002)),
            d2_plot: render_state.map(|rs| make_plot(rs, 0x1003)),
            diagnostics: None,
            #[cfg(test)]
            last_plot_rects: [egui::Rect::NOTHING; 3],
            peaks: None,
            spectrum_plot: render_state.map(|rs| make_plot(rs, 0x1001)),
            spectrum_y: None,
        }
    }

    fn render(&mut self, ui: &mut egui::Ui) {
        let (d1_label, d2_label) = self.curve_labels();
        let (d1_trace, d2_trace) = self.diagnostics.as_ref().map_or((None, None), |diag| {
            let (first, second) = diag.traces();
            (Some(first), Some(second))
        });
        let spectrum_y = self.spectrum_y.as_deref();
        let peaks = self.peaks.as_deref();
        let spectrum_plot = &mut self.spectrum_plot;
        let d1_plot = &mut self.d1_plot;
        let d2_plot = &mut self.d2_plot;

        #[cfg(test)]
        let mut rect0 = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut rect1 = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut rect2 = egui::Rect::NOTHING;

        Split::vertical("spectrum_derivatives_split")
            .resizable(true)
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |pane_ui| {
                #[cfg(test)]
                {
                    rect0 = pane_ui.max_rect();
                }
                pane_ui.label("Spectrum");
                if let Some(plot) = spectrum_plot {
                    render_one_plot(plot, spectrum_y, peaks, pane_ui);
                }
            })
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |pane_ui| {
                #[cfg(test)]
                {
                    rect1 = pane_ui.max_rect();
                }
                pane_ui.label(d1_label);
                if let Some(plot) = d1_plot {
                    render_one_plot(plot, d1_trace, peaks, pane_ui);
                }
            })
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |pane_ui| {
                #[cfg(test)]
                {
                    rect2 = pane_ui.max_rect();
                }
                pane_ui.label(d2_label);
                if let Some(plot) = d2_plot {
                    render_one_plot(plot, d2_trace, peaks, pane_ui);
                }
            })
            .show(ui);

        #[cfg(test)]
        {
            self.last_plot_rects = [rect0, rect1, rect2];
        }
    }
}

/// Nuclide browser, emission details viewer, and peak-search tab.
pub struct IsotopicsTab {
    /// Active [`PickedColor`] draft while a nuclide's color popover is open, preserving
    /// exact float channels, model values, and unpremultiplied RGB across frames.
    active_color_draft: Option<(NuclideId, PickedColor)>,
    all_rows: Vec<RowItem>,
    cached_info_id: Option<NuclideId>,
    cached_info_text: String,
    /// Per-decay-chain "all members selected" checkbox state.
    pub chain_checked: HashMap<String, bool>,
    /// State for the dockable 3-pane peak-search derivatives diagnostic view.
    pub debug: DebugViewState,
    /// Search query supporting fuzzy nuclide/element names and keV energy search.
    pub filter: String,
    /// Whether the floating filter popover menu is open.
    pub filter_menu_open: bool,
    /// Active structured filter options applied live to the nuclide list.
    pub filter_options: NuclideFilterOptions,
    filtered_rows: Vec<usize>,
    /// Outbound UI actions and core commands queued during tab interaction.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    last_filter: String,
    #[cfg(test)]
    last_filter_popover_rect: egui::Rect,
    #[cfg(test)]
    last_left_pane_rect: egui::Rect,
    /// Whether to use a fixed Savitzky-Golay window instead of multi-scale search.
    pub manual_window_enabled: bool,
    /// Per-nuclide line color, persisted across frames and deselect/reselect cycles.
    pub nuclide_colors: HashMap<NuclideId, Color32>,
    /// Target spectrum name for peak search (`None` selects the first available).
    pub search_spectrum: Option<String>,
    /// Channel count for the manual Savitzky-Golay window (odd, ≥ 5).
    pub search_window_length: usize,
    /// Nuclide whose details are shown in the info pane.
    pub selected_info: Option<NuclideId>,
    /// Detection threshold in σ (`PeakFinderConfig::sensitivity_sigma`).
    pub sensitivity_sigma: f64,
    /// Whether to attempt splitting broadened two-peak blends.
    pub split_blends: bool,
}

impl std::fmt::Debug for IsotopicsTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IsotopicsTab")
            .field("filter", &self.filter)
            .field("filter_menu_open", &self.filter_menu_open)
            .field("filter_options", &self.filter_options)
            .field("selected_info", &self.selected_info)
            .field("search_spectrum", &self.search_spectrum)
            .field("sensitivity_sigma", &self.sensitivity_sigma)
            .field("split_blends", &self.split_blends)
            .field("manual_window_enabled", &self.manual_window_enabled)
            .field("search_window_length", &self.search_window_length)
            .field("debug", &self.debug)
            .finish_non_exhaustive()
    }
}

impl IsotopicsTab {
    fn apply_peak_search_output(
        &mut self,
        result: luracs_numerics::PeakFinderResult,
        y_axis: Vec<f64>,
        x_axis: &[f64],
        active_tab_spectrum: Option<&str>,
        verbose_calculations: bool,
    ) {
        if verbose_calculations {
            tracing::info!("{}", result.log_info);
        }

        let new_rois = build_peak_rois(&result.peaks, x_axis, active_tab_spectrum);

        self.debug.spectrum_y = Some(y_axis);
        self.debug.diagnostics = Some(result.diagnostics);
        self.debug.peaks = Some(result.peaks);

        if !new_rois.is_empty() {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::AddAndFitRois(new_rois));
        }
    }

    fn clear_selected_nuclides(&mut self, spectrum_manager: &SpectrumManager) {
        let selected_ids: Vec<NuclideId> = spectrum_manager
            .nuclide_library
            .selected()
            .iter()
            .copied()
            .collect();
        for id in selected_ids {
            let color = self
                .nuclide_colors
                .get(&id)
                .copied()
                .unwrap_or(DEFAULT_ROW_COLOR);
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::TrackSelectedNuclide {
                    id,
                    show: false,
                    color: color.to_domain(),
                });
        }
        self.chain_checked.clear();
    }

    fn ensure_rows(&mut self, spectrum_manager: &SpectrumManager) {
        if !self.all_rows.is_empty() {
            return;
        }
        let mut rows: Vec<(u32, RowItem)> = Vec::new();
        for id in spectrum_manager.nuclide_library.sorted_nuclide_ids(false) {
            if let Some(nuclide) = spectrum_manager.nuclide_library.get_nuclide(id) {
                let display = nuclide_display_name(nuclide);
                let display_lower = display.to_lowercase();
                let compact_lower: String = display_lower
                    .chars()
                    .filter(|&ch| ch != '-' && ch != ' ')
                    .collect();
                let element_lower = id.element_name(Lang::En).to_lowercase();
                let source = nuclide.source();
                let half_life_s = nuclide.half_life_s().value;
                let has_gamma = nuclide.has_emission_kind(EmissionKind::Gamma);
                let has_xray = nuclide.has_emission_kind(EmissionKind::XRay);
                let has_alpha = nuclide.has_emission_kind(EmissionKind::Alpha);
                let has_beta = nuclide.has_emission_kind(EmissionKind::BetaMinus)
                    || nuclide.has_emission_kind(EmissionKind::BetaPlus);
                let has_photons = nuclide.has_photons();
                rows.push((
                    u32::from(id.a()),
                    RowItem::Nuclide {
                        compact_lower,
                        display,
                        element_lower,
                        emissions_count: nuclide.emission_count(),
                        half_life_s,
                        has_alpha,
                        has_beta,
                        has_gamma,
                        has_photons,
                        has_xray,
                        id,
                        source,
                    },
                ));
            }
        }
        for (chain_name, _root) in spectrum_manager.nuclide_library.decay_chains() {
            let mass = chain_name
                .split_once('-')
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .and_then(|mass_str| mass_str.parse::<u32>().ok())
                .unwrap_or(0);
            let compact_lower: String = chain_name
                .to_lowercase()
                .chars()
                .filter(|&ch| ch != '-' && ch != ' ')
                .collect();
            rows.push((
                mass,
                RowItem::Chain {
                    compact_lower,
                    label: format!("🔗 {chain_name}"),
                    name: (*chain_name).to_owned(),
                },
            ));
        }
        rows.sort_by_key(|&(mass, _)| mass);
        self.all_rows = rows.into_iter().map(|(_, row)| row).collect();
        self.update_filter(&spectrum_manager.nuclide_library);
    }

    /// Returns `true` while the floating nuclide filter overlay is open.
    #[must_use]
    pub const fn is_filter_overlay_open(&self) -> bool {
        self.filter_menu_open
    }

    /// Creates a new isotopics tab with default peak-search parameters and
    /// optional GPU-backed derivative diagnostic plots.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        Self {
            active_color_draft: None,
            all_rows: Vec::new(),
            cached_info_id: None,
            cached_info_text: String::new(),
            chain_checked: HashMap::new(),
            debug: DebugViewState::new(render_state),
            filter: String::new(),
            filter_menu_open: false,
            filter_options: NuclideFilterOptions::default(),
            filtered_rows: Vec::new(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            last_filter: String::new(),
            #[cfg(test)]
            last_filter_popover_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_left_pane_rect: egui::Rect::NOTHING,
            manual_window_enabled: false,
            nuclide_colors: HashMap::new(),
            search_spectrum: None,
            search_window_length: 31,
            selected_info: None,
            sensitivity_sigma: 4.0,
            split_blends: true,
        }
    }

    /// Renders the 3-pane isotopics tab (nuclide list, details, and peak search).
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        settings: &Settings,
        active_tab_spectrum: Option<&str>,
    ) {
        self.ensure_rows(spectrum_manager);
        if let Some(active) = active_tab_spectrum {
            if spectrum_manager.get_spectrum(active).is_some() {
                self.search_spectrum = Some(active.to_owned());
            } else {
                self.resolve_default_search_spectrum(spectrum_manager);
            }
        } else {
            self.resolve_default_search_spectrum(spectrum_manager);
        }

        let em_scale = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        let state_cell = std::cell::RefCell::new(&mut *self);
        Split::horizontal("isotopics_main_split")
            .resizable(true)
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.22,
                    min: 180.0,
                    max: Some(300.0_f32 * em_scale),
                },
                ScrollMode::None,
                |pane_ui| {
                    let tab = &mut **state_cell.borrow_mut();
                    #[cfg(test)]
                    {
                        tab.last_left_pane_rect = pane_ui.max_rect();
                    }
                    tab.render_nuclide_list_pane(spectrum_manager, pane_ui);
                },
            )
            .pane(SizeSpec::Fill { min: 220.0 }, ScrollMode::None, |pane_ui| {
                state_cell
                    .borrow_mut()
                    .render_info_pane(spectrum_manager, pane_ui);
            })
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.25,
                    min: 180.0,
                    max: Some(360.0_f32 * em_scale),
                },
                ScrollMode::Vertical,
                |pane_ui| {
                    state_cell.borrow_mut().render_peak_search_pane(
                        spectrum_manager,
                        roi_manager,
                        settings,
                        active_tab_spectrum,
                        pane_ui,
                    );
                },
            )
            .show(ui);
    }

    fn render_chain_row(
        &mut self,
        name: &str,
        label: &str,
        spectrum_manager: &SpectrumManager,
        ui: &mut egui::Ui,
    ) {
        let is_checked = self.chain_checked.get(name).copied().unwrap_or(false);
        let mut checked = is_checked;
        let changed = ui
            .horizontal(|row_ui| {
                Checkbox::new(Bind::bound(&mut checked))
                    .label(label.to_owned())
                    .tooltip("Toggle all members of this decay chain")
                    .show(row_ui)
                    .value()
                    .is_some()
            })
            .inner;

        if changed {
            self.chain_checked.insert(name.to_owned(), checked);
            if let Some(members) = spectrum_manager.nuclide_library.decay_chain_ids(name) {
                for id in members {
                    let color = self
                        .nuclide_colors
                        .get(&id)
                        .copied()
                        .unwrap_or(DEFAULT_ROW_COLOR);
                    self.gui_actions
                        .push_cmd(luracs_core::AppCommand::TrackSelectedNuclide {
                            id,
                            show: checked,
                            color: color.to_domain(),
                        });
                }
            }
        }
    }

    /// Renders the 3-pane spectrum derivatives diagnostic view inside a dockable panel.
    pub fn render_derivatives(&mut self, ui: &mut egui::Ui) {
        self.debug.render(ui);
    }

    fn render_filter_overlay(
        &mut self,
        ctx: &egui::Context,
        anchor: egui::Pos2,
        width: f32,
        nuclide_library: &NuclideLibrary,
        parent_enabled: bool,
    ) {
        if parent_enabled && luracs_egui_kit::chrome::consume_escape(ctx) {
            self.filter_menu_open = false;
            return;
        }

        let prev_options = self.filter_options;
        let mut force_apply = false;
        let mut close_menu = false;

        let viewport_bottom = ctx.input(egui::InputState::viewport_rect).max.y;
        let max_popover_height = (viewport_bottom - anchor.y - 16.0_f32).max(120.0_f32);
        let frame_margin: i8 = 10;
        let frame_inset = f32::from(frame_margin) * 2.0_f32;
        let scroll_max_height = (max_popover_height - frame_inset - 4.0_f32).max(80.0_f32);

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ctx);
        let floating_cr =
            egui::CornerRadius::same(crate::f32_to_u8_clamped(tokens.shape.floating_radius));
        let area_resp = egui::Area::new(egui::Id::unique("isotopics_filter_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .interactable(parent_enabled)
            .show(ctx, |area_ui| {
                area_ui.add_enabled_ui(parent_enabled, |enabled_ui| {
                    egui::Frame::NONE
                        .fill(tokens.colors.surface.panel)
                        .stroke(egui::Stroke::new(
                            tokens.shape.stroke_width,
                            tokens.colors.line.border,
                        ))
                        .corner_radius(floating_cr)
                        .shadow(egui::epaint::Shadow::NONE)
                        .inner_margin(egui::Margin::same(frame_margin))
                        .show(enabled_ui, |frame_ui| {
                            frame_ui.set_width((width - frame_inset).max(180.0_f32));
                            egui::ScrollArea::vertical()
                                .id_salt("isotopics_filter_overlay_scroll")
                                .max_height(scroll_max_height)
                                .show(frame_ui, |scroll_ui| {
                                    self.render_filter_overlay_body(
                                        scroll_ui,
                                        &tokens,
                                        nuclide_library,
                                        prev_options,
                                        &mut force_apply,
                                        &mut close_menu,
                                    );
                                });
                        });
                });
            });

        #[cfg(test)]
        {
            self.last_filter_popover_rect = area_resp.response.rect;
        }
        let _ = &area_resp;

        if force_apply {
            self.update_filter(nuclide_library);
        }
        if close_menu {
            self.filter_menu_open = false;
        }
    }

    fn render_filter_overlay_body(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &luracs_egui_kit::theme_egui::Tokens,
        nuclide_library: &NuclideLibrary,
        prev_options: NuclideFilterOptions,
        force_apply: &mut bool,
        close_menu: &mut bool,
    ) {
        ui.label(
            egui::RichText::new("NUCLIDE FILTERS")
                .small()
                .strong()
                .color(tokens.colors.text.muted),
        );
        ui.add_space(2.0);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.add_space(4.0);

        render_filter_selects(ui, tokens, &mut self.filter_options);

        ui.add_space(6.0);
        Checkbox::new(Bind::bound(&mut self.filter_options.include_isomers))
            .label("Include isomers (m)")
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.filter_options.include_chains))
            .label("Include decay chains")
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.filter_options.hide_no_emissions))
            .label("Hide nuclides without emissions")
            .show(ui);

        if self.filter_options != prev_options {
            self.update_filter(nuclide_library);
        }

        ui.add_space(6.0);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.add_space(4.0);

        ui.label(
            egui::RichText::new("Matching:")
                .small()
                .color(tokens.colors.text.muted),
        );
        ui.label(egui::RichText::new(format!("{} entries", self.filtered_rows.len())).strong());

        ui.add_space(8.0);
        ui.horizontal(|row_ui| {
            if Button::new("Reset")
                .variant(Variant::SECONDARY)
                .show(row_ui)
                .clicked()
            {
                self.filter_options = NuclideFilterOptions::default();
                self.update_filter(nuclide_library);
            }
            row_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |rtl_ui| {
                if Button::new("Apply")
                    .variant(Variant::PRIMARY)
                    .show(rtl_ui)
                    .clicked()
                {
                    *force_apply = true;
                }
                if Button::new("Close")
                    .variant(Variant::SECONDARY)
                    .show(rtl_ui)
                    .clicked()
                {
                    *close_menu = true;
                }
            });
        });
    }

    fn render_info_pane(&mut self, spectrum_manager: &SpectrumManager, ui: &mut egui::Ui) {
        if self.cached_info_id != self.selected_info || self.cached_info_text.is_empty() {
            self.cached_info_id = self.selected_info;
            self.cached_info_text = self.selected_info.map_or_else(
                || "Click a nuclide to see its details.".into(),
                |id| {
                    spectrum_manager
                        .nuclide_library
                        .get_nuclide(id)
                        .map_or_else(|| "No nuclide selected.".into(), format_nuclide_info)
                },
            );
        }

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let corner_r = crate::f32_to_u8_clamped(tokens.shape.control_radius);
        let pad_sm = crate::f32_to_i8_clamped(tokens.size.pad_sm);
        egui::Frame::new()
            .fill(tokens.colors.surface.panel)
            .stroke(egui::Stroke::new(
                tokens.shape.stroke_width,
                tokens.colors.line.border,
            ))
            .corner_radius(egui::CornerRadius::same(corner_r))
            .inner_margin(egui::Margin::same(pad_sm))
            .show(ui, |frame_ui| {
                frame_ui.set_min_size(frame_ui.available_size());
                if self.selected_info.is_none() {
                    frame_ui.centered_and_justified(|center_ui| {
                        center_ui.weak("Select a nuclide to inspect its emissions.");
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("isotopics_info_pane")
                        .auto_shrink([false, false])
                        .show(frame_ui, |scroll_ui| {
                            scroll_ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.cached_info_text).monospace(),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        });
                }
            });
    }

    fn render_nuclide_list_pane(&mut self, spectrum_manager: &SpectrumManager, ui: &mut egui::Ui) {
        let metrics = UiMetrics::from_ui(ui);
        let list_row_h = (metrics.row_h + 6.0_f32).max(ROW_HEIGHT);
        let row_h = metrics.row_h.max(26.0_f32);
        let filters_active = self.filter_options.is_active();
        let has_selected = !spectrum_manager.nuclide_library.selected().is_empty();

        let (bar_resp, search_changed, toggle_filter_menu, clear_selected) =
            self.render_nuclide_search_bar(ui, row_h, filters_active, has_selected);

        if search_changed || self.filter != self.last_filter {
            self.update_filter(&spectrum_manager.nuclide_library);
        }
        if toggle_filter_menu {
            self.filter_menu_open = !self.filter_menu_open;
        }
        if clear_selected {
            self.clear_selected_nuclides(spectrum_manager);
        }

        if self.filter_menu_open {
            let anchor = egui::pos2(
                bar_resp.response.rect.left(),
                bar_resp.response.rect.bottom() + 4.0_f32,
            );
            let popup_w = bar_resp.response.rect.width().max(230.0_f32);
            self.render_filter_overlay(
                ui.ctx(),
                anchor,
                popup_w,
                &spectrum_manager.nuclide_library,
                ui.is_enabled(),
            );
        }

        let gap_sm = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .size
            .gap_sm;
        ui.add_space(gap_sm);
        egui::ScrollArea::vertical()
            .id_salt("isotopics_nuclide_list")
            .auto_shrink([false, false])
            .show_rows(
                ui,
                list_row_h,
                self.filtered_rows.len(),
                |scroll_ui, row_range| {
                    for idx in row_range {
                        let Some(&row_idx) = self.filtered_rows.get(idx) else {
                            continue;
                        };
                        let Some(row) = self.all_rows.get(row_idx).cloned() else {
                            continue;
                        };
                        self.render_row(&row, spectrum_manager, scroll_ui);
                    }
                },
            );
    }

    fn render_nuclide_row(
        &mut self,
        id: NuclideId,
        display: &str,
        emissions_count: usize,
        spectrum_manager: &SpectrumManager,
        ui: &mut egui::Ui,
    ) {
        let is_selected = spectrum_manager.nuclide_library.selected().contains(&id);
        let stored_color = self
            .nuclide_colors
            .get(&id)
            .copied()
            .unwrap_or(DEFAULT_ROW_COLOR);

        ui.horizontal(|row_ui| {
            let mut checked = is_selected;
            let mut color = stored_color;

            let mut picked = self
                .active_color_draft
                .filter(|&(draft_id, _)| draft_id == id)
                .map_or_else(
                    || PickedColor::rgb(color32_to_srgba(color)),
                    |(_, draft)| draft,
                );
            let color_out = row_ui
                .push_id(("nuclide_color", id), |push_ui| {
                    ColorPopover::new(format!("{display} color"), Bind::bound(&mut picked))
                        .picker(|picker| picker.alpha(true))
                        .show(push_ui)
                })
                .inner;
            if color_out.open {
                self.active_color_draft = Some((id, picked));
            } else if self
                .active_color_draft
                .is_some_and(|(draft_id, _)| draft_id == id)
            {
                self.active_color_draft = None;
            }
            let color_changed = if color_out.events.is_empty() {
                false
            } else {
                let updated = srgba_to_color32(picked.color);
                if updated == color {
                    false
                } else {
                    color = updated;
                    true
                }
            };

            let check_changed = Checkbox::new(Bind::bound(&mut checked))
                .label(display.to_owned())
                .show(row_ui)
                .value()
                .is_some();

            if Button::new("ⓘ")
                .variant(if self.selected_info == Some(id) {
                    Variant::look(Emphasis::Soft, Tone::Accent)
                } else {
                    Variant::GHOST
                })
                .tooltip("Show details")
                .show(row_ui)
                .clicked()
            {
                self.selected_info = if self.selected_info == Some(id) {
                    None
                } else {
                    Some(id)
                };
            }

            if emissions_count == 0 {
                row_ui.label(egui::RichText::new("(no emissions)").italics().weak());
            }

            if color_changed {
                self.nuclide_colors.insert(id, color);
                if is_selected {
                    self.gui_actions
                        .push_cmd(luracs_core::AppCommand::TrackSelectedNuclide {
                            id,
                            show: true,
                            color: color.to_domain(),
                        });
                }
            }
            if check_changed {
                self.nuclide_colors.insert(id, color);
                self.gui_actions
                    .push_cmd(luracs_core::AppCommand::TrackSelectedNuclide {
                        id,
                        show: checked,
                        color: color.to_domain(),
                    });
            }
        });
    }

    fn render_nuclide_search_bar(
        &mut self,
        ui: &mut egui::Ui,
        row_h: f32,
        filters_active: bool,
        has_selected: bool,
    ) -> (egui::InnerResponse<()>, bool, bool, bool) {
        let mut search_changed = false;
        let mut toggle_filter_menu = false;
        let mut clear_selected = false;

        let bar_resp = ui.allocate_ui_with_layout(
            egui::vec2((ui.available_width() - 4.0_f32).max(80.0_f32), row_h),
            egui::Layout::right_to_left(egui::Align::Center),
            |bar_ui| {
                let filter_text = &mut self.filter;
                let filter_menu_open = self.filter_menu_open;
                if has_selected
                    && Button::new("Clear Selected")
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .tooltip("Clear selected nuclides")
                        .show(bar_ui)
                        .clicked()
                {
                    clear_selected = true;
                }

                let btn_label = if filter_menu_open { "×" } else { "+" };
                let variant = if filters_active && !filter_menu_open {
                    Variant::look(Emphasis::Soft, Tone::Accent)
                } else {
                    Variant::SECONDARY
                };
                if Button::new(btn_label)
                    .variant(variant)
                    .tooltip("Toggle nuclide filter menu")
                    .show(bar_ui)
                    .clicked()
                {
                    toggle_filter_menu = true;
                }

                let resp = TextField::search("Search nuclides", Bind::bound(filter_text))
                    .placeholder("Search nuclide, element, or keV...")
                    .sizing(Sizing::FillWidth)
                    .show(bar_ui);
                if resp.value().is_some() {
                    search_changed = true;
                }
            },
        );
        (bar_resp, search_changed, toggle_filter_menu, clear_selected)
    }

    fn render_peak_search_advanced(&mut self, ui: &mut egui::Ui, em_scale: f32) {
        ui.push_id("isotopics_peak_search_advanced", |push_ui| {
            craft_ui_panels::sections::Section::new("Advanced")
                .initially_open(false)
                .show(push_ui, |sec_ui, _| {
                    Checkbox::new(Bind::bound(&mut self.split_blends))
                        .label("Split blended peaks")
                        .tooltip("Try to resolve broadened two-peak blends (scintillator spectra).")
                        .show(sec_ui);
                    Checkbox::new(Bind::bound(&mut self.manual_window_enabled))
                        .label("Manual search window")
                        .tooltip(
                            "Use a fixed Savitzky-Golay window instead of the automatic \
                             multi-scale search.",
                        )
                        .show(sec_ui);
                    sec_ui.add_enabled_ui(self.manual_window_enabled, |enabled_ui| {
                        enabled_ui.horizontal(|row_ui| {
                            row_ui.label("Channels");
                            let mut wl_f = usize_to_f64(self.search_window_length);
                            if luracs_egui_kit::widgets::NumberField::new(&mut wl_f)
                                .id_salt("isotopics_manual_window_channels")
                                .range(
                                    usize_to_f64(MIN_MANUAL_WINDOW)
                                        ..=usize_to_f64(MAX_MANUAL_WINDOW),
                                )
                                .speed(1.0)
                                .fixed_decimals(0)
                                .width(84.0_f32 * em_scale)
                                .show(row_ui)
                                .on_hover_text("Odd channel count, at least 5")
                                .changed()
                            {
                                self.search_window_length =
                                    snap_odd_window(wl_f, self.search_window_length);
                            }
                        });
                    });
                });
        });
    }

    fn render_peak_search_pane(
        &mut self,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        settings: &Settings,
        active_tab_spectrum: Option<&str>,
        ui: &mut egui::Ui,
    ) {
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        ui.horizontal_wrapped(|bar_ui| {
            if Button::new("Search Peaks")
                .variant(Variant::PRIMARY)
                .show(bar_ui)
                .clicked()
            {
                self.run_peak_search(spectrum_manager, roi_manager, settings, active_tab_spectrum);
            }
            if Button::new("Auto Set Emissions")
                .variant(Variant::SECONDARY)
                .show(bar_ui)
                .clicked()
            {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::AutoSetIsotopicEmissions);
            }
            if Button::new("View Derivatives")
                .variant(Variant::SECONDARY)
                .show(bar_ui)
                .clicked()
            {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::FocusOrOpenPanel(
                        luracs_egui_kit::PanelId::SpectrumDerivatives,
                    ));
            }
        });

        self.render_peak_search_spectrum_select(ui, &tokens, spectrum_manager, active_tab_spectrum);

        let em_scale = (tokens.typography.body / 13.5_f32).max(1.0_f32);
        ui.horizontal(|row_ui| {
            row_ui.label("Sensitivity (σ)");
            luracs_egui_kit::widgets::NumberField::new(&mut self.sensitivity_sigma)
                .id_salt("isotopics_sensitivity_sigma")
                .range(SENSITIVITY_RANGE)
                .speed(0.05)
                .fixed_decimals(1)
                .width(58.0_f32 * em_scale)
                .show(row_ui)
                .on_hover_text(
                    "Detection threshold in standard deviations above the local continuum. \
                     Lower finds weaker peaks (and more false positives).",
                );
        });

        self.render_peak_search_advanced(ui, em_scale);
    }

    fn render_peak_search_spectrum_select(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &luracs_egui_kit::theme_egui::Tokens,
        spectrum_manager: &SpectrumManager,
        active_tab_spectrum: Option<&str>,
    ) {
        let mut names: Vec<(String, String)> = spectrum_manager
            .spectrum_registry
            .iter()
            .map(|(spec_key, spec)| (spec.name.clone(), spec_key.clone()))
            .collect();
        names.sort_by(|lhs, rhs| lhs.1.cmp(&rhs.1));
        let selected_name = self
            .search_spectrum
            .as_ref()
            .and_then(|sel_key| {
                names
                    .iter()
                    .find(|&(_, key)| key == sel_key)
                    .map(|(name, _)| name.clone())
            })
            .unwrap_or_else(|| "(none)".into());
        let em_scale = (tokens.typography.body / 13.5_f32).max(1.0_f32);
        let is_tabbed_synced = active_tab_spectrum.is_some();

        ui.add_space(tokens.size.gap_xs);
        let text_w = ui.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(
                    selected_name.clone(),
                    egui::FontId::proportional(tokens.typography.body),
                    tokens.colors.text.primary,
                )
                .size()
                .x
        });
        let avail_w = ui.available_width();
        let combo_w = 48.0_f32
            .mul_add(em_scale, text_w)
            .clamp(120.0_f32 * em_scale, 280.0_f32 * em_scale)
            .min(avail_w.max(120.0_f32));
        let mut render_select = |select_ui: &mut egui::Ui| {
            select_ui
                .add_enabled_ui(!is_tabbed_synced, |enabled_ui| {
                    luracs_egui_kit::widgets::CraftSelect::pairs(
                        "isotopics_search_spectrum",
                        &mut self.search_spectrum,
                        names
                            .iter()
                            .map(|(name, key)| (Some(key.clone()), name.as_str())),
                    )
                    .a11y_label("Spectrum")
                    .unlisted_label(&selected_name)
                    .width(combo_w)
                    .popup_width(combo_w.max(220.0_f32 * em_scale))
                    .show(enabled_ui);
                })
                .response
                .on_disabled_hover_text("Synced to the active spectrum tab in Tabbed mode");
        };
        if avail_w >= 72.0_f32.mul_add(em_scale, combo_w) {
            ui.horizontal(|row_ui| {
                row_ui.label("Spectrum");
                render_select(row_ui);
            });
        } else {
            ui.label("Spectrum");
            render_select(ui);
        }
    }

    fn render_row(&mut self, row: &RowItem, spectrum_manager: &SpectrumManager, ui: &mut egui::Ui) {
        match row {
            RowItem::Nuclide {
                id,
                display,
                emissions_count,
                ..
            } => self.render_nuclide_row(*id, display, *emissions_count, spectrum_manager, ui),
            RowItem::Chain { name, label, .. } => {
                self.render_chain_row(name, label, spectrum_manager, ui);
            }
        }
    }

    fn resolve_default_search_spectrum(&mut self, spectrum_manager: &SpectrumManager) {
        if let Some(name) = &self.search_spectrum
            && spectrum_manager.get_spectrum(name).is_none()
        {
            self.search_spectrum = None;
        }
        if self.search_spectrum.is_none() {
            self.search_spectrum = spectrum_manager.spectrum_registry.keys().min().cloned();
        }
    }

    /// Applies updated plot theme colors to the 3-pane derivative diagnostic plots.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.debug.spectrum_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.debug.d1_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.debug.d2_plot {
            colors.apply_to(plot);
        }
    }

    fn run_peak_search(
        &mut self,
        spectrum_manager: &SpectrumManager,
        roi_manager: &luracs_core::RoiManager,
        settings: &Settings,
        active_tab_spectrum: Option<&str>,
    ) {
        let Some(name) = self.search_spectrum.clone() else {
            tracing::warn!("Peak search: no spectrum selected");
            return;
        };
        let Some(spectrum) = spectrum_manager.get_spectrum(&name).cloned() else {
            tracing::warn!("Peak search: spectrum {name:?} not found");
            return;
        };

        let (y_axis, variance) = build_search_input(&spectrum, roi_manager.spectrum_is_bkg_sub());
        let x_axis: Vec<f64> = spectrum.x_axis.to_vec();

        let config = PeakFinderConfig {
            manual_window_length: self.manual_window_enabled.then(|| {
                snap_odd_window(
                    usize_to_f64(self.search_window_length),
                    self.search_window_length,
                )
            }),
            sensitivity_sigma: self
                .sensitivity_sigma
                .clamp(*SENSITIVITY_RANGE.start(), *SENSITIVITY_RANGE.end()),
            split_blends: self.split_blends,
            variance: variance.as_deref(),
        };

        match find_peaks_with_config(&y_axis, &x_axis, &config) {
            Ok(result) => self.apply_peak_search_output(
                result,
                y_axis,
                &x_axis,
                active_tab_spectrum,
                settings.logging.verbose_calculations,
            ),
            Err(err) => {
                tracing::warn!("Peak search failed: {err}");
            }
        }
    }

    fn update_filter(&mut self, nuclide_library: &NuclideLibrary) {
        self.last_filter.clone_from(&self.filter);
        self.filtered_rows = filter_and_rank_rows(
            &self.all_rows,
            &self.filter,
            self.filter_options,
            nuclide_library,
        );
    }
}

/// Minimum half-life threshold for filtering the nuclide browser list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MinHalfLifeFilter {
    /// Do not filter by half-life.
    #[default]
    Any,
    /// Half-life ≥ 1 day.
    OneDay,
    /// Half-life ≥ 1 hour.
    OneHour,
    /// Half-life ≥ 1 minute.
    OneMinute,
    /// Half-life ≥ 1 second.
    OneSecond,
    /// Half-life ≥ 1 year.
    OneYear,
}

impl MinHalfLifeFilter {
    const fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::OneSecond => "≥ 1 s",
            Self::OneMinute => "≥ 1 min",
            Self::OneHour => "≥ 1 hour",
            Self::OneDay => "≥ 1 day",
            Self::OneYear => "≥ 1 year",
        }
    }

    const fn min_seconds(self) -> f64 {
        match self {
            Self::Any => 0.0_f64,
            Self::OneSecond => 1.0_f64,
            Self::OneMinute => 60.0_f64,
            Self::OneHour => 3_600.0_f64,
            Self::OneDay => 86_400.0_f64,
            Self::OneYear => 31_557_600.0_f64,
        }
    }
}

/// Structured filter criteria applied to the nuclide and decay-chain browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NuclideFilterOptions {
    /// Whether nuclides with zero tabulated emissions are hidden.
    pub hide_no_emissions: bool,
    /// Whether decay-chain group rows are included.
    pub include_chains: bool,
    /// Whether metastable nuclear isomers are included.
    pub include_isomers: bool,
    /// Minimum half-life threshold.
    pub min_half_life: MinHalfLifeFilter,
    /// Required emitted radiation kind filter.
    pub radiation: RadiationFilter,
    /// Nuclear data evaluation source filter.
    pub source: SourceFilter,
}

impl NuclideFilterOptions {
    /// Returns `true` if any filter option differs from [`Self::default`].
    #[must_use]
    pub fn is_active(&self) -> bool {
        *self != Self::default()
    }
}

impl Default for NuclideFilterOptions {
    fn default() -> Self {
        Self {
            hide_no_emissions: false,
            include_chains: true,
            include_isomers: true,
            min_half_life: MinHalfLifeFilter::Any,
            radiation: RadiationFilter::All,
            source: SourceFilter::All,
        }
    }
}

/// Radiation-type filter for the nuclide browser list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RadiationFilter {
    /// Include all nuclides regardless of emission type.
    #[default]
    All,
    /// Include nuclides with alpha emissions.
    Alpha,
    /// Include nuclides with beta-minus or beta-plus emissions.
    Beta,
    /// Include nuclides with gamma emissions.
    Gamma,
    /// Include nuclides with gamma or X-ray photon emissions.
    Photons,
    /// Include nuclides with X-ray emissions.
    XRay,
}

impl RadiationFilter {
    const fn label(self) -> &'static str {
        match self {
            Self::All => "All radiations",
            Self::Photons => "Photons (γ / X-ray)",
            Self::Gamma => "Gamma (γ)",
            Self::XRay => "X-ray",
            Self::Alpha => "Alpha (α)",
            Self::Beta => "Beta (β⁻ / β⁺)",
        }
    }
}

/// Nuclear data source filter for the nuclide browser list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SourceFilter {
    /// Include all loaded nuclides across all datasets.
    #[default]
    All,
    /// Include only LNHB/DDEP evaluated nuclides.
    DdepOnly,
    /// Include DDEP and ENSDF evaluated nuclides with emissions.
    EnsdfWithEmissions,
}

impl SourceFilter {
    const fn label(self) -> &'static str {
        match self {
            Self::All => "All (4,170)",
            Self::DdepOnly => "LNHB / DDEP (Common)",
            Self::EnsdfWithEmissions => "Evaluated (DDEP + ENSDF)",
        }
    }
}

#[derive(Clone, Debug)]
enum RowItem {
    Chain {
        compact_lower: String,
        label: String,
        name: String,
    },
    Nuclide {
        compact_lower: String,
        display: String,
        element_lower: String,
        emissions_count: usize,
        half_life_s: f64,
        has_alpha: bool,
        has_beta: bool,
        has_gamma: bool,
        has_photons: bool,
        has_xray: bool,
        id: NuclideId,
        source: DataSource,
    },
}

fn build_peak_rois(
    peaks: &[(usize, usize, usize)],
    x_axis: &[f64],
    active_tab_spectrum: Option<&str>,
) -> Vec<NewRoi> {
    let owner = active_tab_spectrum.map(str::to_owned);
    peaks
        .iter()
        .filter_map(|&(left, _centre, right)| {
            let lower = x_axis.get(left).copied()?;
            let upper = x_axis.get(right).copied()?;
            let mut new_roi = NewRoi::new(lower, upper);
            new_roi.owner_spectrum.clone_from(&owner);
            Some(new_roi)
        })
        .collect()
}

/// Build the peak-search input (`y`, optional per-channel variance) in
/// count space.
///
/// With `bkg_sub` and a usable background this is the live-time-scaled net
/// spectrum `fg - s·bg` with `Var = fg + s²·bg`, `s = fg_lt / bg_lt` (the
/// same scaling as the Gaussian fitter's `prepare_fit_data`). Otherwise —
/// including a missing background or non-positive live times — it falls back
/// to raw foreground counts with no variance (Poisson assumed downstream).
fn build_search_input(
    spectrum: &luracs_domain::Spectrum,
    bkg_sub: bool,
) -> (Vec<f64>, Option<Vec<f64>>) {
    let Some(fg) = spectrum.foreground.as_ref() else {
        return (vec![0.0_f64; spectrum.channels], None);
    };
    let fg_y = fg.y_axis.to_vec();
    if !bkg_sub {
        return (fg_y, None);
    }
    match spectrum.background.as_ref() {
        Some(bg)
            if fg.live_time > 0.0_f64
                && bg.live_time > 0.0_f64
                && bg.y_axis.len() == fg_y.len() =>
        {
            let scale = fg.live_time / bg.live_time;
            let scale_sq = scale * scale;
            let (y_net, var): (Vec<f64>, Vec<f64>) = fg_y
                .iter()
                .zip(bg.y_axis.iter())
                .map(|(&fg_val, &bg_val)| {
                    (
                        bg_val.mul_add(-scale, fg_val),
                        bg_val.max(0.0_f64).mul_add(scale_sq, fg_val.max(0.0_f64)),
                    )
                })
                .unzip();
            (y_net, Some(var))
        }
        Some(_) => {
            tracing::warn!(
                "Peak search: background unusable (live time or length mismatch); \
                 searching foreground counts"
            );
            (fg_y, None)
        }
        None => (fg_y, None),
    }
}

fn f64_to_u16_clamped(val: f64, lo: u16, hi: u16) -> u16 {
    let clamped = val.clamp(f64::from(lo), f64::from(hi));
    let mut out = 0_u16;
    for bit in (0_u8..16_u8).rev() {
        let candidate = out | (1_u16 << bit);
        if f64::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out.clamp(lo, hi)
}

/// Filter and relevance-rank rows for the Isotopics search bar using `nucleo-matcher`
/// (Helix editor's fuzzy matcher) combined with structured filters, nuclear-domain boosts,
/// and keV energy search.
fn filter_and_rank_rows(
    all_rows: &[RowItem],
    raw_query: &str,
    opts: NuclideFilterOptions,
    nuclide_library: &NuclideLibrary,
) -> Vec<usize> {
    let query = raw_query.trim();
    if query.is_empty() {
        return all_rows
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| row_matches_options(row, opts).then_some(idx))
            .collect();
    }

    // 1. Energy search mode (e.g. "661.7", "662 kev", "@59.5", "1460")
    if let Some((target_kev, half_width)) = parse_energy_query(query) {
        return rank_energy_query_rows(all_rows, opts, nuclide_library, target_kev, half_width);
    }

    // 2. Nuclide / element / chain fuzzy search powered by `nucleo-matcher`
    let parsed_id = NuclideId::parse(query).ok();
    let parsed_element = Element::from_name_or_symbol(query);
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let mut matcher = NucleoMatcher::new(NucleoConfig::DEFAULT);
    let mut buf = Vec::new();

    // Sort key: (tier, non_ddep, no_photons, Reverse(nucleo_score), original_idx)
    let mut scored: Vec<(u8, u8, u8, std::cmp::Reverse<u32>, usize)> = Vec::new();
    for (idx, row) in all_rows.iter().enumerate() {
        if !row_matches_options(row, opts) {
            continue;
        }
        match row {
            RowItem::Nuclide {
                id,
                display,
                compact_lower,
                element_lower,
                source,
                has_photons,
                ..
            } => {
                let non_ddep = u8::from(*source != DataSource::Ddep);
                let no_photons = u8::from(!*has_photons);

                if parsed_id == Some(*id) {
                    scored.push((0, non_ddep, no_photons, std::cmp::Reverse(u32::MAX), idx));
                    continue;
                }
                if parsed_element == Some(id.element()) {
                    scored.push((
                        1,
                        non_ddep,
                        no_photons,
                        std::cmp::Reverse(u32::from(u16::MAX.saturating_sub(id.a()))),
                        idx,
                    ));
                    continue;
                }

                let s1 = pattern.score(Utf32Str::new(display, &mut buf), &mut matcher);
                let s2 = pattern.score(Utf32Str::new(compact_lower, &mut buf), &mut matcher);
                let s3 = pattern.score(Utf32Str::new(element_lower, &mut buf), &mut matcher);
                if let Some(best) = [s1, s2, s3].into_iter().flatten().max() {
                    scored.push((2, non_ddep, no_photons, std::cmp::Reverse(best), idx));
                }
            }
            RowItem::Chain {
                name,
                compact_lower,
                ..
            } => {
                let s1 = pattern.score(Utf32Str::new(name, &mut buf), &mut matcher);
                let s2 = pattern.score(Utf32Str::new(compact_lower, &mut buf), &mut matcher);
                if let Some(best) = [s1, s2].into_iter().flatten().max() {
                    scored.push((2, 0, 0, std::cmp::Reverse(best), idx));
                }
            }
        }
    }

    scored.sort_unstable();
    scored.into_iter().map(|(_, _, _, _, idx)| idx).collect()
}

fn append_embedded_nuclide_details(
    lines: &mut Vec<String>,
    id: NuclideId,
    nuclide: NuclideView<'_>,
) {
    let Some(rec) = nuclide.as_embedded() else {
        return;
    };
    if !id.is_ground_state() {
        let ex = rec.excitation_kev();
        if ex.value.is_finite() && ex.value > 0.0_f64 {
            lines.push(format!("Excitation Energy = {:.2} keV", ex.value));
        }
    }
    if let Some(ab) = rec.natural_abundance_pct() {
        lines.push(format!("Natural Abundance = {:.4}%", ab.value));
    }
    if let Some(qty) = rec.q_beta_minus_kev()
        && qty.value > 0.0_f64
    {
        lines.push(format!("Q(β-) = {:.2} keV", qty.value));
    }
    if let Some(qty) = rec.q_alpha_kev()
        && qty.value > 0.0_f64
    {
        lines.push(format!("Q(α) = {:.2} keV", qty.value));
    }
    if let Some(qty) = rec.q_ec_kev()
        && qty.value > 0.0_f64
    {
        lines.push(format!("Q(EC) = {:.2} keV", qty.value));
    }
    let gamma_const = rec.gamma_constant();
    if gamma_const > 0.0_f64 {
        lines.push(format!(
            "Gamma Constant (Γ20) = {gamma_const:.4} µGy·m²/(h·MBq)"
        ));
    }
    let mean_e = rec.mean_energies_kev();
    if mean_e.total_kev > 0.0_f64 {
        lines.push(format!(
            "Mean Energy / Decay = {:.2} keV (photons: {:.2} keV)",
            mean_e.total_kev,
            mean_e.photon_kev()
        ));
    }
    if let Some(xs) = rec.thermal_absorption_barns() {
        lines.push(format!("Thermal Neutron σ_abs = {:.4} b", xs.value));
    }
}

fn format_emissions(emissions: &[EmissionSummary]) -> String {
    let mut lines = vec![
        format!(
            "{:>12} | {:>14} | {:>6}",
            "Energy (keV)", "Intensity (%)", "Type"
        ),
        "-".repeat(40),
    ];
    for em in emissions {
        let energy = em.energy_kev.value;
        let intensity = em.intensity_pct.value;
        let kind_sym = em.kind.map_or("", EmissionKind::symbol);
        lines.push(format!("{energy:12.4} | {intensity:14.2} | {kind_sym:>6}"));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn format_nuclide_info(nuclide: NuclideView<'_>) -> String {
    let id = nuclide.id();
    let title = format!("| {} | {} |", nuclide.element().symbol(), id.to_name());
    let sep = "=".repeat(title.chars().count());
    let mut lines = vec![
        sep.clone(),
        title,
        sep,
        format!(
            "Half-Life = {}",
            format_half_life(nuclide.half_life_s().value)
        ),
        format!("Z = {}, N = {}, A = {}", id.z(), id.n(), id.a()),
    ];

    append_embedded_nuclide_details(&mut lines, id, nuclide);

    lines.push(String::new());
    lines.push("Emissions:".to_owned());
    let mut out = lines.join("\n");
    out.push('\n');
    out.push_str(&format_emissions(&nuclide.emissions()));

    let mut tail = vec![
        String::new(),
        String::new(),
        "Daughter Products:".to_owned(),
    ];
    for (daughter, decay_mode, branching) in nuclide.daughters() {
        let parsed = DecayModeKind::parse(decay_mode);
        let mode = if parsed == DecayModeKind::Other {
            decay_mode.to_owned()
        } else {
            parsed.to_string()
        };
        tail.push(format!("{mode} {} {branching:.4}%", daughter.to_name()));
    }
    tail.push(String::new());
    tail.push(String::new());
    tail.push(format!("Source: {}", nuclide.citation()));
    tail.push("(see bibliography)".to_owned());
    tail.push(String::new());
    out.push_str(&tail.join("\n"));
    out
}

fn nuclide_display_name(nuclide: NuclideView<'_>) -> String {
    nuclide.id().to_name()
}

/// Parses an energy query into `(energy_kev, half_width_kev)`.
///
/// Matches:
/// - Explicit prefix: `@661.7`, `~662`, `@59.5`
/// - Explicit unit suffix: `662 kev`, `661.7kev`, `59.5 keV`
/// - Bare decimal number (e.g. `59.5`, `661.7`, `1332.5`) or bare integer `> 300`
///   (above the highest nuclear mass number `A = 294`, e.g. `662`, `1460`, `2614`).
fn parse_energy_query(raw: &str) -> Option<(f64, f64)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let explicit_prefix = lower.starts_with('@') || lower.starts_with('~');
    let after_prefix = lower.trim_start_matches(['@', '~']).trim();
    let explicit_unit = after_prefix.ends_with("kev");
    let num_str = after_prefix
        .strip_suffix("kev")
        .unwrap_or(after_prefix)
        .trim();

    let energy = num_str.parse::<f64>().ok()?;
    if !energy.is_finite() || energy <= 0.0_f64 {
        return None;
    }
    let is_decimal = num_str.contains('.');
    if !(explicit_prefix || explicit_unit || is_decimal || energy > 300.0_f64) {
        return None;
    }
    let half_width = if is_decimal {
        (energy * 0.008_f64).clamp(1.5_f64, 5.0_f64)
    } else {
        (energy * 0.015_f64).clamp(3.0_f64, 15.0_f64)
    };
    Some((energy, half_width))
}

fn rank_energy_query_rows(
    all_rows: &[RowItem],
    opts: NuclideFilterOptions,
    nuclide_library: &NuclideLibrary,
    target_kev: f64,
    half_width: f64,
) -> Vec<usize> {
    let hits = nuclide_library.emissions_in_window(target_kev, half_width, Some(0.5_f64), true);
    let mut best_by_id: HashMap<NuclideId, f64> = HashMap::new();
    for (nuclide, source, emission) in hits {
        let dist_norm = (emission.energy_kev.value - target_kev).abs() / half_width;
        let inten_bonus =
            (emission.intensity_pct.value.clamp(0.0_f64, 200.0_f64) / 100.0_f64).sqrt();
        let ddep_bonus = if source == DataSource::Ddep {
            0.0_f64
        } else {
            0.6_f64
        };
        let score = 0.55_f64.mul_add(-inten_bonus, dist_norm) + ddep_bonus;
        best_by_id
            .entry(nuclide)
            .and_modify(|prev| {
                if score < *prev {
                    *prev = score;
                }
            })
            .or_insert(score);
    }
    let mut scored: Vec<(f64, usize)> = all_rows
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            if !row_matches_options(row, opts) {
                return None;
            }
            match row {
                RowItem::Nuclide { id, .. } => best_by_id.get(id).map(|&score| (score, idx)),
                RowItem::Chain { .. } => None,
            }
        })
        .collect();
    scored.sort_by(|lhs, rhs| lhs.0.total_cmp(&rhs.0).then_with(|| lhs.1.cmp(&rhs.1)));
    scored.into_iter().map(|(_, idx)| idx).collect()
}

fn render_filter_selects(
    ui: &mut egui::Ui,
    tokens: &luracs_egui_kit::theme_egui::Tokens,
    options: &mut NuclideFilterOptions,
) {
    ui.label(
        egui::RichText::new("Dataset")
            .small()
            .color(tokens.colors.text.muted),
    );
    luracs_egui_kit::widgets::CraftSelect::pairs(
        "isotopics_filter_source",
        &mut options.source,
        [
            SourceFilter::All,
            SourceFilter::DdepOnly,
            SourceFilter::EnsdfWithEmissions,
        ]
        .into_iter()
        .map(|opt| (opt, opt.label())),
    )
    .a11y_label("Dataset")
    .width(ui.available_width())
    .show(ui);

    ui.add_space(6.0);

    ui.label(
        egui::RichText::new("Radiation")
            .small()
            .color(tokens.colors.text.muted),
    );
    luracs_egui_kit::widgets::CraftSelect::pairs(
        "isotopics_filter_radiation",
        &mut options.radiation,
        [
            RadiationFilter::All,
            RadiationFilter::Photons,
            RadiationFilter::Gamma,
            RadiationFilter::XRay,
            RadiationFilter::Alpha,
            RadiationFilter::Beta,
        ]
        .into_iter()
        .map(|opt| (opt, opt.label())),
    )
    .a11y_label("Radiation")
    .width(ui.available_width())
    .show(ui);

    ui.add_space(6.0);

    ui.label(
        egui::RichText::new("Min Half-Life")
            .small()
            .color(tokens.colors.text.muted),
    );
    luracs_egui_kit::widgets::CraftSelect::pairs(
        "isotopics_filter_halflife",
        &mut options.min_half_life,
        [
            MinHalfLifeFilter::Any,
            MinHalfLifeFilter::OneSecond,
            MinHalfLifeFilter::OneMinute,
            MinHalfLifeFilter::OneHour,
            MinHalfLifeFilter::OneDay,
            MinHalfLifeFilter::OneYear,
        ]
        .into_iter()
        .map(|opt| (opt, opt.label())),
    )
    .a11y_label("Min Half-Life")
    .width(ui.available_width())
    .show(ui);
}

fn render_one_plot(
    plot: &mut Plot1D,
    y_data: Option<&[f64]>,
    peaks: Option<&[(usize, usize, usize)]>,
    ui: &mut egui::Ui,
) {
    plot.clear();
    plot.set_graph_y_label("", YAxis::Left);
    plot.set_x_min_pos(Some(0.0_f64));

    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    if let Some(y_vals) = y_data {
        let x_vals: Vec<f64> = (0..y_vals.len()).map(usize_to_f64).collect();
        plot.add_curve(&x_vals, y_vals, tokens.colors.text.primary);
    }
    if let Some(peak_list) = peaks {
        let (left_col, center_col, right_col) = if tokens.dark_mode {
            (Color32::RED, Color32::LIGHT_BLUE, Color32::GREEN)
        } else {
            (
                tokens.colors.status.error,
                tokens.colors.accent.accent,
                tokens.colors.status.success,
            )
        };
        for &(left_ch, center_ch, right_ch) in peak_list {
            for (x_pos, color) in [
                (usize_to_f64(left_ch), left_col),
                (usize_to_f64(center_ch), center_col),
                (usize_to_f64(right_ch), right_col),
            ] {
                add_vline(plot, VLine::solid(x_pos, color, 1.5));
            }
        }
    }
    plot.show(ui);
}

fn row_matches_options(row: &RowItem, opts: NuclideFilterOptions) -> bool {
    match row {
        RowItem::Chain { .. } => opts.include_chains,
        RowItem::Nuclide {
            id,
            source,
            half_life_s,
            has_photons,
            has_gamma,
            has_xray,
            has_alpha,
            has_beta,
            emissions_count,
            ..
        } => {
            if !opts.include_isomers && !id.is_ground_state() {
                return false;
            }
            if opts.hide_no_emissions && *emissions_count == 0 {
                return false;
            }
            match opts.source {
                SourceFilter::All => {}
                SourceFilter::DdepOnly => {
                    if *source != DataSource::Ddep {
                        return false;
                    }
                }
                SourceFilter::EnsdfWithEmissions => {
                    if !matches!(
                        *source,
                        DataSource::Ddep | DataSource::Ensdf | DataSource::Icrp107
                    ) {
                        return false;
                    }
                }
            }
            match opts.radiation {
                RadiationFilter::All => {}
                RadiationFilter::Photons => {
                    if !*has_photons {
                        return false;
                    }
                }
                RadiationFilter::Gamma => {
                    if !*has_gamma {
                        return false;
                    }
                }
                RadiationFilter::XRay => {
                    if !*has_xray {
                        return false;
                    }
                }
                RadiationFilter::Alpha => {
                    if !*has_alpha {
                        return false;
                    }
                }
                RadiationFilter::Beta => {
                    if !*has_beta {
                        return false;
                    }
                }
            }
            let min_hl = opts.min_half_life.min_seconds();
            !(min_hl > 0.0_f64 && (half_life_s.is_nan() || *half_life_s < min_hl))
        }
    }
}

/// Snap a dragged/typed window length to an odd value in
/// `MIN_MANUAL_WINDOW..=MAX_MANUAL_WINDOW`, rounding in the direction the
/// user moved (so stepping down from 7 lands on 5, not back on 7).
fn snap_odd_window(requested: f64, previous: usize) -> usize {
    let lo_u16 = u16::try_from(MIN_MANUAL_WINDOW).unwrap_or(5);
    let hi_u16 = u16::try_from(MAX_MANUAL_WINDOW).unwrap_or(1001);
    let prev_f = usize_to_f64(previous);
    let val = if requested.is_finite() {
        requested.clamp(f64::from(lo_u16), f64::from(hi_u16))
    } else {
        prev_f
    };
    let rounded = if val < prev_f {
        val.floor()
    } else {
        val.ceil()
    };
    let mut win = usize::from(f64_to_u16_clamped(rounded, lo_u16, hi_u16));
    if win.is_multiple_of(2) {
        if val < prev_f {
            win = win.saturating_sub(1);
        } else {
            win = win.saturating_add(1);
        }
    }
    win.clamp(MIN_MANUAL_WINDOW, MAX_MANUAL_WINDOW)
}

fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;
    use luracs_core::ForegroundInput;
    use luracs_core::settings::{PathOverrides, Paths};
    use luracs_core::theme::ColorScheme;
    use luracs_domain::{Spectrum, SpectrumData};
    use ndarray::Array1;

    use super::*;

    type IsotopicsHarnessState = (
        IsotopicsTab,
        SpectrumManager,
        luracs_core::RoiManager,
        Settings,
        Option<String>,
    );

    #[test]
    fn build_search_input_count_space_bkg_sub() {
        // fg_lt / bg_lt = 2 → y = fg - 2·bg, var = fg + 4·bg.
        let spec = spectrum_with(
            (vec![100.0_f64, 50.0_f64, 10.0_f64], 20.0_f64),
            Some((vec![10.0_f64, 5.0_f64, 8.0_f64], 10.0_f64)),
        );
        let (y_net, var) = build_search_input(&spec, true);
        assert_eq!(y_net, vec![80.0_f64, 40.0_f64, -6.0_f64]);
        assert_eq!(var, Some(vec![140.0_f64, 70.0_f64, 42.0_f64]));

        // Not background-subtracting: raw foreground counts, no variance.
        let (y_raw, var_raw) = build_search_input(&spec, false);
        assert_eq!(y_raw, vec![100.0_f64, 50.0_f64, 10.0_f64]);
        assert!(var_raw.is_none());
    }

    #[test]
    fn build_search_input_missing_or_bad_background_falls_back() {
        let spec_no_bg = spectrum_with((vec![3.0_f64, 4.0_f64], 5.0_f64), None);
        let (y_vals, var) = build_search_input(&spec_no_bg, true);
        assert_eq!(y_vals, vec![3.0_f64, 4.0_f64]);
        assert!(var.is_none());

        // Zero background live time cannot be scaled.
        let spec_zero_lt = spectrum_with(
            (vec![3.0_f64, 4.0_f64], 5.0_f64),
            Some((vec![1.0_f64, 1.0_f64], 0.0_f64)),
        );
        let (y_zero, var_zero) = build_search_input(&spec_zero_lt, true);
        assert_eq!(y_zero, vec![3.0_f64, 4.0_f64]);
        assert!(var_zero.is_none());
    }

    #[test]
    fn isotopics_clear_selected_clears_selection_and_fits_pane() {
        let (dir, mut spec_mgr, roi_mgr, settings) = make_test_env("clear_selected");
        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        let co60 = NuclideId::from_name("Co-60").unwrap();
        spec_mgr
            .nuclide_library
            .track_selected_nuclide(cs137, true, DEFAULT_ROW_COLOR.to_domain());
        spec_mgr
            .nuclide_library
            .track_selected_nuclide(co60, true, DEFAULT_ROW_COLOR.to_domain());
        assert_eq!(spec_mgr.nuclide_library.selected().len(), 2);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab, s_mgr, r_mgr, app_settings): &mut (
                    IsotopicsTab,
                    SpectrumManager,
                    luracs_core::RoiManager,
                    Settings,
                )| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::CentralPanel::default().show(ui, |panel_ui| {
                        tab.render(panel_ui, s_mgr, r_mgr, app_settings, None);
                    });
                },
                (IsotopicsTab::new(None), spec_mgr, roi_mgr, settings),
            );

        harness.run();

        let clear_rect = harness.get_by_label("Clear Selected").rect();
        let left_pane_rect = harness.state().0.last_left_pane_rect;
        assert!(
            left_pane_rect.is_positive(),
            "left pane rect should be recorded"
        );
        assert!(
            clear_rect.max.x <= left_pane_rect.max.x + 1.0,
            "Clear Selected button ({clear_rect:?}) overflowed left pane ({left_pane_rect:?})"
        );

        harness.get_by_label("Clear Selected").click();
        harness.run();

        let actions = harness.state_mut().0.gui_actions.drain();
        for action in actions {
            if let luracs_egui_kit::GuiAction::Command(cmd) = action {
                harness.state_mut().1.handle_command(&cmd, false);
            }
        }
        assert!(
            harness.state().1.nuclide_library.selected().is_empty(),
            "clicking Clear Selected must clear all selected nuclides"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn isotopics_derivatives_splits_three_plots_proportionally() {
        let (dir, _sm, _roi_mgr, _settings) = make_test_env("derivatives_split");
        let tab = IsotopicsTab::new(None);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(860.0, 620.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, tab_state: &mut IsotopicsTab| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::CentralPanel::default().show(ui, |panel_ui| {
                        tab_state.render_derivatives(panel_ui);
                    });
                },
                tab,
            );

        harness.run();

        let rects = harness.state().debug.last_plot_rects;
        for (idx, rect) in rects.iter().enumerate() {
            assert!(
                rect.height() > 100.0,
                "derivative plot {idx} must have positive proportional height, got {rect:?}"
            );
        }
        let [rect0, rect1, rect2] = rects;
        let h0 = rect0.height();
        let h1 = rect1.height();
        let h2 = rect2.height();
        assert!(
            (h0 - h1).abs() <= 1.0 && (h1 - h2).abs() <= 1.0,
            "derivative plots must have equal heights, got [{h0}, {h1}, {h2}]"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn isotopics_filter_popover_clamps_to_viewport_height() {
        let (dir, spec_mgr, roi_mgr, settings) = make_test_env("filter_popover");
        let mut tab = IsotopicsTab::new(None);
        tab.filter_menu_open = true;

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab_state, s_mgr, r_mgr, app_settings): &mut (
                    IsotopicsTab,
                    SpectrumManager,
                    luracs_core::RoiManager,
                    Settings,
                )| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::CentralPanel::default().show(ui, |panel_ui| {
                        // Simulate Isotopics living in the bottom dock of a 600px viewport.
                        panel_ui.add_space(320.0);
                        tab_state.render(panel_ui, s_mgr, r_mgr, app_settings, None);
                    });
                },
                (tab, spec_mgr, roi_mgr, settings),
            );

        harness.run();

        let popover_rect = harness.state().0.last_filter_popover_rect;
        assert!(
            popover_rect.is_positive(),
            "filter popover should have positive size"
        );
        assert!(
            popover_rect.min.y >= 320.0,
            "filter popover ({popover_rect:?}) should stay anchored below search bar instead of overflowing and shifting upward"
        );
        assert!(
            popover_rect.max.y <= 600.0,
            "filter popover bottom ({}) must stay inside 600px viewport",
            popover_rect.max.y
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn isotopics_tab_kittest_filter_info_and_peak_search() {
        let (dir, mut spec_mgr, roi_mgr, settings) = make_test_env("ui");
        spec_mgr
            .create_spectrum("IsoSpec", 120, None, false)
            .unwrap();
        let y_axis: Array1<f64> = (0_u32..120_u32)
            .map(|idx| {
                let delta = f64::from(idx) - 60.0_f64;
                400.0_f64.mul_add((-0.5_f64 * delta * delta / 9.0_f64).exp(), 5.0_f64)
            })
            .collect();
        spec_mgr
            .set_foreground_spectrum(
                "IsoSpec",
                ForegroundInput::Raw(SpectrumData {
                    y_axis,
                    channels: 120,
                    total_counts: 1000,
                    live_time: 10.0,
                    real_time: Some(10.0_f64),
                    avg_dose_rate: None,
                    avg_cps: None,
                    start_date: None,
                    end_date: None,
                    spectrum_name: None,
                    instrument: None,
                }),
            )
            .unwrap();

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (tab, s_mgr, r_mgr, app_settings, active_tab): &mut IsotopicsHarnessState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    tab.render(ui, s_mgr, r_mgr, app_settings, active_tab.as_deref());
                },
                (IsotopicsTab::new(None), spec_mgr, roi_mgr, settings, None),
            );

        verify_filter_info_and_emissions(&mut harness);
        verify_peak_search_and_derivatives(&mut harness);
        verify_tabbed_mode_sync(&mut harness);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn row_item_filter() {
        let lib = NuclideLibrary::from_embedded_all();
        let rows = [
            mk_test_nuclide_row("Am-241", DataSource::Ddep, 1.37e10_f64, true, true), // 0
            mk_test_nuclide_row("Cs-137", DataSource::Ddep, 9.47e8_f64, true, false), // 1
            mk_test_nuclide_row("Ba-137m", DataSource::Ddep, 153.0_f64, true, false), // 2
            mk_test_nuclide_row("Co-47", DataSource::Nubase, 0.05_f64, false, false), // 3
            mk_test_nuclide_row("Co-60", DataSource::Ddep, 1.66e8_f64, true, false),  // 4
            RowItem::Chain {
                compact_lower: "th232chain".into(),
                label: "🔗 Th-232 -- Chain".into(),
                name: "Th-232 -- Chain".into(),
            }, // 5
        ];
        let def = NuclideFilterOptions::default();

        // Empty filter returns all
        assert_eq!(filter_and_rank_rows(&rows, "", def, &lib).len(), 6);

        // Structured filters: DDEP only, no isomers, alpha only, min half-life >= 1 day
        let ddep_no_iso = NuclideFilterOptions {
            source: SourceFilter::DdepOnly,
            include_isomers: false,
            include_chains: false,
            ..def
        };
        assert_eq!(
            filter_and_rank_rows(&rows, "", ddep_no_iso, &lib),
            vec![0, 1, 4]
        );

        let alpha_only = NuclideFilterOptions {
            radiation: RadiationFilter::Alpha,
            include_chains: false,
            ..def
        };
        assert_eq!(filter_and_rank_rows(&rows, "", alpha_only, &lib), vec![0]);

        let long_lived = NuclideFilterOptions {
            min_half_life: MinHalfLifeFilter::OneDay,
            include_chains: false,
            ..def
        };
        assert_eq!(
            filter_and_rank_rows(&rows, "", long_lived, &lib),
            vec![0, 1, 4]
        );

        // Flexible notation: "cs137", "137cs", "ba137m" all put exact match first
        assert_eq!(
            filter_and_rank_rows(&rows, "cs137", def, &lib)
                .first()
                .copied(),
            Some(1)
        );
        assert_eq!(
            filter_and_rank_rows(&rows, "137cs", def, &lib)
                .first()
                .copied(),
            Some(1)
        );
        assert_eq!(
            filter_and_rank_rows(&rows, "ba137m", def, &lib)
                .first()
                .copied(),
            Some(2)
        );

        // Element name search (US & UK spelling)
        assert_eq!(filter_and_rank_rows(&rows, "cesium", def, &lib), vec![1]);
        assert_eq!(filter_and_rank_rows(&rows, "caesium", def, &lib), vec![1]);

        // DDEP ranking: "co" puts Co-60 (DDEP) ahead of exotic Co-47
        let co_hits = filter_and_rank_rows(&rows, "co", def, &lib);
        assert_eq!(co_hits.first().copied(), Some(4));
        assert!(co_hits.contains(&3));

        // Fuzzy subsequence match: "c137" -> Cs-137, "th232c" -> Th-232 -- Chain
        assert_eq!(
            filter_and_rank_rows(&rows, "c137", def, &lib)
                .first()
                .copied(),
            Some(1)
        );
        assert_eq!(
            filter_and_rank_rows(&rows, "th232c", def, &lib)
                .first()
                .copied(),
            Some(5)
        );

        // Energy search: "661.7" and "662 kev" find Cs-137 / Ba-137m; "@59.5" finds Am-241
        let e662 = filter_and_rank_rows(&rows, "661.7", def, &lib);
        assert!(e662.contains(&1) && e662.contains(&2));
        let e662_kev = filter_and_rank_rows(&rows, "662 kev", def, &lib);
        assert!(e662_kev.contains(&1));
        let e59 = filter_and_rank_rows(&rows, "@59.5", def, &lib);
        assert_eq!(e59.first().copied(), Some(0));
    }

    #[test]
    fn snap_odd_window_bounds() {
        // Already odd and in range: unchanged.
        assert_eq!(snap_odd_window(31.0_f64, 31), 31);
        // Stepping up/down from an odd value lands on the next odd value.
        assert_eq!(snap_odd_window(32.0_f64, 31), 33);
        assert_eq!(snap_odd_window(30.0_f64, 31), 29);
        assert_eq!(snap_odd_window(6.0_f64, 7), 5);
        // Never below 5 (no 3, no even numbers), never above 1001.
        assert_eq!(snap_odd_window(3.0_f64, 5), 5);
        assert_eq!(snap_odd_window(4.0_f64, 5), 5);
        assert_eq!(snap_odd_window(0.0_f64, 31), 5);
        assert_eq!(snap_odd_window(1002.0_f64, 1001), 1001);
        assert_eq!(snap_odd_window(5000.0_f64, 31), 1001);
        // Fractional drag values round in the direction of travel.
        assert_eq!(snap_odd_window(31.4_f64, 31), 33);
        assert_eq!(snap_odd_window(30.6_f64, 31), 29);
        assert_eq!(snap_odd_window(f64::NAN, 31), 31);
        for prev in (5_usize..=1001_usize).step_by(2) {
            let prev_f = usize_to_f64(prev);
            for req in [prev_f - 1.0_f64, prev_f + 1.0_f64, prev_f] {
                let snapped = snap_odd_window(req, prev);
                assert!(
                    snapped % 2 == 1 && (5..=1001).contains(&snapped),
                    "{req} from {prev} -> {snapped}"
                );
            }
        }
    }

    fn make_test_env(
        suffix: &str,
    ) -> (
        std::path::PathBuf,
        SpectrumManager,
        luracs_core::RoiManager,
        Settings,
    ) {
        let dir = std::env::temp_dir().join(format!("luracs_test_isotopics_{suffix}"));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::new()
                .base(std::path::PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../.."
                )))
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.clone()),
        )
        .unwrap();
        let settings = Settings::builder().paths(paths).build().unwrap();
        let spec_mgr = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        (dir, spec_mgr, luracs_core::RoiManager::new(), settings)
    }

    fn mk_test_nuclide_row(
        name: &str,
        source: DataSource,
        half_life_s: f64,
        has_photons: bool,
        has_alpha: bool,
    ) -> RowItem {
        let id = NuclideId::from_name(name).unwrap();
        let display = id.to_name();
        let compact_lower = display.to_lowercase().replace('-', "");
        RowItem::Nuclide {
            compact_lower,
            display,
            element_lower: id.element_name(Lang::En).to_lowercase(),
            emissions_count: if has_photons || has_alpha { 5 } else { 0 },
            half_life_s,
            has_alpha,
            has_beta: false,
            has_gamma: has_photons,
            has_photons,
            has_xray: false,
            id,
            source,
        }
    }

    fn spectrum_with(fg: (Vec<f64>, f64), bg: Option<(Vec<f64>, f64)>) -> Spectrum {
        let make = |(y_vals, live_time): (Vec<f64>, f64)| SpectrumData {
            channels: y_vals.len(),
            total_counts: u64::from(f64_to_u16_clamped(y_vals.iter().sum::<f64>(), 0, u16::MAX)),
            y_axis: Array1::from(y_vals),
            live_time,
            real_time: Some(live_time),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        let channels = fg.0.len();
        let mut spec = Spectrum::new(channels, "t");
        spec.foreground = Some(make(fg));
        spec.background = bg.map(make);
        spec
    }

    fn verify_filter_info_and_emissions(harness: &mut Harness<'static, IsotopicsHarnessState>) {
        // Initial render populates nuclide list
        harness.run();
        assert!(!harness.state().0.all_rows.is_empty());

        // Filter to Cs-137 and select it for info display
        harness.state_mut().0.filter = "cs-137".into();
        harness.run();
        assert_ne!(harness.state().0.filtered_rows, Vec::<usize>::new());
        if let Some(RowItem::Nuclide { id, .. }) = harness
            .state()
            .0
            .filtered_rows
            .first()
            .and_then(|&idx| harness.state().0.all_rows.get(idx))
            .cloned()
        {
            harness.state_mut().0.selected_info = Some(id);
            harness.run();
            assert!(harness.state().0.cached_info_text.contains("Half-Life ="));
        }

        // Auto Set Emissions
        harness.get_by_label("Auto Set Emissions").click();
        harness.run();
        assert!(!harness.state().0.gui_actions.is_empty());
        assert!(matches!(
            harness.state_mut().0.gui_actions.drain().as_slice(),
            [luracs_egui_kit::GuiAction::AutoSetIsotopicEmissions]
        ));
    }

    fn verify_peak_search_and_derivatives(harness: &mut Harness<'static, IsotopicsHarnessState>) {
        use egui_kittest::kittest::Queryable as _;

        // Advanced section is collapsed by default.
        assert!(harness.query_by_label("Split blended peaks").is_none());
        assert!(harness.query_by_label("Sensitivity (σ)").is_some());

        // Search peaks: auto multi-scale by default, one batched add-and-fit.
        harness.get_by_label("Search Peaks").click();
        harness.run();
        assert!(harness.state().0.debug.peaks.is_some());
        assert!(
            harness
                .state()
                .0
                .debug
                .diagnostics
                .as_ref()
                .is_some_and(PeakSearchDiagnostics::is_multiscale)
        );
        assert_eq!(
            harness.state().0.debug.curve_labels(),
            ("Adaptive Continuum", "Multi-Scale Peak SNR")
        );
        let n_peaks = harness.state().0.debug.peaks.as_ref().map_or(0, Vec::len);
        assert!(n_peaks >= 1, "synthetic Gaussian at ch 60 should be found");
        let actions = harness.state_mut().0.gui_actions.drain();
        let batches: Vec<&Vec<NewRoi>> = actions
            .iter()
            .filter_map(|action| {
                if let luracs_egui_kit::GuiAction::Command(cmd) = action
                    && let luracs_core::AppCommand::AddAndFitRois(rois) = cmd.as_ref()
                {
                    Some(rois)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(batches.len(), 1, "expected exactly one AddAndFitRois batch");
        assert_eq!(batches.first().map(|rois| rois.len()), Some(n_peaks));
        assert_eq!(actions.len(), 1, "no per-peak commands besides the batch");

        // Manual window override switches the debug view back to derivatives.
        harness.state_mut().0.manual_window_enabled = true;
        harness.state_mut().0.search_window_length = 11;
        harness.get_by_label("Search Peaks").click();
        harness.run();
        assert!(
            harness
                .state()
                .0
                .debug
                .diagnostics
                .as_ref()
                .is_some_and(|diag| !diag.is_multiscale())
        );
        assert_eq!(
            harness.state().0.debug.curve_labels(),
            ("First Derivative", "Second Derivative")
        );
        drop(harness.state_mut().0.gui_actions.drain());

        // View Derivatives routes to the dockable SpectrumDerivatives panel.
        harness.get_by_label("View Derivatives").click();
        harness.run();
        let dev_actions = harness.state_mut().0.gui_actions.drain();
        assert!(dev_actions.iter().any(|action| matches!(
            action,
            luracs_egui_kit::GuiAction::FocusOrOpenPanel(
                luracs_egui_kit::PanelId::SpectrumDerivatives
            )
        )));
    }

    fn verify_tabbed_mode_sync(harness: &mut Harness<'static, IsotopicsHarnessState>) {
        // In Tabbed mode (active_tab = Some("SpecB")), search_spectrum syncs to active tab.
        harness
            .state_mut()
            .1
            .create_spectrum("SpecB", 16, None, false)
            .unwrap();
        harness.state_mut().4 = Some("SpecB".to_owned());
        harness.run();
        assert_eq!(harness.state().0.search_spectrum.as_deref(), Some("SpecB"));

        // Switching back to Combined mode (None) keeps current selection rather than overwriting.
        harness.state_mut().4 = None;
        harness.run();
        assert_eq!(harness.state().0.search_spectrum.as_deref(), Some("SpecB"));
    }
}
