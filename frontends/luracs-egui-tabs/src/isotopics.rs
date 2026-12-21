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
use luracs_egui_kit::theme_egui::{
    FromEguiColor, ResolvedPlotColorsExt, color32_to_srgba, srgba_to_color32,
};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use iridium::kinetics::format_half_life;
use iridium::{DataSource, DecayModeKind, Element, EmissionKind, Lang, NuclideId};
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
const SENSITIVITY_RANGE: std::ops::RangeInclusive<f64> = 2.5..=10.0;

/// State for the 3-pane peak-search derivative/SNR diagnostic panel.
pub struct DebugViewState {
    spectrum_plot: Option<Plot1D>,
    d1_plot: Option<Plot1D>,
    d2_plot: Option<Plot1D>,

    spectrum_y: Option<Vec<f64>>,
    diagnostics: Option<PeakSearchDiagnostics>,
    peaks: Option<Vec<(usize, usize, usize)>>,
    #[cfg(test)]
    last_plot_rects: [egui::Rect; 3],
}

/// Nuclide browser, emission details viewer, and peak-search tab.
pub struct IsotopicsTab {
    /// Search query supporting fuzzy nuclide/element names and keV energy search.
    pub filter: String,
    last_filter: String,
    /// Active structured filter options applied live to the nuclide list.
    pub filter_options: NuclideFilterOptions,
    /// Whether the floating filter popover menu is open.
    pub filter_menu_open: bool,
    all_rows: Vec<RowItem>,
    filtered_rows: Vec<usize>,

    /// Nuclide whose details are shown in the info pane.
    pub selected_info: Option<NuclideId>,
    cached_info_id: Option<NuclideId>,
    cached_info_text: String,

    /// Per-nuclide line color, persisted across frames and deselect/reselect cycles.
    pub nuclide_colors: HashMap<NuclideId, Color32>,
    /// Active [`PickedColor`] draft while a nuclide's color popover is open, preserving
    /// exact float channels, model values, and unpremultiplied RGB across frames.
    active_color_draft: Option<(NuclideId, PickedColor)>,
    /// Per-decay-chain "all members selected" checkbox state.
    pub chain_checked: HashMap<String, bool>,

    /// Target spectrum name for peak search (`None` selects the first available).
    pub search_spectrum: Option<String>,
    /// Detection threshold in σ (`PeakFinderConfig::sensitivity_sigma`).
    pub sensitivity_sigma: f64,
    /// Whether to attempt splitting broadened two-peak blends.
    pub split_blends: bool,
    /// Whether to use a fixed Savitzky-Golay window instead of multi-scale search.
    pub manual_window_enabled: bool,
    /// Channel count for the manual Savitzky-Golay window (odd, ≥ 5).
    pub search_window_length: usize,

    /// State for the dockable 3-pane peak-search derivatives diagnostic view.
    pub debug: DebugViewState,
    /// Outbound UI actions and core commands queued during tab interaction.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    #[cfg(test)]
    last_left_pane_rect: egui::Rect,
    #[cfg(test)]
    last_filter_popover_rect: egui::Rect,
}

/// Minimum half-life threshold for filtering the nuclide browser list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MinHalfLifeFilter {
    /// Do not filter by half-life.
    #[default]
    Any,
    /// Half-life ≥ 1 second.
    OneSecond,
    /// Half-life ≥ 1 minute.
    OneMinute,
    /// Half-life ≥ 1 hour.
    OneHour,
    /// Half-life ≥ 1 day.
    OneDay,
    /// Half-life ≥ 1 year.
    OneYear,
}

/// Structured filter criteria applied to the nuclide and decay-chain browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NuclideFilterOptions {
    /// Nuclear data evaluation source filter.
    pub source: SourceFilter,
    /// Required emitted radiation kind filter.
    pub radiation: RadiationFilter,
    /// Minimum half-life threshold.
    pub min_half_life: MinHalfLifeFilter,
    /// Whether metastable nuclear isomers are included.
    pub include_isomers: bool,
    /// Whether decay-chain group rows are included.
    pub include_chains: bool,
    /// Whether nuclides with zero tabulated emissions are hidden.
    pub hide_no_emissions: bool,
}

/// Radiation-type filter for the nuclide browser list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RadiationFilter {
    /// Include all nuclides regardless of emission type.
    #[default]
    All,
    /// Include nuclides with gamma or X-ray photon emissions.
    Photons,
    /// Include nuclides with gamma emissions.
    Gamma,
    /// Include nuclides with X-ray emissions.
    XRay,
    /// Include nuclides with alpha emissions.
    Alpha,
    /// Include nuclides with beta-minus or beta-plus emissions.
    Beta,
}

