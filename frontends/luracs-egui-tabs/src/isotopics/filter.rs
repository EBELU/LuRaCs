//! Structured filter types, fuzzy/energy search ranking, and filter select UI
//! for the isotopics nuclide browser.

use std::collections::HashMap;

use eframe::egui;
use iridium::{DataSource, Element, NuclideId};
use luracs_core::NuclideLibrary;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher as NucleoMatcher, Utf32Str};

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
    /// Whether to show only curated common radionuclides or the full extended library.
    pub scope: NuclideScope,
    /// Nuclear data evaluation source filter.
    pub source: SourceFilter,
}

impl NuclideFilterOptions {
    /// Returns `true` if any popover filter option differs from [`Self::default`].
    #[must_use]
    pub fn is_active(&self) -> bool {
        let default = Self::default();
        self.hide_no_emissions != default.hide_no_emissions
            || self.include_chains != default.include_chains
            || self.include_isomers != default.include_isomers
            || self.min_half_life != default.min_half_life
            || self.radiation != default.radiation
            || self.source != default.source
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
            scope: NuclideScope::Common,
            source: SourceFilter::All,
        }
    }
}

/// Curated-common vs full-extended catalog scope for the nuclide browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NuclideScope {
    /// Curated set of commonly measured industrial, calibration, NORM, and medical nuclides.
    #[default]
    Common,
    /// Full nuclear data library.
    Extended,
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

    const fn matches(self, source: DataSource) -> bool {
        match self {
            Self::All => true,
            Self::DdepOnly => matches!(source, DataSource::Ddep),
            Self::EnsdfWithEmissions => {
                matches!(
                    source,
                    DataSource::Ddep | DataSource::Ensdf | DataSource::Icrp107
                )
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum RowItem {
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
        is_common: bool,
        source: DataSource,
    },
}

/// Filter and relevance-rank rows for the Isotopics search bar using `nucleo-matcher`
/// (Helix editor's fuzzy matcher) combined with structured filters, nuclear-domain boosts,
/// and keV energy search.
pub(super) fn filter_and_rank_rows(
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

pub(super) fn render_filter_selects(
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

fn row_matches_options(row: &RowItem, opts: NuclideFilterOptions) -> bool {
    let RowItem::Nuclide {
        id,
        is_common,
        source,
        half_life_s,
        emissions_count,
        ..
    } = row
    else {
        return opts.include_chains;
    };

    if (opts.scope == NuclideScope::Common && !*is_common)
        || (!opts.include_isomers && !id.is_ground_state())
        || (opts.hide_no_emissions && *emissions_count == 0)
        || !opts.source.matches(*source)
        || !row_matches_radiation(row, opts.radiation)
    {
        return false;
    }

    let min_hl = opts.min_half_life.min_seconds();
    !(min_hl > 0.0_f64 && (half_life_s.is_nan() || *half_life_s < min_hl))
}

const fn row_matches_radiation(row: &RowItem, radiation: RadiationFilter) -> bool {
    let RowItem::Nuclide {
        has_photons,
        has_gamma,
        has_xray,
        has_alpha,
        has_beta,
        ..
    } = row
    else {
        return true;
    };
    match radiation {
        RadiationFilter::All => true,
        RadiationFilter::Photons => *has_photons,
        RadiationFilter::Gamma => *has_gamma,
        RadiationFilter::XRay => *has_xray,
        RadiationFilter::Alpha => *has_alpha,
        RadiationFilter::Beta => *has_beta,
    }
}
