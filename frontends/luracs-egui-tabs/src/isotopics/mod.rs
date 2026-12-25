//! Isotopics tab providing a fuzzy-searchable nuclide and decay-chain browser,
//! nuclear data info viewer, automated peak search, and a 3-pane derivative
//! diagnostic view.

mod debug_view;
mod filter;
mod info;
mod list_pane;
mod peak_search;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use craft_color_ui::ui::PickedColor;
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::{EmissionKind, Lang, NuclideId};
use luracs_core::settings::Settings;
use luracs_core::{NuclideLibrary, SpectrumManager};
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split};
use luracs_egui_kit::theme_egui::FromEguiColor as _;

pub use debug_view::DebugViewState;
pub use filter::{
    MinHalfLifeFilter, NuclideFilterOptions, NuclideScope, RadiationFilter, SourceFilter,
};

use filter::{RowItem, filter_and_rank_rows};
use info::nuclide_display_name;

#[cfg(test)]
const DEFAULT_ROW_COLOR: Color32 = Color32::from_rgb(120, 180, 255);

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
    fn clear_selected_nuclides(
        &mut self,
        spectrum_manager: &SpectrumManager,
        default_color: Color32,
    ) {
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
                .unwrap_or(default_color);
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
                        is_common: NuclideLibrary::is_common_nuclide(id)
                            || spectrum_manager.nuclide_library.has_override(id),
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

    /// Renders the 3-pane spectrum derivatives diagnostic view inside a dockable panel.
    pub fn render_derivatives(&mut self, ui: &mut egui::Ui) {
        self.debug.render(ui);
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
        self.debug.retheme(colors);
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

fn usize_to_f64(val: usize) -> f64 {
    f64::from(u32::try_from(val).unwrap_or(u32::MAX))
}