#[derive(Clone, Debug)]
enum RowItem {
    Nuclide {
        id: NuclideId,
        display: String,
        compact_lower: String,
        element_lower: String,
        source: DataSource,
        half_life_s: f64,
        has_photons: bool,
        has_gamma: bool,
        has_xray: bool,
        has_alpha: bool,
        has_beta: bool,
        emissions_count: usize,
    },
    Chain {
        name: String,
        compact_lower: String,
        label: String,
    },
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
        return (vec![0.0; spectrum.channels], None);
    };
    let fg_y = fg.y_axis.to_vec();
    if !bkg_sub {
        return (fg_y, None);
    }
    match spectrum.background.as_ref() {
        Some(bg) if fg.live_time > 0.0 && bg.live_time > 0.0 && bg.y_axis.len() == fg_y.len() => {
            let scale = fg.live_time / bg.live_time;
            let scale_sq = scale * scale;
            let (y_net, var): (Vec<f64>, Vec<f64>) = fg_y
                .iter()
                .zip(bg.y_axis.iter())
                .map(|(&f, &b)| {
                    (
                        b.mul_add(-scale, f),
                        b.max(0.0).mul_add(scale_sq, f.max(0.0)),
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
        let hits = nuclide_library.emissions_in_window(target_kev, half_width, Some(0.5), true);
        let mut best_by_id: HashMap<NuclideId, i64> = HashMap::new();
        for (nuclide, source, emission) in hits {
            let dist_norm = (emission.energy_kev.value - target_kev).abs() / half_width;
            let inten_bonus = (emission.intensity_pct.value.clamp(0.0, 200.0) / 100.0).sqrt();
            let ddep_bonus = if source == DataSource::Ddep { 0.0 } else { 0.6 };
            let score = ((0.55f64.mul_add(-inten_bonus, dist_norm) + ddep_bonus) * 10_000.0) as i64;
            best_by_id
                .entry(nuclide)
                .and_modify(|s| {
                    if score < *s {
                        *s = score;
                    }
                })
                .or_insert(score);
        }
        let mut scored: Vec<(i64, usize)> = all_rows
            .iter()
            .enumerate()
            .filter_map(|(idx, row)| {
                if !row_matches_options(row, opts) {
                    return None;
                }
                match row {
                    RowItem::Nuclide { id, .. } => best_by_id.get(id).map(|&s| (s, idx)),
                    RowItem::Chain { .. } => None,
                }
            })
            .collect();
        scored.sort_by_key(|&(score, idx)| (score, idx));
        return scored.into_iter().map(|(_, idx)| idx).collect();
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
                        std::cmp::Reverse(u32::from(u16::MAX - id.a())),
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

fn format_emissions(emissions: &[EmissionSummary]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:>12} | {:>14} | {:>6}\n",
        "Energy (keV)", "Intensity (%)", "Type"
    ));
    out.push_str(&"-".repeat(40));
    out.push('\n');
    for e in emissions {
        let energy = e.energy_kev.value;
        let intensity = e.intensity_pct.value;
        let ty = e.kind.map_or("", EmissionKind::symbol);
        out.push_str(&format!("{energy:12.4} | {intensity:14.2} | {ty:>6}\n"));
    }
    out
}

fn format_nuclide_info(n: NuclideView<'_>) -> String {
    let id = n.id();
    let mut out = String::new();
    let title = format!("| {} | {} |", n.element().symbol(), id.to_name());
    let sep = "=".repeat(title.chars().count());
    out.push_str(&format!("{sep}\n{title}\n{sep}\n"));
    out.push_str(&format!(
        "Half-Life = {}\n",
        format_half_life(n.half_life_s().value)
    ));
    out.push_str(&format!("Z = {}, N = {}, A = {}\n", id.z(), id.n(), id.a()));

    if let Some(rec) = n.as_embedded() {
        if !id.is_ground_state() {
            let ex = rec.excitation_kev();
            if ex.value.is_finite() && ex.value > 0.0 {
                out.push_str(&format!("Excitation Energy = {:.2} keV\n", ex.value));
            }
        }
        if let Some(ab) = rec.natural_abundance_pct() {
            out.push_str(&format!("Natural Abundance = {:.4}%\n", ab.value));
        }
        if let Some(q) = rec.q_beta_minus_kev()
            && q.value > 0.0
        {
            out.push_str(&format!("Q(β-) = {:.2} keV\n", q.value));
        }
        if let Some(q) = rec.q_alpha_kev()
            && q.value > 0.0
        {
            out.push_str(&format!("Q(α) = {:.2} keV\n", q.value));
        }
        if let Some(q) = rec.q_ec_kev()
            && q.value > 0.0
        {
            out.push_str(&format!("Q(EC) = {:.2} keV\n", q.value));
        }
        let gamma_const = rec.gamma_constant();
        if gamma_const > 0.0 {
            out.push_str(&format!(
                "Gamma Constant (Γ20) = {gamma_const:.4} µGy·m²/(h·MBq)\n"
            ));
        }
        let mean_e = rec.mean_energies_kev();
        if mean_e.total_kev > 0.0 {
            out.push_str(&format!(
                "Mean Energy / Decay = {:.2} keV (photons: {:.2} keV)\n",
                mean_e.total_kev,
                mean_e.photon_kev()
            ));
        }
        if let Some(xs) = rec.thermal_absorption_barns() {
            out.push_str(&format!("Thermal Neutron σ_abs = {:.4} b\n", xs.value));
        }
    }

    out.push_str("\nEmissions:\n");
    out.push_str(&format_emissions(&n.emissions()));
    out.push_str("\n\nDaughter Products:\n");
    for (daughter, decay_mode, branching) in n.daughters() {
        let parsed = DecayModeKind::parse(decay_mode);
        let mode = if parsed == DecayModeKind::Other {
            decay_mode.to_string()
        } else {
            parsed.to_string()
        };
        out.push_str(&format!(
            "{mode} {} {:.4}%\n",
            daughter.to_name(),
            branching
        ));
    }
    out.push_str(&format!(
        "\n\nSource: {}\n(see bibliography)\n",
        n.citation()
    ));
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
    if !energy.is_finite() || energy <= 0.0 {
        return None;
    }
    let is_decimal = num_str.contains('.');
    if !(explicit_prefix || explicit_unit || is_decimal || energy > 300.0) {
        return None;
    }
    let half_width = if is_decimal {
        (energy * 0.008).clamp(1.5, 5.0)
    } else {
        (energy * 0.015).clamp(3.0, 15.0)
    };
    Some((energy, half_width))
}

fn render_one_plot(
    plot: &mut Plot1D,
    y_data: Option<&[f64]>,
    peaks: Option<&[(usize, usize, usize)]>,
    ui: &mut egui::Ui,
) {
    plot.clear();
    plot.set_graph_y_label("", YAxis::Left);
    plot.set_x_min_pos(Some(0.0));

    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    if let Some(y) = y_data {
        let x: Vec<f64> = (0..y.len()).map(|i| i as f64).collect();
        plot.add_curve(&x, y, tokens.colors.text.primary);
    }
    if let Some(peaks) = peaks {
        let (left_col, center_col, right_col) = if tokens.dark_mode {
            (Color32::RED, Color32::LIGHT_BLUE, Color32::GREEN)
        } else {
            (
                tokens.colors.status.error,
                tokens.colors.accent.accent,
                tokens.colors.status.success,
            )
        };
        for (le, ce, re) in peaks {
            for (x, color) in [
                (*le as f64, left_col),
                (*ce as f64, center_col),
                (*re as f64, right_col),
            ] {
                add_vline(plot, VLine::solid(x, color, 1.5));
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
            !(min_hl > 0.0 && (half_life_s.is_nan() || *half_life_s < min_hl))
        }
    }
}

/// Snap a dragged/typed window length to an odd value in
/// `MIN_MANUAL_WINDOW..=MAX_MANUAL_WINDOW`, rounding in the direction the
/// user moved (so stepping down from 7 lands on 5, not back on 7).
fn snap_odd_window(requested: f64, previous: usize) -> usize {
    let lo = MIN_MANUAL_WINDOW as f64;
    let hi = MAX_MANUAL_WINDOW as f64;
    let v = if requested.is_finite() {
        requested.clamp(lo, hi)
    } else {
        previous as f64
    };
    let mut n = if v < previous as f64 {
        v.floor()
    } else {
        v.ceil()
    } as usize;
    if n.is_multiple_of(2) {
        if v < previous as f64 { n -= 1 } else { n += 1 }
    }
    n.clamp(MIN_MANUAL_WINDOW, MAX_MANUAL_WINDOW)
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
            spectrum_plot: render_state.map(|rs| make_plot(rs, 0x1001)),
            d1_plot: render_state.map(|rs| make_plot(rs, 0x1002)),
            d2_plot: render_state.map(|rs| make_plot(rs, 0x1003)),
            spectrum_y: None,
            diagnostics: None,
            peaks: None,
            #[cfg(test)]
            last_plot_rects: [egui::Rect::NOTHING; 3],
        }
    }

    fn render(&mut self, ui: &mut egui::Ui) {
        let (d1_label, d2_label) = self.curve_labels();
        let (d1, d2) = self.diagnostics.as_ref().map_or((None, None), |diag| {
            let (a, b) = diag.traces();
            (Some(a), Some(b))
        });
        let spectrum_y = self.spectrum_y.as_deref();
        let peaks = self.peaks.as_deref();
        let spectrum_plot = &mut self.spectrum_plot;
        let d1_plot = &mut self.d1_plot;
        let d2_plot = &mut self.d2_plot;

        #[cfg(test)]
        let mut r0 = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut r1 = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut r2 = egui::Rect::NOTHING;

        Split::vertical("spectrum_derivatives_split")
            .resizable(true)
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |ui| {
                #[cfg(test)]
                {
                    r0 = ui.max_rect();
                }
                ui.label("Spectrum");
                if let Some(p) = spectrum_plot {
                    render_one_plot(p, spectrum_y, peaks, ui);
                }
            })
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |ui| {
                #[cfg(test)]
                {
                    r1 = ui.max_rect();
                }
                ui.label(d1_label);
                if let Some(p) = d1_plot {
                    render_one_plot(p, d1, peaks, ui);
                }
            })
            .pane(SizeSpec::Fill { min: 100.0 }, ScrollMode::None, |ui| {
                #[cfg(test)]
                {
                    r2 = ui.max_rect();
                }
                ui.label(d2_label);
                if let Some(p) = d2_plot {
                    render_one_plot(p, d2, peaks, ui);
                }
            })
            .show(ui);

        #[cfg(test)]
        {
            self.last_plot_rects = [r0, r1, r2];
        }
    }
}

