//! SNIP / Adaptive SNIP continuum baseline estimation tool for high-resolution
//! (`HPGe`) gamma spectra. Computes a live preview of the continuum and attaches
//! it as the selected spectrum's background.

use craft_theme::{
    TypeRole, Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::display::{Divider, Shade, Text};
use eframe::egui;
use eframe::egui_wgpu::RenderState;
use luracs_core::{
    AppCommand, ContinuumBaselineConfig, ContinuumMethod, SpectrumManager,
    default_snip_half_window, estimate_spectrum_continuum,
};
use luracs_egui_kit::chrome::{StatusLevel, StatusMessage, render_footer_bar, render_status_strip};
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::theme_egui::{ResolvedPlotColorsExt as _, ToEguiColor as _};
use luracs_egui_kit::widgets::{CraftSelect, NumberField, apply_default_y_margins};
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

#[derive(Clone, Debug)]
struct CachedSnipPreview {
    continuum: Vec<f64>,
    fg: Vec<f64>,
    fingerprint: u64,
    net: Vec<f64>,
    x: Vec<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SnipMethod {
    AdaptiveSnip,
    #[default]
    Snip,
}

impl SnipMethod {
    const ALL: [Self; 2] = [Self::Snip, Self::AdaptiveSnip];

    const fn label(self) -> &'static str {
        match self {
            Self::Snip => "SNIP",
            Self::AdaptiveSnip => "Adaptive SNIP",
        }
    }

    const fn to_continuum_method(self) -> ContinuumMethod {
        match self {
            Self::Snip => ContinuumMethod::Snip,
            Self::AdaptiveSnip => ContinuumMethod::AdaptiveSnip,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SnipPreviewFlags {
    log_y: bool,
    show_net_preview: bool,
}

/// Dockable Gamma Tool panel for estimating SNIP / Adaptive SNIP continuum
/// baselines and attaching them as a spectrum's background.
pub struct SnipWindow {
    adaptive_fwhm_mult: f64,
    auto_half_window: bool,
    /// Outbound UI actions and core commands queued when applying SNIP as background.
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    half_window: usize,
    method: SnipMethod,
    plot: Option<Plot1D>,
    preview: Option<CachedSnipPreview>,
    preview_flags: SnipPreviewFlags,
    selected_spectrum: String,
    snip_decreasing: bool,
    snip_lls_transform: bool,
    status_level: StatusLevel,
    status_msg: String,
}

impl std::fmt::Debug for SnipWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnipWindow")
            .field("selected_spectrum", &self.selected_spectrum)
            .field("method", &self.method)
            .field("auto_half_window", &self.auto_half_window)
            .field("half_window", &self.half_window)
            .field("snip_lls_transform", &self.snip_lls_transform)
            .field("snip_decreasing", &self.snip_decreasing)
            .field("adaptive_fwhm_mult", &self.adaptive_fwhm_mult)
            .field("preview_flags", &self.preview_flags)
            .field("status_level", &self.status_level)
            .field("status_msg", &self.status_msg)
            .field("has_plot", &self.plot.is_some())
            .field("has_preview", &self.preview.is_some())
            .finish_non_exhaustive()
    }
}

impl SnipWindow {
    /// Builds the [`ContinuumBaselineConfig`] corresponding to the current UI controls.
    #[must_use]
    pub fn baseline_config(&self) -> ContinuumBaselineConfig {
        ContinuumBaselineConfig {
            max_half_window: (!self.auto_half_window).then_some(self.half_window.clamp(2, 256)),
            snip_decreasing: self.snip_decreasing,
            snip_lls_transform: self.snip_lls_transform,
            adaptive_snip_fwhm_mult: self.adaptive_fwhm_mult.clamp(0.5, 5.0),
            ..Default::default()
        }
    }

    fn compute_fingerprint(&self, name: &str, fg: &[f64]) -> u64 {
        let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3);
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.as_bytes() {
            hash = mix(hash, u64::from(*byte));
        }
        hash = mix(hash, fg.len() as u64);
        for &val in fg {
            hash = mix(hash, val.to_bits());
        }
        hash = mix(hash, self.method as u64);
        hash = mix(hash, u64::from(self.auto_half_window));
        hash = mix(hash, self.half_window as u64);
        hash = mix(hash, u64::from(self.snip_lls_transform));
        hash = mix(hash, u64::from(self.snip_decreasing));
        hash = mix(hash, self.adaptive_fwhm_mult.to_bits());
        hash
    }

    /// Creates a new SNIP tool window with optional GPU `render_state` for its preview plot.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>) -> Self {
        let plot = render_state.map(|rs| {
            let mut plot = Plot1D::new(rs, 0x534e_4950_0001);
            apply_default_y_margins(&mut plot);
            plot
        });
        Self {
            selected_spectrum: String::new(),
            method: SnipMethod::Snip,
            auto_half_window: true,
            half_window: 24,
            snip_lls_transform: true,
            snip_decreasing: true,
            adaptive_fwhm_mult: 1.5,
            preview_flags: SnipPreviewFlags {
                log_y: true,
                show_net_preview: false,
            },
            status_level: StatusLevel::Info,
            status_msg: String::new(),
            plot,
            preview: None,
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
        }
    }

    fn refresh_preview(&mut self, spectrum_mgr: &SpectrumManager) {
        let Some(spec) = spectrum_mgr.get_spectrum(&self.selected_spectrum) else {
            self.preview = None;
            return;
        };
        let Some(x_axis) = spec.x_axis.as_slice() else {
            self.preview = None;
            return;
        };
        let Some(fg_arr) = spec.get_foreground(false, false) else {
            self.preview = None;
            return;
        };
        let Some(fg) = fg_arr.as_slice() else {
            self.preview = None;
            return;
        };
        if x_axis.len() != fg.len() || fg.is_empty() {
            self.preview = None;
            return;
        }

        let fp = self.compute_fingerprint(&self.selected_spectrum, fg);
        if self
            .preview
            .as_ref()
            .is_some_and(|prev| prev.fingerprint == fp)
        {
            return;
        }

        let cfg = self.baseline_config();
        match estimate_spectrum_continuum(spec, self.method.to_continuum_method(), &cfg) {
            Ok(continuum) => {
                let net: Vec<f64> = fg
                    .iter()
                    .zip(continuum.iter())
                    .map(|(&fg_val, &cont_val)| (fg_val - cont_val).max(0.0))
                    .collect();
                self.preview = Some(CachedSnipPreview {
                    fingerprint: fp,
                    x: x_axis.to_vec(),
                    fg: fg.to_vec(),
                    continuum,
                    net,
                });
                if self.status_level == StatusLevel::Error {
                    self.status_msg.clear();
                    self.status_level = StatusLevel::Info;
                }
            }
            Err(err) => {
                self.preview = None;
                self.status_level = StatusLevel::Error;
                self.status_msg = format!("SNIP estimation failed: {err}");
            }
        }
    }

    /// Renders the SNIP Gamma Tool UI. Returns `true` when the user clicks **Close**.
    pub fn render(&mut self, ui: &mut egui::Ui, spectrum_mgr: &SpectrumManager) -> bool {
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let metrics = UiMetrics::from_ui(ui);

        let mut spectrum_names: Vec<String> = spectrum_mgr
            .spectrum_registry
            .iter()
            .filter(|(_, spec)| spec.foreground.is_some())
            .map(|(name, _)| name.clone())
            .collect();
        spectrum_names.sort();

        if !spectrum_names
            .iter()
            .any(|name| name == &self.selected_spectrum)
        {
            self.selected_spectrum = spectrum_names.first().cloned().unwrap_or_default();
            if let Some(spec) = spectrum_mgr.get_spectrum(&self.selected_spectrum)
                && let Some(fg) = &spec.foreground
            {
                self.half_window = default_snip_half_window(fg.channels);
            }
        }

        let has_target = !self.selected_spectrum.is_empty();
        // Reserve bottom footer first so the plot fills remaining vertical space cleanly.
        let footer_h = tokens
            .size
            .pad_sm
            .mul_add(2.0, ui.spacing().interact_size.y)
            + 4.0;
        let body_h = (ui.available_height() - footer_h).max(120.0);

        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), body_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                self.render_body(ui, spectrum_mgr, &spectrum_names, &tokens, &metrics);
            },
        );

        let (close_clicked, apply_clicked) = self.render_footer(ui, has_target);
        if apply_clicked && has_target {
            let method = self.method.to_continuum_method();
            let config = self.baseline_config();
            let target = self.selected_spectrum.clone();
            self.gui_actions
                .push_cmd(AppCommand::EstimateContinuumBackground {
                    target_spectrum: target.clone(),
                    method,
                    config,
                });
            self.status_level = StatusLevel::Info;
            self.status_msg = format!(
                "Applied {} continuum as background for {target}",
                self.method.label()
            );
        }

        close_clicked
    }

    fn render_body(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_mgr: &SpectrumManager,
        spectrum_names: &[String],
        tokens: &luracs_egui_kit::theme_egui::Tokens,
        metrics: &UiMetrics,
    ) {
        Text::new(
            "Intended for high-resolution (HPGe) spectra. Estimates the continuum and sets it as the spectrum's background.",
        )
        .role(TypeRole::Caption)
        .shade(Shade::Muted)
        .show(ui);
        ui.add_space(tokens.size.gap_xs);

        self.render_controls_row1(ui, spectrum_names, metrics);
        self.render_controls_row2(ui);

        if !self.status_msg.is_empty() {
            ui.add_space(tokens.size.gap_xs);
            let msg = match self.status_level {
                StatusLevel::Error => StatusMessage::error(&self.status_msg),
                StatusLevel::Warning => StatusMessage::warning(&self.status_msg),
                StatusLevel::Info => StatusMessage::info(&self.status_msg),
            };
            render_status_strip(ui, msg);
        }

        ui.add_space(tokens.size.gap_xs);
        Divider::horizontal().show(ui);
        ui.add_space(tokens.size.gap_xs);

        self.refresh_preview(spectrum_mgr);
        self.sync_plot(spectrum_mgr, tokens);
        self.render_preview(ui);
    }

    fn render_controls_row1(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_names: &[String],
        metrics: &UiMetrics,
    ) {
        let prev_spectrum = self.selected_spectrum.clone();
        let prev_method = self.method;
        ui.horizontal_wrapped(|ui| {
            Text::new("Spectrum:").show(ui);
            if spectrum_names.is_empty() {
                Text::new("(no spectra loaded)")
                    .shade(Shade::Muted)
                    .show(ui);
            } else {
                let select_w = metrics.clamp_em(12.0, 140.0, 220.0);
                CraftSelect::pairs(
                    "snip_target_spectrum",
                    &mut self.selected_spectrum,
                    spectrum_names
                        .iter()
                        .map(|name| (name.clone(), name.as_str())),
                )
                .a11y_label("Target spectrum for SNIP")
                .width(select_w)
                .show(ui);
            }

            Text::new("Method:").show(ui);
            CraftSelect::pairs(
                "snip_method_select",
                &mut self.method,
                SnipMethod::ALL
                    .iter()
                    .map(|&method| (method, method.label())),
            )
            .a11y_label("SNIP method")
            .width(metrics.clamp_em(9.5, 112.0, 160.0))
            .show(ui);

            Checkbox::new(Bind::bound(&mut self.preview_flags.show_net_preview))
                .label("Net Preview")
                .show(ui);
            Checkbox::new(Bind::bound(&mut self.preview_flags.log_y))
                .label("Log Y")
                .show(ui);
        });
        if self.selected_spectrum != prev_spectrum || self.method != prev_method {
            self.status_msg.clear();
            self.status_level = StatusLevel::Info;
        }
    }

    fn render_controls_row2(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            Checkbox::new(Bind::bound(&mut self.auto_half_window))
                .label("Auto Half-Window")
                .show(ui);
            ui.add_enabled_ui(!self.auto_half_window, |ui| {
                Text::new("Half-Window (ch):").show(ui);
                NumberField::new(&mut self.half_window)
                    .id_salt("snip_half_window")
                    .range(2..=256)
                    .width(72.0)
                    .show(ui);
            });
            Checkbox::new(Bind::bound(&mut self.snip_lls_transform))
                .label("LLS Compression")
                .show(ui);
            if self.method == SnipMethod::Snip {
                Checkbox::new(Bind::bound(&mut self.snip_decreasing))
                    .label("Decreasing Window")
                    .show(ui);
            }
            if self.method == SnipMethod::AdaptiveSnip {
                Text::new("FWHM ×:").show(ui);
                NumberField::new(&mut self.adaptive_fwhm_mult)
                    .id_salt("snip_adaptive_fwhm_mult")
                    .range(0.5_f64..=5.0_f64)
                    .speed(0.1)
                    .decimals(2)
                    .width(68.0)
                    .show(ui);
            }
        });
    }

    fn render_footer(&self, ui: &mut egui::Ui, has_target: bool) -> (bool, bool) {
        let mut close_clicked = false;
        let mut apply_clicked = false;
        let can_apply = has_target && self.preview.is_some();
        render_footer_bar(
            ui,
            |_| {},
            |ui| {
                if Button::new("Close")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    close_clicked = true;
                }
                if Button::new("Apply as Background")
                    .variant(Variant::look(Emphasis::Solid, Tone::Accent))
                    .enabled(can_apply)
                    .show(ui)
                    .clicked()
                {
                    apply_clicked = true;
                }
            },
        );
        (close_clicked, apply_clicked)
    }

    fn render_preview(&mut self, ui: &mut egui::Ui) {
        if let Some(plot) = &mut self.plot {
            drop(luracs_egui_kit::widgets::show_plot_1d(ui, plot));
        } else if let Some(preview) = &self.preview {
            let cont_sum: f64 = preview.continuum.iter().sum();
            Text::new(format!(
                "{} preview ready for {} ({} ch, continuum sum {:.0} counts)",
                self.method.label(),
                self.selected_spectrum,
                preview.continuum.len(),
                cont_sum
            ))
            .shade(Shade::Muted)
            .show(ui);
        } else {
            Text::new("Load a spectrum to preview the SNIP continuum.")
                .shade(Shade::Muted)
                .show(ui);
        }
    }

    /// Re-applies `colors` to the preview `rsplot::Plot1D` widget.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.plot {
            colors.apply_to(plot);
        }
    }

    fn sync_plot(
        &mut self,
        spectrum_mgr: &SpectrumManager,
        tokens: &luracs_egui_kit::theme_egui::Tokens,
    ) {
        let Some(plot) = self.plot.as_mut() else {
            return;
        };
        plot.clear();
        plot.set_graph_x_label("Energy [keV]");
        plot.set_graph_y_label("Counts", YAxis::Left);
        plot.set_y_log(self.preview_flags.log_y);
        plot.set_graph_grid_mode(if self.preview_flags.log_y {
            rsplot::GraphGrid::MajorAndMinor
        } else {
            rsplot::GraphGrid::Major
        });
        if self.preview_flags.log_y {
            plot.set_y_min_pos(Some(1e-2_f64));
        } else {
            plot.set_y_min_pos(Some(0.0_f64));
        }

        let Some(preview) = &self.preview else {
            return;
        };
        let fg_color = spectrum_mgr
            .get_spectrum(&self.selected_spectrum)
            .map_or(tokens.colors.accent.accent, |spec| {
                spec.color_foreground.to_egui()
            });
        let cont_color = tokens.colors.status.warning;
        let net_color = tokens.colors.status.success;

        plot.add_curve_with_legend_and_interpolation(
            &preview.x,
            &preview.fg,
            fg_color,
            "Foreground",
            CurveInterpolation::StepMid,
        );

        let cont_handle = plot.add_curve_with_legend(
            &preview.x,
            &preview.continuum,
            cont_color,
            self.method.label(),
        );
        let mut cont_spec = CurveSpec::new(&preview.x, &preview.continuum, cont_color);
        cont_spec.line_style = LineStyle::Dashed;
        cont_spec.line_width = 2.0;
        plot.update_curve_spec(cont_handle, cont_spec);

        if self.preview_flags.show_net_preview {
            plot.add_curve_with_legend_and_interpolation(
                &preview.x,
                &preview.net,
                net_color,
                "Net (FG − SNIP)",
                CurveInterpolation::StepMid,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use luracs_core::theme::ColorScheme;
    use luracs_domain::SpectrumData;

    use super::*;

    fn make_spectrum_manager_with_hpge(dir: &Path) -> SpectrumManager {
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.to_path_buf(),
            Path::new("/nonexistent"),
        )
        .unwrap();
        let channels = 256_usize;
        let counts: Vec<f64> = (0_u32..256_u32)
            .map(|ch| {
                let x_val = f64::from(ch);
                let bg = 100.0_f64.mul_add((-x_val / 160.0_f64).exp(), 10.0_f64);
                let pk = 1_200.0_f64 * (-0.5_f64 * ((x_val - 120.0_f64) / 2.5_f64).powi(2)).exp();
                bg + pk
            })
            .collect();
        let total: f64 = counts.iter().sum();
        let total_counts = format!("{:.0}", total.max(0.0_f64))
            .parse::<u64>()
            .unwrap_or(0);
        let fg = SpectrumData {
            y_axis: ndarray::Array1::from_vec(counts),
            channels,
            total_counts,
            live_time: 60.0_f64,
            real_time: Some(60.0_f64),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        };
        sm.create_spectrum("HpgeRun", channels, None, false)
            .unwrap();
        sm.set_foreground_spectrum("HpgeRun", luracs_core::ForegroundInput::Raw(fg))
            .unwrap();
        sm
    }

    #[test]
    fn snip_window_preview_computes_snip_and_adaptive_snip_without_resolution_curve() {
        let dir = std::env::temp_dir().join(format!("luracs_snip_preview_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let sm = make_spectrum_manager_with_hpge(&dir);

        let mut win = SnipWindow::new(None);
        win.selected_spectrum = "HpgeRun".into();

        for method in SnipMethod::ALL {
            win.method = method;
            win.refresh_preview(&sm);
            let prev = win
                .preview
                .as_ref()
                .expect("preview must be computed for HPGe spectrum");
            assert_eq!(prev.continuum.len(), 256);
            assert!(
                prev.continuum
                    .iter()
                    .all(|val| val.is_finite() && *val >= 0.0_f64)
            );
            let cont_120 = prev.continuum.get(120).copied().unwrap_or(f64::MAX);
            assert!(
                cont_120 < 250.0_f64,
                "method={method:?} continuum[120]={cont_120} should strip peak",
            );
            let net_120 = prev.net.get(120).copied().unwrap_or(0.0_f64);
            assert!(net_120 > 900.0_f64);
        }

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn snip_window_kittest_apply_queues_estimate_continuum_background() {
        let dir = std::env::temp_dir().join(format!("luracs_snip_apply_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let sm = make_spectrum_manager_with_hpge(&dir);

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(720.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (win, mgr): &mut (SnipWindow, SpectrumManager)| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = win.render(ui, mgr);
                    });
                },
                (SnipWindow::new(None), sm),
            );
        harness.run();

        // Toggle Adaptive SNIP and custom half-window, then click Apply as Background.
        {
            let win = &mut harness.state_mut().0;
            win.method = SnipMethod::AdaptiveSnip;
            win.auto_half_window = false;
            win.half_window = 18;
            win.adaptive_fwhm_mult = 2.0_f64;
        }
        harness.run();
        harness.get_by_label("Apply as Background").click();
        harness.run();

        let actions = harness.state_mut().0.gui_actions.drain();
        assert!(
            actions.iter().any(|action| matches!(
                action,
                luracs_egui_kit::GuiAction::Command(cmd)
                    if matches!(
                        cmd.as_ref(),
                        AppCommand::EstimateContinuumBackground {
                            target_spectrum,
                            method: ContinuumMethod::AdaptiveSnip,
                            config,
                        } if target_spectrum == "HpgeRun"
                            && config.max_half_window == Some(18)
                            && (config.adaptive_snip_fwhm_mult - 2.0_f64).abs() < 1e-6_f64
                    )
            )),
            "Apply as Background must queue EstimateContinuumBackground with exact config"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn snip_window_empty_disables_apply() {
        let dir = std::env::temp_dir().join(format!("luracs_snip_empty_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.clone(),
            Path::new("/nonexistent"),
        )
        .unwrap();

        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(640.0, 420.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, (win, mgr): &mut (SnipWindow, SpectrumManager)| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = win.render(ui, mgr);
                    });
                },
                (SnipWindow::new(None), sm),
            );
        harness.run();
        assert!(
            harness
                .get_by_label("Apply as Background")
                .accesskit_node()
                .is_disabled(),
            "Apply as Background must be disabled when no spectra are loaded"
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
