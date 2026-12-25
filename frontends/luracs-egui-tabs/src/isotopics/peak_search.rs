//! Right peak-search controls pane and peak-finding execution helpers.

use craft_theme::Variant;
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui;
use luracs_core::settings::Settings;
use luracs_core::{NewRoi, SpectrumManager};
use luracs_numerics::{PeakFinderConfig, find_peaks_with_config};

use super::{IsotopicsTab, usize_to_f64};

const MAX_MANUAL_WINDOW: usize = 1001;
/// Smallest / largest manual Savitzky-Golay window (both odd).
const MIN_MANUAL_WINDOW: usize = 5;

/// Allowed range of the sensitivity (σ) control.
const SENSITIVITY_RANGE: std::ops::RangeInclusive<f64> = 2.5_f64..=10.0_f64;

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

    pub(super) fn render_peak_search_pane(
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
            let has_selected_nuclides = !spectrum_manager.nuclide_library.selected().is_empty();
            bar_ui
                .add_enabled_ui(has_selected_nuclides, |enabled_ui| {
                    if Button::new("Auto Set Emissions")
                        .variant(Variant::SECONDARY)
                        .show(enabled_ui)
                        .clicked()
                    {
                        self.gui_actions
                            .push(luracs_egui_kit::GuiAction::AutoSetIsotopicEmissions);
                    }
                })
                .response
                .on_disabled_hover_text(
                    "Select one or more nuclides in the Isotopics list first",
                );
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
pub(super) fn build_search_input(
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

pub(super) fn f64_to_u16_clamped(val: f64, lo: u16, hi: u16) -> u16 {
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

/// Snap a dragged/typed window length to an odd value in
/// `MIN_MANUAL_WINDOW..=MAX_MANUAL_WINDOW`, rounding in the direction the
/// user moved (so stepping down from 7 lands on 5, not back on 7).
pub(super) fn snap_odd_window(requested: f64, previous: usize) -> usize {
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