impl IsotopicsTab {
    fn ensure_rows(&mut self, spectrum_manager: &SpectrumManager) {
        if self.all_rows.is_empty() {
            let mut rows: Vec<(u32, RowItem)> = Vec::new();
            for id in spectrum_manager.nuclide_library.sorted_nuclide_ids(false) {
                if let Some(n) = spectrum_manager.nuclide_library.get_nuclide(id) {
                    let display = nuclide_display_name(n);
                    let display_lower = display.to_lowercase();
                    let compact_lower: String = display_lower
                        .chars()
                        .filter(|&c| c != '-' && c != ' ')
                        .collect();
                    let element_lower = id.element_name(Lang::En).to_lowercase();
                    let source = n.source();
                    let half_life_s = n.half_life_s().value;
                    let has_gamma = n.has_emission_kind(EmissionKind::Gamma);
                    let has_xray = n.has_emission_kind(EmissionKind::XRay);
                    let has_alpha = n.has_emission_kind(EmissionKind::Alpha);
                    let has_beta = n.has_emission_kind(EmissionKind::BetaMinus)
                        || n.has_emission_kind(EmissionKind::BetaPlus);
                    let has_photons = n.has_photons();
                    rows.push((
                        u32::from(id.a()),
                        RowItem::Nuclide {
                            id,
                            display,
                            compact_lower,
                            element_lower,
                            source,
                            half_life_s,
                            has_photons,
                            has_gamma,
                            has_xray,
                            has_alpha,
                            has_beta,
                            emissions_count: n.emission_count(),
                        },
                    ));
                }
            }
            for (chain_name, _root) in spectrum_manager.nuclide_library.decay_chains() {
                let mass = chain_name
                    .split_once('-')
                    .and_then(|(_, rest)| rest.split_whitespace().next())
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                let compact_lower: String = chain_name
                    .to_lowercase()
                    .chars()
                    .filter(|&c| c != '-' && c != ' ')
                    .collect();
                rows.push((
                    mass,
                    RowItem::Chain {
                        name: (*chain_name).to_string(),
                        compact_lower,
                        label: format!("🔗 {chain_name}"),
                    },
                ));
            }
            rows.sort_by_key(|(m, _)| *m);
            self.all_rows = rows.into_iter().map(|(_, r)| r).collect();
            self.update_filter(&spectrum_manager.nuclide_library);
        }
    }

    /// Returns `true` while the floating nuclide filter overlay is open.
    #[must_use]
    pub const fn is_filter_overlay_open(&self) -> bool {
        self.filter_menu_open
    }

    /// Creates a new isotopics tab with default peak-search parameters and
    /// optional GPU-backed derivative diagnostic plots.
    pub fn new(render_state: Option<&RenderState>) -> Self {
        Self {
            filter: String::new(),
            last_filter: String::new(),
            filter_options: NuclideFilterOptions::default(),
            filter_menu_open: false,
            all_rows: Vec::new(),
            filtered_rows: Vec::new(),
            selected_info: None,
            cached_info_id: None,
            cached_info_text: String::new(),
            nuclide_colors: HashMap::new(),
            active_color_draft: None,
            chain_checked: HashMap::new(),
            search_spectrum: None,
            sensitivity_sigma: 4.0,
            split_blends: true,
            manual_window_enabled: false,
            search_window_length: 31,
            debug: DebugViewState::new(render_state),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            #[cfg(test)]
            last_left_pane_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_filter_popover_rect: egui::Rect::NOTHING,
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
                self.search_spectrum = Some(active.to_string());
            } else {
                self.resolve_default_search_spectrum(spectrum_manager);
            }
        } else {
            self.resolve_default_search_spectrum(spectrum_manager);
        }

        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5)
            .max(1.0);
        let state_cell = std::cell::RefCell::new(&mut *self);
        Split::horizontal("isotopics_main_split")
            .resizable(true)
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.22,
                    min: 180.0,
                    max: Some(300.0 * em),
                },
                ScrollMode::None,
                |ui| {
                    let tab = &mut *state_cell.borrow_mut();
                    #[cfg(test)]
                    {
                        tab.last_left_pane_rect = ui.max_rect();
                    }
                    tab.render_nuclide_list_pane(spectrum_manager, ui);
                },
            )
            .pane(SizeSpec::Fill { min: 220.0 }, ScrollMode::None, |ui| {
                state_cell
                    .borrow_mut()
                    .render_info_pane(spectrum_manager, ui);
            })
            .pane(
                SizeSpec::Fraction {
                    ratio: 0.25,
                    min: 180.0,
                    max: Some(360.0 * em),
                },
                ScrollMode::Vertical,
                |ui| {
                    state_cell.borrow_mut().render_peak_search_pane(
                        spectrum_manager,
                        roi_manager,
                        settings,
                        active_tab_spectrum,
                        ui,
                    );
                },
            )
            .show(ui);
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
        let max_popover_height = (viewport_bottom - anchor.y - 16.0).max(120.0);
        let frame_margin: i8 = 10;
        let frame_inset = f32::from(frame_margin) * 2.0;
        let scroll_max_height = (max_popover_height - frame_inset - 4.0).max(80.0);

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ctx);
        let floating_cr =
            egui::CornerRadius::same(tokens.shape.floating_radius.round().clamp(0.0, 255.0) as u8);
        let area_resp = egui::Area::new(egui::Id::unique("isotopics_filter_overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .interactable(parent_enabled)
            .show(ctx, |ui| {
                ui.add_enabled_ui(parent_enabled, |ui| {
                    egui::Frame::NONE
                        .fill(tokens.colors.surface.panel)
                        .stroke(egui::Stroke::new(
                            tokens.shape.stroke_width,
                            tokens.colors.line.border,
                        ))
                        .corner_radius(floating_cr)
                        .shadow(egui::epaint::Shadow::NONE)
                        .inner_margin(egui::Margin::same(frame_margin))
                        .show(ui, |ui| {
                            ui.set_width((width - frame_inset).max(180.0));
                            egui::ScrollArea::vertical()
                                .id_salt("isotopics_filter_overlay_scroll")
                                .max_height(scroll_max_height)
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new("NUCLIDE FILTERS")
                                            .small()
                                            .strong()
                                            .color(tokens.colors.text.muted),
                                    );
                                    ui.add_space(2.0);
                                    craft_ui_widgets::display::Divider::horizontal().show(ui);
                                    ui.add_space(4.0);

                                    // Dataset filter
                                    ui.label(
                                        egui::RichText::new("Dataset")
                                            .small()
                                            .color(tokens.colors.text.muted),
                                    );
                                    luracs_egui_kit::widgets::CraftSelect::pairs(
                                        "isotopics_filter_source",
                                        &mut self.filter_options.source,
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

                                    // Radiation filter
                                    ui.label(
                                        egui::RichText::new("Radiation")
                                            .small()
                                            .color(tokens.colors.text.muted),
                                    );
                                    luracs_egui_kit::widgets::CraftSelect::pairs(
                                        "isotopics_filter_radiation",
                                        &mut self.filter_options.radiation,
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

                                    // Min half-life filter
                                    ui.label(
                                        egui::RichText::new("Min Half-Life")
                                            .small()
                                            .color(tokens.colors.text.muted),
                                    );
                                    luracs_egui_kit::widgets::CraftSelect::pairs(
                                        "isotopics_filter_halflife",
                                        &mut self.filter_options.min_half_life,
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

                                    ui.add_space(6.0);

                                    Checkbox::new(Bind::bound(
                                        &mut self.filter_options.include_isomers,
                                    ))
                                    .label("Include isomers (m)")
                                    .show(ui);
                                    Checkbox::new(Bind::bound(
                                        &mut self.filter_options.include_chains,
                                    ))
                                    .label("Include decay chains")
                                    .show(ui);
                                    Checkbox::new(Bind::bound(
                                        &mut self.filter_options.hide_no_emissions,
                                    ))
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
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} entries",
                                            self.filtered_rows.len()
                                        ))
                                        .strong(),
                                    );

                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        if Button::new("Reset")
                                            .variant(Variant::SECONDARY)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.filter_options = NuclideFilterOptions::default();
                                            self.update_filter(nuclide_library);
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if Button::new("Apply")
                                                    .variant(Variant::PRIMARY)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    force_apply = true;
                                                }
                                                if Button::new("Close")
                                                    .variant(Variant::SECONDARY)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    close_menu = true;
                                                }
                                            },
                                        );
                                    });
                                });
                        });
                });
            });

        #[cfg(test)]
        {
            self.last_filter_popover_rect = area_resp.response.rect;
        }
        #[cfg(not(test))]
        drop(area_resp);

        if force_apply {
            self.update_filter(nuclide_library);
        }
        if close_menu {
            self.filter_menu_open = false;
        }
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
        egui::Frame::new()
            .fill(tokens.colors.surface.panel)
            .stroke(egui::Stroke::new(
                tokens.shape.stroke_width,
                tokens.colors.line.border,
            ))
            .corner_radius(egui::CornerRadius::same(
                tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8,
            ))
            .inner_margin(egui::Margin::same(tokens.size.pad_sm as i8))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                if self.selected_info.is_none() {
                    ui.centered_and_justified(|ui| {
                        ui.weak("Select a nuclide to inspect its emissions.");
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("isotopics_info_pane")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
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
        let list_row_h = (metrics.row_h + 6.0).max(ROW_HEIGHT);
        let row_h = metrics.row_h.max(26.0);
        let filters_active = self.filter_options.is_active();
        let has_selected = !spectrum_manager.nuclide_library.selected().is_empty();

        let mut search_changed = false;
        let mut toggle_filter_menu = false;
        let mut clear_selected = false;

        let bar_resp = ui.allocate_ui_with_layout(
            egui::vec2((ui.available_width() - 4.0).max(80.0), row_h),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let filter_text = &mut self.filter;
                let filter_menu_open = self.filter_menu_open;
                if has_selected
                    && Button::new("Clear Selected")
                        .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                        .tooltip("Clear selected nuclides")
                        .show(ui)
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
                    .show(ui)
                    .clicked()
                {
                    toggle_filter_menu = true;
                }

                let resp = TextField::search("Search nuclides", Bind::bound(filter_text))
                    .placeholder("Search nuclide, element, or keV...")
                    .sizing(Sizing::FillWidth)
                    .show(ui);
                if resp.value().is_some() {
                    search_changed = true;
                }
            },
        );

        if search_changed || self.filter != self.last_filter {
            self.update_filter(&spectrum_manager.nuclide_library);
        }
        if toggle_filter_menu {
            self.filter_menu_open = !self.filter_menu_open;
        }
        if clear_selected {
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

        if self.filter_menu_open {
            let anchor = egui::pos2(
                bar_resp.response.rect.left(),
                bar_resp.response.rect.bottom() + 4.0,
            );
            let popup_w = bar_resp.response.rect.width().max(230.0);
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
            .show_rows(ui, list_row_h, self.filtered_rows.len(), |ui, row_range| {
                for idx in row_range {
                    let row_idx = self.filtered_rows[idx];
                    let row = self.all_rows[row_idx].clone();
                    self.render_row(&row, spectrum_manager, ui);
                }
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
        ui.horizontal_wrapped(|ui| {
            if Button::new("Search Peaks")
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                self.run_peak_search(spectrum_manager, roi_manager, settings, active_tab_spectrum);
            }
            if Button::new("Auto Set Emissions")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::AutoSetIsotopicEmissions);
            }
            if Button::new("View Derivatives")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::FocusOrOpenPanel(
                        luracs_egui_kit::PanelId::SpectrumDerivatives,
                    ));
            }
        });

        let names: Vec<(String, String)> = spectrum_manager
            .spectrum_registry
            .iter()
            .map(|(k, v)| (v.name.clone(), k.clone()))
            .collect();
        let selected_name = self
            .search_spectrum
            .as_ref()
            .and_then(|k| names.iter().find(|(_, kk)| kk == k).map(|(n, _)| n.clone()))
            .unwrap_or_else(|| "(none)".into());
        let em = (tokens.typography.body / 13.5).max(1.0);
        let is_tabbed_synced = active_tab_spectrum.is_some();

        ui.add_space(tokens.size.gap_xs);
        let text_w = ui.fonts_mut(|f| {
            f.layout_no_wrap(
                selected_name.clone(),
                egui::FontId::proportional(tokens.typography.body),
                tokens.colors.text.primary,
            )
            .size()
            .x
        });
        let avail_w = ui.available_width();
        let combo_w = 48.0f32
            .mul_add(em, text_w)
            .clamp(120.0 * em, 280.0 * em)
            .min(avail_w.max(120.0));
        let mut render_select = |ui: &mut egui::Ui| {
            ui.add_enabled_ui(!is_tabbed_synced, |ui| {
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
                .popup_width(combo_w.max(220.0 * em))
                .show(ui);
            })
            .response
            .on_disabled_hover_text("Synced to the active spectrum tab in Tabbed mode");
        };
        if avail_w >= 72.0f32.mul_add(em, combo_w) {
            ui.horizontal(|ui| {
                ui.label("Spectrum");
                render_select(ui);
            });
        } else {
            ui.label("Spectrum");
            render_select(ui);
        }

        ui.horizontal(|ui| {
            ui.label("Sensitivity (σ)");
            luracs_egui_kit::widgets::NumberField::new(&mut self.sensitivity_sigma)
                .id_salt("isotopics_sensitivity_sigma")
                .range(SENSITIVITY_RANGE)
                .speed(0.05)
                .fixed_decimals(1)
                .width(58.0 * em)
                .show(ui)
                .on_hover_text(
                    "Detection threshold in standard deviations above the local continuum. \
                     Lower finds weaker peaks (and more false positives).",
                );
        });

        ui.push_id("isotopics_peak_search_advanced", |ui| {
            craft_ui_panels::sections::Section::new("Advanced")
                .initially_open(false)
                .show(ui, |ui, _| {
                    Checkbox::new(Bind::bound(&mut self.split_blends))
                        .label("Split blended peaks")
                        .tooltip(
                            "Try to resolve broadened two-peak blends (scintillator spectra).",
                        )
                        .show(ui);
                    Checkbox::new(Bind::bound(&mut self.manual_window_enabled))
                        .label("Manual search window")
                        .tooltip(
                            "Use a fixed Savitzky-Golay window instead of the automatic \
                             multi-scale search.",
                        )
                        .show(ui);
                    ui.add_enabled_ui(self.manual_window_enabled, |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Channels");
                            let mut wl_f = self.search_window_length as f64;
                            if luracs_egui_kit::widgets::NumberField::new(&mut wl_f)
                                .id_salt("isotopics_manual_window_channels")
                                .range(MIN_MANUAL_WINDOW as f64..=MAX_MANUAL_WINDOW as f64)
                                .speed(1.0)
                                .fixed_decimals(0)
                                .width(84.0 * em)
                                .show(ui)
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

    fn render_row(&mut self, row: &RowItem, spectrum_manager: &SpectrumManager, ui: &mut egui::Ui) {
        match row {
            RowItem::Nuclide {
                id,
                display,
                emissions_count,
                ..
            } => {
                let id = *id;
                let is_selected = spectrum_manager.nuclide_library.selected().contains(&id);
                let stored_color = self
                    .nuclide_colors
                    .get(&id)
                    .copied()
                    .unwrap_or(DEFAULT_ROW_COLOR);

                // --- Draw row ---
                ui.horizontal(|ui| {
                    let mut checked = is_selected;
                    let mut color = stored_color;

                    // Color swatch (click opens Craft compact color picker popover).
                    let mut picked = self
                        .active_color_draft
                        .filter(|(draft_id, _)| *draft_id == id)
                        .map_or_else(
                            || PickedColor::rgb(color32_to_srgba(color)),
                            |(_, draft)| draft,
                        );
                    let color_out = ui
                        .push_id(("nuclide_color", id), |ui| {
                            ColorPopover::new(format!("{display} color"), Bind::bound(&mut picked))
                                .picker(|p| p.alpha(true))
                                .show(ui)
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
                    let color_changed = if !color_out.events.is_empty() {
                        let updated = srgba_to_color32(picked.color);
                        if updated != color {
                            color = updated;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };

                    // Checkbox toggles line visibility.
                    let check_changed = Checkbox::new(Bind::bound(&mut checked))
                        .label(display.clone())
                        .show(ui)
                        .value()
                        .is_some();

                    // Info button (ⓘ) selects the nuclide for the info pane.
                    if Button::new("ⓘ")
                        .variant(if self.selected_info == Some(id) {
                            Variant::look(Emphasis::Soft, Tone::Accent)
                        } else {
                            Variant::GHOST
                        })
                        .tooltip("Show details")
                        .show(ui)
                        .clicked()
                    {
                        if self.selected_info == Some(id) {
                            self.selected_info = None;
                        } else {
                            self.selected_info = Some(id);
                        }
                    }

                    if *emissions_count == 0 {
                        ui.label(egui::RichText::new("(no emissions)").italics().weak());
                    }

                    // --- Apply mutations ---
                    if color_changed {
                        self.nuclide_colors.insert(id, color);
                        if is_selected {
                            self.gui_actions.push_cmd(
                                luracs_core::AppCommand::TrackSelectedNuclide {
                                    id,
                                    show: true,
                                    color: color.to_domain(),
                                },
                            );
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

            RowItem::Chain { name, label, .. } => {
                let is_checked = self.chain_checked.get(name).copied().unwrap_or(false);

                let mut checked = is_checked;
                let changed = ui
                    .horizontal(|ui| {
                        Checkbox::new(Bind::bound(&mut checked))
                            .label(label.clone())
                            .tooltip("Toggle all members of this decay chain")
                            .show(ui)
                            .value()
                            .is_some()
                    })
                    .inner;

                if changed {
                    self.chain_checked.insert(name.clone(), checked);
                    let members = spectrum_manager.nuclide_library.decay_chain_ids(name);
                    if let Some(members) = members {
                        for id in members {
                            let color = self
                                .nuclide_colors
                                .get(&id)
                                .copied()
                                .unwrap_or(DEFAULT_ROW_COLOR);
                            self.gui_actions.push_cmd(
                                luracs_core::AppCommand::TrackSelectedNuclide {
                                    id,
                                    show: checked,
                                    color: color.to_domain(),
                                },
                            );
                        }
                    }
                }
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
            self.search_spectrum = spectrum_manager.spectrum_registry.keys().next().cloned();
        }
    }

    /// Applies updated plot theme colors to the 3-pane derivative diagnostic plots.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(p) = &mut self.debug.spectrum_plot {
            colors.apply_to(p);
        }
        if let Some(p) = &mut self.debug.d1_plot {
            colors.apply_to(p);
        }
        if let Some(p) = &mut self.debug.d2_plot {
            colors.apply_to(p);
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
            sensitivity_sigma: self
                .sensitivity_sigma
                .clamp(*SENSITIVITY_RANGE.start(), *SENSITIVITY_RANGE.end()),
            manual_window_length: self.manual_window_enabled.then(|| {
                snap_odd_window(self.search_window_length as f64, self.search_window_length)
            }),
            variance: variance.as_deref(),
            split_blends: self.split_blends,
        };

        match find_peaks_with_config(&y_axis, &x_axis, &config) {
            Ok(result) => {
                if settings.logging.verbose_calculations {
                    tracing::info!("{}", result.log_info);
                }

                let new_rois: Vec<NewRoi> = result
                    .peaks
                    .iter()
                    .map(|&(left, _centre, right)| {
                        let mut nr = NewRoi::new(x_axis[left], x_axis[right]);
                        nr.owner_spectrum = active_tab_spectrum.map(str::to_owned);
                        nr
                    })
                    .collect();

                self.debug.spectrum_y = Some(y_axis);
                self.debug.diagnostics = Some(result.diagnostics);
                self.debug.peaks = Some(result.peaks);

                if !new_rois.is_empty() {
                    self.gui_actions
                        .push_cmd(luracs_core::AppCommand::AddAndFitRois(new_rois));
                }
            }
            Err(e) => {
                tracing::warn!("Peak search failed: {e}");
            }
        }
    }

    fn update_filter(&mut self, nuclide_library: &NuclideLibrary) {
        self.last_filter = self.filter.clone();
        self.filtered_rows = filter_and_rank_rows(
            &self.all_rows,
            &self.filter,
            self.filter_options,
            nuclide_library,
        );
    }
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
            Self::Any => 0.0,
            Self::OneSecond => 1.0,
            Self::OneMinute => 60.0,
            Self::OneHour => 3_600.0,
            Self::OneDay => 86_400.0,
            Self::OneYear => 31_557_600.0,
        }
    }
}

impl NuclideFilterOptions {
    /// Returns `true` if any filter option differs from [`Self::default`].
    pub fn is_active(&self) -> bool {
        *self != Self::default()
    }
}

impl Default for NuclideFilterOptions {
    fn default() -> Self {
        Self {
            source: SourceFilter::All,
            radiation: RadiationFilter::All,
            min_half_life: MinHalfLifeFilter::Any,
            include_isomers: true,
            include_chains: true,
            hide_no_emissions: false,
        }
    }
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

impl SourceFilter {
    const fn label(self) -> &'static str {
        match self {
            Self::All => "All (4,170)",
            Self::DdepOnly => "LNHB / DDEP (Common)",
            Self::EnsdfWithEmissions => "Evaluated (DDEP + ENSDF)",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isotopics_clear_selected_clears_selection_and_fits_pane() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        let (dir, mut sm, roi_mgr, settings) = make_test_env("clear_selected");
        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        let co60 = NuclideId::from_name("Co-60").unwrap();
        sm.nuclide_library
            .track_selected_nuclide(cs137, true, DEFAULT_ROW_COLOR.to_domain());
        sm.nuclide_library
            .track_selected_nuclide(co60, true, DEFAULT_ROW_COLOR.to_domain());
        assert_eq!(sm.nuclide_library.selected().len(), 2);

        let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab, sm, rm, settings): &mut (
                    IsotopicsTab,
                    SpectrumManager,
                    luracs_core::RoiManager,
                    Settings,
                )| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::CentralPanel::default().show(ui, |ui| {
                        tab.render(ui, sm, rm, settings, None);
                    });
                },
                (IsotopicsTab::new(None), sm, roi_mgr, settings),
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
        use egui_kittest::Harness;

        let (dir, _sm, _roi_mgr, _settings) = make_test_env("derivatives_split");
        let tab = IsotopicsTab::new(None);

        let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(860.0, 620.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, tab: &mut IsotopicsTab| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::CentralPanel::default().show(ui, |ui| {
                        tab.render_derivatives(ui);
                    });
                },
                tab,
            );

        harness.run();

        let rects = harness.state().debug.last_plot_rects;
        for (i, r) in rects.iter().enumerate() {
            assert!(
                r.height() > 100.0,
                "derivative plot {i} must have positive proportional height, got {r:?}"
            );
        }
        let h0 = rects[0].height();
        let h1 = rects[1].height();
        let h2 = rects[2].height();
        assert!(
            (h0 - h1).abs() <= 1.0 && (h1 - h2).abs() <= 1.0,
            "derivative plots must have equal heights, got [{h0}, {h1}, {h2}]"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn isotopics_filter_popover_clamps_to_viewport_height() {
        use egui_kittest::Harness;

        let (dir, sm, roi_mgr, settings) = make_test_env("filter_popover");
        let mut tab = IsotopicsTab::new(None);
        tab.filter_menu_open = true;

        let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab, sm, rm, settings): &mut (
                    IsotopicsTab,
                    SpectrumManager,
                    luracs_core::RoiManager,
                    Settings,
                )| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    egui::CentralPanel::default().show(ui, |ui| {
                        // Simulate Isotopics living in the bottom dock of a 600px viewport.
                        ui.add_space(320.0);
                        tab.render(ui, sm, rm, settings, None);
                    });
                },
                (tab, sm, roi_mgr, settings),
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

    fn make_test_env(
        suffix: &str,
    ) -> (
        std::path::PathBuf,
        SpectrumManager,
        luracs_core::RoiManager,
        Settings,
    ) {
        use luracs_core::settings::{PathOverrides, Paths};
        use luracs_core::theme::ColorScheme;
        use std::path::Path;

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
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        (dir, sm, luracs_core::RoiManager::new(), settings)
    }

    fn spectrum_with(fg: (Vec<f64>, f64), bg: Option<(Vec<f64>, f64)>) -> luracs_domain::Spectrum {
        use luracs_domain::{Spectrum, SpectrumData};
        let make = |(y, lt): (Vec<f64>, f64)| SpectrumData {
            channels: y.len(),
            total_counts: y.iter().sum::<f64>() as u64,
            y_axis: ndarray::Array1::from(y),
            live_time: lt,
            real_time: Some(lt),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        let channels = fg.0.len();
        let mut s = Spectrum::new(channels, "t");
        s.foreground = Some(make(fg));
        s.background = bg.map(make);
        s
    }

    #[test]
    fn test_build_search_input_count_space_bkg_sub() {
        // fg_lt / bg_lt = 2 → y = fg - 2·bg, var = fg + 4·bg.
        let s = spectrum_with(
            (vec![100.0, 50.0, 10.0], 20.0),
            Some((vec![10.0, 5.0, 8.0], 10.0)),
        );
        let (y, var) = build_search_input(&s, true);
        assert_eq!(y, vec![80.0, 40.0, -6.0]);
        assert_eq!(var, Some(vec![140.0, 70.0, 42.0]));

        // Not background-subtracting: raw foreground counts, no variance.
        let (y, var) = build_search_input(&s, false);
        assert_eq!(y, vec![100.0, 50.0, 10.0]);
        assert!(var.is_none());
    }

    #[test]
    fn test_build_search_input_missing_or_bad_background_falls_back() {
        let s = spectrum_with((vec![3.0, 4.0], 5.0), None);
        let (y, var) = build_search_input(&s, true);
        assert_eq!(y, vec![3.0, 4.0]);
        assert!(var.is_none());

        // Zero background live time cannot be scaled.
        let s = spectrum_with((vec![3.0, 4.0], 5.0), Some((vec![1.0, 1.0], 0.0)));
        let (y, var) = build_search_input(&s, true);
        assert_eq!(y, vec![3.0, 4.0]);
        assert!(var.is_none());
    }

    #[test]
    fn test_isotopics_tab_kittest_filter_info_and_peak_search() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use luracs_core::ForegroundInput;
        use luracs_core::settings::{PathOverrides, Paths};
        use luracs_core::theme::ColorScheme;
        use luracs_domain::SpectrumData;
        use ndarray::Array1;
        use std::path::Path;

        let dir = std::env::temp_dir().join("luracs_test_isotopics_ui");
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

        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        sm.create_spectrum("IsoSpec", 120, None, false).unwrap();
        let y: Array1<f64> = (0..120)
            .map(|i| {
                let d = i as f64 - 60.0;
                400.0f64.mul_add((-0.5 * d * d / 9.0).exp(), 5.0)
            })
            .collect();
        sm.set_foreground_spectrum(
            "IsoSpec",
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

        let roi_mgr = luracs_core::RoiManager::new();
        let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui,
                 (tab, sm, rm, settings, active_tab): &mut (
                    IsotopicsTab,
                    SpectrumManager,
                    luracs_core::RoiManager,
                    Settings,
                    Option<String>,
                )| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    tab.render(ui, sm, rm, settings, active_tab.as_deref());
                },
                (IsotopicsTab::new(None), sm, roi_mgr, settings, None),
            );

        // Initial render populates nuclide list
        harness.run();
        assert!(!harness.state().0.all_rows.is_empty());

        // Filter to Cs-137 and select it for info display
        harness.state_mut().0.filter = "cs-137".into();
        harness.run();
        assert!(!harness.state().0.filtered_rows.is_empty());
        if let Some(RowItem::Nuclide { id, .. }) = harness
            .state()
            .0
            .filtered_rows
            .first()
            .map(|&idx| harness.state().0.all_rows[idx].clone())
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
            .filter_map(|a| match a {
                luracs_egui_kit::GuiAction::Command(cmd) => match cmd.as_ref() {
                    luracs_core::AppCommand::AddAndFitRois(rois) => Some(rois),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(batches.len(), 1, "expected exactly one AddAndFitRois batch");
        assert_eq!(batches[0].len(), n_peaks);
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
                .is_some_and(|d| !d.is_multiscale())
        );
        assert_eq!(
            harness.state().0.debug.curve_labels(),
            ("First Derivative", "Second Derivative")
        );
        drop(harness.state_mut().0.gui_actions.drain());

        // View Derivatives routes to the dockable SpectrumDerivatives panel.
        harness.get_by_label("View Derivatives").click();
        harness.run();
        let actions = harness.state_mut().0.gui_actions.drain();
        assert!(actions.iter().any(|a| matches!(
            a,
            luracs_egui_kit::GuiAction::FocusOrOpenPanel(
                luracs_egui_kit::PanelId::SpectrumDerivatives
            )
        )));

        // In Tabbed mode (active_tab = Some("SpecB")), search_spectrum syncs to active tab.
        harness
            .state_mut()
            .1
            .create_spectrum("SpecB", 16, None, false)
            .unwrap();
        harness.state_mut().4 = Some("SpecB".to_string());
        harness.run();
        assert_eq!(harness.state().0.search_spectrum.as_deref(), Some("SpecB"));

        // Switching back to Combined mode (None) keeps current selection rather than overwriting.
        harness.state_mut().4 = None;
        harness.run();
        assert_eq!(harness.state().0.search_spectrum.as_deref(), Some("SpecB"));

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_row_item_filter() {
        let lib = NuclideLibrary::from_embedded_all();
        let mk_nuc =
            |name: &str, source: DataSource, hl: f64, has_photons: bool, has_alpha: bool| {
                let id = NuclideId::from_name(name).unwrap();
                let display = id.to_name();
                let compact_lower = display.to_lowercase().replace('-', "");
                RowItem::Nuclide {
                    id,
                    display,
                    compact_lower,
                    element_lower: id.element_name(Lang::En).to_lowercase(),
                    source,
                    half_life_s: hl,
                    has_photons,
                    has_gamma: has_photons,
                    has_xray: false,
                    has_alpha,
                    has_beta: false,
                    emissions_count: usize::from(has_photons || has_alpha) * 5,
                }
            };
        let rows = [
            mk_nuc("Am-241", DataSource::Ddep, 1.37e10, true, true), // 0
            mk_nuc("Cs-137", DataSource::Ddep, 9.47e8, true, false), // 1
            mk_nuc("Ba-137m", DataSource::Ddep, 153.0, true, false), // 2
            mk_nuc("Co-47", DataSource::Nubase, 0.05, false, false), // 3
            mk_nuc("Co-60", DataSource::Ddep, 1.66e8, true, false),  // 4
            RowItem::Chain {
                name: "Th-232 -- Chain".into(),
                compact_lower: "th232chain".into(),
                label: "🔗 Th-232 -- Chain".into(),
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
        assert_eq!(filter_and_rank_rows(&rows, "cs137", def, &lib)[0], 1);
        assert_eq!(filter_and_rank_rows(&rows, "137cs", def, &lib)[0], 1);
        assert_eq!(filter_and_rank_rows(&rows, "ba137m", def, &lib)[0], 2);

        // Element name search (US & UK spelling)
        assert_eq!(filter_and_rank_rows(&rows, "cesium", def, &lib), vec![1]);
        assert_eq!(filter_and_rank_rows(&rows, "caesium", def, &lib), vec![1]);

        // DDEP ranking: "co" puts Co-60 (DDEP) ahead of exotic Co-47
        let co_hits = filter_and_rank_rows(&rows, "co", def, &lib);
        assert_eq!(co_hits[0], 4);
        assert!(co_hits.contains(&3));

        // Fuzzy subsequence match: "c137" -> Cs-137, "th232c" -> Th-232 -- Chain
        assert_eq!(filter_and_rank_rows(&rows, "c137", def, &lib)[0], 1);
        assert_eq!(filter_and_rank_rows(&rows, "th232c", def, &lib)[0], 5);

        // Energy search: "661.7" and "662 kev" find Cs-137 / Ba-137m; "@59.5" finds Am-241
        let e662 = filter_and_rank_rows(&rows, "661.7", def, &lib);
        assert!(e662.contains(&1) && e662.contains(&2));
        let e662_kev = filter_and_rank_rows(&rows, "662 kev", def, &lib);
        assert!(e662_kev.contains(&1));
        let e59 = filter_and_rank_rows(&rows, "@59.5", def, &lib);
        assert_eq!(e59[0], 0);
    }

    #[test]
    fn test_snap_odd_window() {
        // Already odd and in range: unchanged.
        assert_eq!(snap_odd_window(31.0, 31), 31);
        // Stepping up/down from an odd value lands on the next odd value.
        assert_eq!(snap_odd_window(32.0, 31), 33);
        assert_eq!(snap_odd_window(30.0, 31), 29);
        assert_eq!(snap_odd_window(6.0, 7), 5);
        // Never below 5 (no 3, no even numbers), never above 1001.
        assert_eq!(snap_odd_window(3.0, 5), 5);
        assert_eq!(snap_odd_window(4.0, 5), 5);
        assert_eq!(snap_odd_window(0.0, 31), 5);
        assert_eq!(snap_odd_window(1002.0, 1001), 1001);
        assert_eq!(snap_odd_window(5000.0, 31), 1001);
        // Fractional drag values round in the direction of travel.
        assert_eq!(snap_odd_window(31.4, 31), 33);
        assert_eq!(snap_odd_window(30.6, 31), 29);
        assert_eq!(snap_odd_window(f64::NAN, 31), 31);
        for prev in (5..=1001).step_by(2) {
            for req in [prev as f64 - 1.0, prev as f64 + 1.0, prev as f64] {
                let n = snap_odd_window(req, prev);
                assert!(
                    n % 2 == 1 && (5..=1001).contains(&n),
                    "{req} from {prev} -> {n}"
                );
            }
        }
    }
}
