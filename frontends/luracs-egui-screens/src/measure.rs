//! Timed foreground/background measurement screen with live rate and spectrum
//! plots and N42 measurement report export.

use std::collections::HashMap;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::{Radio, RadioGroup};
use craft_ui_widgets::display::Progress;
use craft_ui_widgets::text::TextField;
use luracs_egui_kit::theme_egui::{ResolvedPlotColorsExt, ToEguiColor};
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use jiff::ZonedDateTime;
use luracs_domain::datetime;
use ndarray::Array1;
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

use luracs_egui_kit::chrome::{ViewportShell, WindowPolicy};
use luracs_egui_kit::layout::{grid_2x2, toolbar};
use luracs_egui_kit::widgets::{apply_default_y_margins, apply_histogram_y_margins};
use luracs_egui_kit::widgets::form_grid::form_grid;
use luracs_egui_kit::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};
use luracs_clients::{WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage};
use luracs_core::SpectrumManager;
use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::theme::{ColorRotator, ColorScheme};
use luracs_domain::{GroundMeasurement, MeasurementReport, Spectrum, SpectrumData};
use luracs_io::N42ReportWriter;

const WIND_DIRECTIONS: [&str; 9] = ["-", "N", "NW", "W", "SW", "S", "SE", "E", "NE"];

#[derive(Debug, Clone, Default)]
struct DetectorStatusSnapshot {
    battery: String,
    state: String,
    connection: String,
}

/// Measurement slot targeted by acquisition controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeasureKind {
    /// Foreground sample acquisition.
    #[default]
    Foreground,
    /// Background reference acquisition.
    Background,
}

/// Screen managing timed foreground/background acquisition, live plots, and
/// N42 measurement report generation.
pub struct MeasureScreen {
    detectors: Vec<String>,
    selected_detector: String,
    statuses: HashMap<String, DetectorStatusSnapshot>,

    hours: u32,
    minutes: u32,
    seconds: u32,
    time_limit_seconds: f64,

    active_kind: MeasureKind,
    measuring: bool,
    fg: Measurement,
    bg: Measurement,
    buffer_real_time: Option<WrappedRealTimePackage>,

    spectrum_plot: Option<Plot1D>,
    count_rate_plot: Option<Plot1D>,
    dose_rate_plot: Option<Plot1D>,
    fg_color: Color32,
    bg_color: Color32,

    report_dialog: ReportFormDialog,
    report_slot: PendingFileSlot<Option<std::path::PathBuf>>,
    completed_notified: bool,
    #[cfg(test)]
    last_grid_rect: egui::Rect,
    #[cfg(test)]
    last_quadrant_rects: [egui::Rect; 4],
}

/// Accumulated state for a single foreground or background measurement.
#[derive(Debug, Clone, Default)]
pub struct Measurement {
    /// Name of the detector that recorded this measurement.
    pub detector_name: String,
    /// Wall-clock timestamp when acquisition first began.
    pub start_time: Option<ZonedDateTime>,
    /// Configured duration limit in seconds.
    #[allow(dead_code)]
    pub duration_limit: u64,
    /// Accumulated live time in seconds.
    pub measurement_time: f64,
    /// Total integrated counts across all channels.
    pub accumulated_counts: f64,
    /// Integrated ambient dose in µSv.
    pub accumulated_dose: f64,
    /// Running mean count rate in counts/s.
    pub mean_count_rate: f64,
    /// Running mean dose rate in µSv/h.
    pub mean_dose_rate: f64,

    /// Differential baseline spectrum from the previous detector packet.
    pub previous_spectrum: Option<Vec<f64>>,
    /// Differential baseline live time (in seconds) from the previous packet.
    pub previous_live_time: Option<f64>,
    /// Accumulated differential channel counts.
    pub spectrum: Option<Vec<f64>>,

    /// Time-series of count-rate samples in counts/s.
    pub count_rate_data: Vec<f64>,
    /// Time-series of dose-rate samples in µSv/h.
    pub dose_rate_data: Vec<f64>,
    /// Elapsed live-time axis (in seconds) aligned with rate series.
    pub rate_axis: Vec<f64>,
    /// Calibrated energy axis in keV (or raw channel indices when uncalibrated).
    pub x_axis: Option<Vec<f64>>,
    /// Polynomial energy calibration coefficients, highest degree first.
    pub calibration_coefficients: Option<Vec<f64>>,
    /// Wall-clock timestamps recorded each time acquisition was paused/stopped.
    pub stop_timestamps: Vec<ZonedDateTime>,
}

/// Modal form collecting environmental and operator metadata for an N42 report.
#[derive(Debug, Clone, Default)]
pub struct ReportFormDialog {
    /// Whether the report metadata dialog is currently visible.
    pub open: bool,
    /// Operator or report author name.
    pub author_name: String,
    /// Measurement site description.
    pub location: String,
    /// Site longitude in decimal degrees (`-180..=180`).
    pub longitude: f64,
    /// Site latitude in decimal degrees (`-90..=90`).
    pub latitude: f64,
    /// Free-text weather summary.
    pub weather: String,
    /// Index into the compass wind-direction table (`0..=8`).
    pub wind_direction_idx: usize,
    /// Wind speed in m/s.
    pub wind_speed: f64,
    /// Ambient air temperature in °C.
    pub air_temperature: f64,
    /// Free-text operator remarks.
    pub remark: String,
}

#[allow(clippy::too_many_arguments)]
fn draw_rate_plot(
    plot_opt: &mut Option<Plot1D>,
    fg_x: &[f64],
    fg_y: &[f64],
    bg_x: &[f64],
    bg_y: &[f64],
    fg_color: Color32,
    bg_color: Color32,
    delay: f64,
    ui: &mut egui::Ui,
) {
    let Some(plot) = plot_opt else {
        return;
    };
    plot.clear();

    for (label, xs, ys, color) in [
        ("Foreground", fg_x, fg_y, fg_color),
        ("Background", bg_x, bg_y, bg_color),
    ] {
        let pairs: Vec<(f64, f64)> = xs
            .iter()
            .zip(ys.iter())
            .filter(|(_, y)| y.is_finite())
            .map(|(&x, &y)| (x + delay, y))
            .collect();
        if !pairs.is_empty() {
            let px: Vec<f64> = pairs.iter().map(|p| p.0).collect();
            let py: Vec<f64> = pairs.iter().map(|p| p.1).collect();
            plot.add_curve_with_legend_and_interpolation(
                &px,
                &py,
                color,
                label,
                CurveInterpolation::Linear,
            );
        }
    }

    plot.show(ui);
}

fn draw_spectrum_plot(
    plot_opt: &mut Option<Plot1D>,
    fg: &Measurement,
    bg: &Measurement,
    fg_color: Color32,
    bg_color: Color32,
    ui: &mut egui::Ui,
) {
    let Some(plot) = plot_opt else {
        return;
    };
    plot.clear();

    for (label, m, color) in [("Foreground", fg, fg_color), ("Background", bg, bg_color)] {
        if let (Some(x), Some(y)) = (&m.x_axis, &m.spectrum)
            && !x.is_empty()
            && x.len() == y.len()
        {
            let div = m.measurement_time.max(1.0);
            let scaled: Vec<f64> = y.iter().map(|&v| v / div).collect();

            let fill_color = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 80);
            let fill_h = plot.add_curve(x, &scaled, fill_color);
            let mut fill_spec = CurveSpec::new(x, &scaled, fill_color);
            fill_spec.line_style = LineStyle::None;
            fill_spec.fill = true;
            fill_spec.interpolation = CurveInterpolation::StepMid;
            plot.update_curve_spec(fill_h, fill_spec);

            plot.add_curve_with_legend_and_interpolation(
                x,
                &scaled,
                color,
                label,
                CurveInterpolation::StepMid,
            );
        }
    }

    plot.show(ui);
}

/// Formats a duration in seconds as `HH:MM:SS`.
#[must_use]
pub fn format_hms(total_secs: u64) -> String {
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// Formats the plain-text foreground and background measurement summary panel.
#[must_use]
pub fn format_summary(fg: &Measurement, bg: &Measurement, spectrum_update_delay: f64) -> String {
    let rate = 1.0 / spectrum_update_delay.max(1e-4);
    format!(
        "Detector: {}\n\
         --- Foreground Summary ---\n\
         Measurement Rate: {:.2}/s\n\
         Measurement Time: {}\n\n\
         Total Counts: {}\n\
         Mean Count Rate: {:.2} /s\n\
         Total Dose: {:.4} µSv\n\
         Mean Dose Rate: {:.3} µSv/h\n\n\
         --- Background Summary ---\n\
         Measurement Rate: {:.2}/s\n\
         Measurement Time: {}\n\n\
         Total Counts: {}\n\
         Mean Count Rate: {:.2} /s\n\
         Total Dose: {:.4} µSv\n\
         Mean Dose Rate: {:.3} µSv/h\n",
        fg.detector_name,
        rate,
        format_hms(fg.measurement_time.round() as u64),
        fg.accumulated_counts.round() as u64,
        fg.mean_count_rate,
        fg.accumulated_dose,
        fg.mean_dose_rate,
        rate,
        format_hms(bg.measurement_time.round() as u64),
        bg.accumulated_counts.round() as u64,
        bg.mean_count_rate,
        bg.accumulated_dose,
        bg.mean_dose_rate,
    )
}

impl MeasureScreen {
    const fn active_measurement(&self) -> &Measurement {
        match self.active_kind {
            MeasureKind::Foreground => &self.fg,
            MeasureKind::Background => &self.bg,
        }
    }
    const fn active_measurement_mut(&mut self) -> &mut Measurement {
        match self.active_kind {
            MeasureKind::Foreground => &mut self.fg,
            MeasureKind::Background => &mut self.bg,
        }
    }
    /// Stops acquisition and clears the currently active measurement slot.
    pub fn clear_active_measurement(&mut self) {
        self.measuring = false;
        self.completed_notified = false;
        match self.active_kind {
            MeasureKind::Foreground => self.fg = Measurement::default(),
            MeasureKind::Background => self.bg = Measurement::default(),
        }
    }
    fn confirm_time(&mut self) {
        let total =
            u64::from(self.hours) * 3600 + u64::from(self.minutes) * 60 + u64::from(self.seconds);
        self.time_limit_seconds = total as f64;
        self.completed_notified = false;
    }
    /// Exports the recorded foreground/background spectra and form metadata as
    /// an N42 XML report at `path`.
    ///
    /// # Errors
    ///
    /// Returns an error if no spectrum channels have been recorded yet, or if
    /// [`N42ReportWriter`] fails to serialize or write the XML file.
    pub fn export_report_to_path(&self, path: &std::path::Path) -> Result<(), String> {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("MeasurementReport")
            .to_string();

        let fg_y = self.fg.spectrum.clone().unwrap_or_default();
        let channels = fg_y
            .len()
            .max(self.bg.spectrum.as_ref().map_or(0, Vec::len));
        if channels == 0 {
            return Err("No spectrum channels recorded to export.".to_string());
        }

        let mut spec = Spectrum::new(channels, &stem);
        spec.instrument_id = Some(self.fg.detector_name.clone());

        if !fg_y.is_empty() {
            spec.set_foreground(
                SpectrumData {
                    y_axis: Array1::from_vec(fg_y),
                    channels,
                    total_counts: self.fg.accumulated_counts.round() as u64,
                    live_time: self.fg.measurement_time,
                    real_time: None,
                    avg_dose_rate: Some(self.fg.mean_dose_rate),
                    avg_cps: Some(self.fg.mean_count_rate),
                    start_date: self.fg.start_time.clone(),
                    end_date: None,
                    spectrum_name: Some(stem.clone()),
                    instrument: None,
                },
                None,
            );
        }

        if self.bg.measurement_time > 0.0
            && let Some(bg_y) = self.bg.spectrum.clone()
        {
            spec.set_background(
                SpectrumData {
                    y_axis: Array1::from_vec(bg_y),
                    channels,
                    total_counts: self.bg.accumulated_counts.round() as u64,
                    live_time: self.bg.measurement_time,
                    real_time: None,
                    avg_dose_rate: Some(self.bg.mean_dose_rate),
                    avg_cps: Some(self.bg.mean_count_rate),
                    start_date: self.bg.start_time.clone(),
                    end_date: None,
                    spectrum_name: Some(stem),
                    instrument: None,
                },
                None,
            );
        }

        if let Some(cal) = self
            .fg
            .calibration_coefficients
            .clone()
            .or_else(|| self.bg.calibration_coefficients.clone())
        {
            spec.apply_calibration(cal);
        }

        let form = &self.report_dialog;
        let report = MeasurementReport {
            date: datetime::now(),
            author_name: form.author_name.clone(),
            location: form.location.clone(),
            longitude: form.longitude,
            latitude: form.latitude,
            weather: form.weather.clone(),
            wind_direction: WIND_DIRECTIONS[form.wind_direction_idx].to_string(),
            wind_speed: form.wind_speed,
            air_temperature: form.air_temperature,
            remark: form.remark.replace('\n', "; ").trim().to_string(),
            fg_measurement: self.fg.to_ground_measurement(),
            bg_measurement: self.bg.to_ground_measurement(),
        };

        N42ReportWriter::new(&spec, path, &report)
            .and_then(|w| w.write_out())
            .map_err(|e| format!("Failed to write report: {e}"))
    }
    /// Returns `true` if the active measurement slot has accumulated live time.
    pub const fn has_active_measurement(&self) -> bool {
        self.active_measurement().measurement_time > 0.0
    }
    /// Returns `true` if either foreground or background has recorded data.
    pub const fn has_recorded_data(&self) -> bool {
        self.fg.measurement_time > 0.0 || self.bg.measurement_time > 0.0
    }
    /// Returns `true` if a non-zero acquisition time limit is configured.
    pub const fn has_time_limit(&self) -> bool {
        self.time_limit_seconds > 0.0
    }
    /// Returns `true` when no detector is currently selected.
    pub const fn is_detector_empty(&self) -> bool {
        self.selected_detector.is_empty()
    }

    /// Creates a new measurement screen with optional GPU-backed plots.
    pub fn new(render_state: Option<&RenderState>, scheme: ColorScheme) -> Self {
        let (spectrum_plot, count_rate_plot, dose_rate_plot) =
            render_state.map_or((None, None, None), |rs| {
                let mut spectrum_plot = Plot1D::new(rs, 0x4001);
                apply_histogram_y_margins(&mut spectrum_plot);
                spectrum_plot.set_y_min_pos(Some(0.0));
                spectrum_plot.set_graph_x_label("Energy [keV]");
                spectrum_plot.set_graph_y_label("Counts per Channel per Second", YAxis::Left);

                let mut count_rate_plot = Plot1D::new(rs, 0x4002);
                apply_default_y_margins(&mut count_rate_plot);
                count_rate_plot.set_graph_x_label("Measurement Time [s]");
                count_rate_plot.set_graph_y_label("Count Rate [/s]", YAxis::Left);

                let mut dose_rate_plot = Plot1D::new(rs, 0x4003);
                apply_default_y_margins(&mut dose_rate_plot);
                dose_rate_plot.set_graph_x_label("Measurement Time [s]");
                dose_rate_plot.set_graph_y_label("Dose Rate [µSv/h]", YAxis::Left);

                (
                    Some(spectrum_plot),
                    Some(count_rate_plot),
                    Some(dose_rate_plot),
                )
            });

        let mut rotator = ColorRotator::new(scheme);
        let fg_color = rotator.next_color().to_egui();
        let _ = rotator.next_color(); // Skip the second palette slot for stronger fg/bg contrast.
        let bg_color = rotator.next_color().to_egui();

        Self {
            detectors: Vec::new(),
            selected_detector: String::new(),
            statuses: HashMap::new(),
            hours: 0,
            minutes: 0,
            seconds: 0,
            time_limit_seconds: 0.0,
            active_kind: MeasureKind::Foreground,
            measuring: false,
            fg: Measurement::default(),
            bg: Measurement::default(),
            buffer_real_time: None,
            spectrum_plot,
            count_rate_plot,
            dose_rate_plot,
            fg_color,
            bg_color,
            report_dialog: ReportFormDialog::default(),
            report_slot: PendingFileSlot::default(),
            completed_notified: false,
            #[cfg(test)]
            last_grid_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_quadrant_rects: [egui::Rect::NOTHING; 4],
        }
    }
    /// Registers a connected detector and selects it if none is active.
    pub fn on_device_connected(&mut self, name: &str) {
        if !self.detectors.iter().any(|d| d == name) {
            self.detectors.push(name.to_string());
        }
        if self.selected_detector.is_empty() {
            self.selected_detector = name.to_string();
        }
        self.statuses.entry(name.to_string()).or_default();
    }
    /// Removes a disconnected detector and falls back to the first remaining one.
    pub fn on_device_removed(&mut self, name: &str) {
        self.detectors.retain(|d| d != name);
        self.statuses.remove(name);
        if self.selected_detector == name {
            self.selected_detector = self.detectors.first().cloned().unwrap_or_default();
        }
    }
    /// Buffers the latest real-time rate sample for the selected detector while measuring.
    pub fn on_realtime_updated(&mut self, name: &str, rt: &WrappedRealTimePackage) {
        if !self.measuring || name != self.selected_detector {
            return;
        }
        self.buffer_real_time = Some(rt.clone());
    }
    /// Integrates an incoming detector spectrum packet into the active measurement.
    ///
    /// Returns `Some((title, message))` when a timed measurement reaches its
    /// configured duration limit.
    pub fn on_spectrum_updated(
        &mut self,
        name: &str,
        spectrum: &WrappedSpectrumPackage,
        spectrum_manager: &SpectrumManager,
        spectrum_update_delay: f64,
    ) -> Option<(String, String)> {
        if !self.measuring || name != self.selected_detector {
            return None;
        }

        // NOTE: 50 ms live-time tolerance avoids waiting an extra polling
        // interval when floating-point accumulation stops just shy of the limit.
        if self.time_limit_seconds > 0.0
            && (self.time_limit_seconds - self.active_measurement().measurement_time) < 0.05
        {
            self.stop_measurement();
            if !self.completed_notified {
                self.completed_notified = true;
                return Some((
                    "Info".into(),
                    "Measurement time reached. Increase the measurement duration to continue."
                        .into(),
                ));
            }
            return None;
        }

        let mut calib_from_mgr: Option<(Option<Vec<f64>>, usize)> = None;
        if self.active_measurement().x_axis.is_none() {
            if spectrum.calib_coeff.is_none()
                && let Some(mgr_spec) = spectrum_manager.get_spectrum(name)
                && mgr_spec.calibrated
            {
                calib_from_mgr =
                    Some((mgr_spec.calibration_coefficients.clone(), mgr_spec.channels));
            } else {
                calib_from_mgr = Some((spectrum.calib_coeff.clone(), spectrum.y_axis.len()));
            }
        }

        let rt_buf = self.buffer_real_time.clone();
        let m = self.active_measurement_mut();
        if m.measurement_time == 0.0 && m.start_time.is_none() {
            m.start_time = Some(datetime::now());
        }
        if let Some((coeffs, ch)) = calib_from_mgr {
            m.set_calibration(coeffs.as_deref(), ch);
        }
        if let Some(rt) = &rt_buf {
            m.update_real_time(rt, spectrum_update_delay);
        }
        if let Some(slice) = spectrum.y_axis.as_slice() {
            m.push_spectrum(slice, spectrum.live_time);
        } else {
            let owned: Vec<f64> = spectrum.y_axis.iter().copied().collect();
            m.push_spectrum(&owned, spectrum.live_time);
        }

        if self.time_limit_seconds > 0.0
            && (self.time_limit_seconds - self.active_measurement().measurement_time) < 0.05
        {
            self.stop_measurement();
            if !self.completed_notified {
                self.completed_notified = true;
                return Some((
                    "Measurement Completed".into(),
                    "The measurement has completed successfully.\nData collection has stopped because the configured collection time was reached.".into(),
                ));
            }
        }

        None
    }
    /// Updates the cached battery, state, and connection labels for `name`.
    pub fn on_status_updated(&mut self, name: &str, status: &WrappedStatusPackage) {
        let entry = self.statuses.entry(name.to_string()).or_default();
        entry.battery = status
            .battery
            .map_or_else(|| "N/A".into(), |b| format!("{b}%"));
        entry.state = status
            .device_state
            .map_or_else(|| "Unknown".into(), |s| format!("{s:?}"));
        entry.connection = status
            .connection_type
            .map_or_else(|| "Unknown".into(), |c| format!("{c:?}"));
    }
    /// Opens the N42 measurement report metadata dialog.
    pub const fn open_report_dialog(&mut self) {
        self.report_dialog.open();
    }
    /// Renders the measurement screen, modal prompts, and report export dialog.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        settings: &SharedSettings,
        modal_stack: &mut Vec<Modal>,
    ) {
        if let Some(Some(path)) = self.report_slot.take_ready() {
            if let Some(parent) = path.parent() {
                settings.write_settings().paths.last_opened_dir = parent.to_path_buf();
            }
            match self.export_report_to_path(&path) {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "Exported measurement report");
                    modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                        "Report Exported",
                        format!("Saved measurement report to {}", path.display()),
                    ))));
                }
                Err(e) => {
                    tracing::error!(path = %path.display(), error = %e, "Failed to export measurement report");
                    modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                        "Report Export Failed",
                        e,
                    ))));
                }
            }
        }

        let spectrum_update_delay = settings
            .read_settings()
            .scanning
            .spectrum_update_delay_s
            .max(0.05);

        let (pending_detector_change, request_start, request_clear, request_report) =
            self.render_screen(ui, spectrum_update_delay);

        if let Some(new_det) = pending_detector_change {
            if self.has_recorded_data() {
                modal_stack.push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                    "Change Detector",
                    "Changing detector will reset all previous measurements and all unsaved data will be lost!",
                    ConfirmAction::MeasureChangeDetector(new_det),
                ))));
            } else {
                self.set_detector(new_det);
            }
        }

        if request_start {
            if self.is_detector_empty() {
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "No Detector",
                    "The measurement could not be started because no detector is connected.",
                ))));
            } else if !self.has_time_limit() {
                modal_stack.push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                    "Confirm",
                    "No time limit for the measurement has been set. Are you sure you want to continue?",
                    ConfirmAction::MeasureStartWithoutTimeLimit,
                ))));
            } else {
                self.start_measuring();
            }
        }

        if request_clear {
            modal_stack.push(Modal::root(ModalKind::Confirm(ConfirmModal::new(
                "Confirm",
                "Do you want to clear the current measurement? All acquired data will be lost.",
                ConfirmAction::MeasureClear,
            ))));
        }

        if request_report {
            if !self.has_active_measurement() {
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "No Measurement",
                    "No measurement to report on.",
                ))));
            } else {
                self.open_report_dialog();
            }
        }

        if self.render_report_dialog(ui) {
            let timestamp = datetime::now().strftime("%Y-%m-%d_%H-%M-%S");
            let default_name = format!("MeasurementReport_{timestamp}.xml");
            let last_dir = settings.read_settings().paths.last_opened_dir.clone();
            let dialog = luracs_egui_kit::FileDialog::save()
                .filter("XML Report", &["xml"])
                .file_name(default_name)
                .directory(luracs_core::initial_dialog_dir(&last_dir));
            self.report_slot.save_file(ui.ctx(), dialog);
        }
    }
    fn render_central_grid(&mut self, ui: &mut egui::Ui, spectrum_update_delay: f64) {
        #[cfg(test)]
        {
            self.last_grid_rect = ui.available_rect_before_wrap();
        }
        #[cfg(test)]
        let (mut q0, mut q1, mut q2, mut q3) = (
            egui::Rect::NOTHING,
            egui::Rect::NOTHING,
            egui::Rect::NOTHING,
            egui::Rect::NOTHING,
        );

        let fg = &self.fg;
        let bg = &self.bg;
        let fg_color = self.fg_color;
        let bg_color = self.bg_color;
        let spectrum_plot = &mut self.spectrum_plot;
        let count_rate_plot = &mut self.count_rate_plot;
        let dose_rate_plot = &mut self.dose_rate_plot;

        grid_2x2(
            ui,
            "measure_central_grid",
            |ui| {
                #[cfg(test)]
                {
                    q0 = ui.max_rect();
                }
                let avail = ui.available_size();
                let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
                let control_cr = egui::CornerRadius::same(
                    tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8,
                );
                let pad = tokens.size.pad_sm.round().clamp(0.0, 127.0);
                egui::Frame::NONE
                    .fill(tokens.colors.surface.field)
                    .stroke(egui::Stroke::new(
                        tokens.shape.stroke_width,
                        tokens.colors.line.border,
                    ))
                    .corner_radius(control_cr)
                    .inner_margin(egui::Margin::same(pad as i8))
                    .show(ui, |ui| {
                        let inset = 2.0 * (pad + tokens.shape.stroke_width);
                        let inner_w = (avail.x - inset).max(40.0);
                        let inner_h = (avail.y - inset).max(40.0);
                        ui.set_min_size(egui::vec2(inner_w, inner_h));
                        egui::ScrollArea::vertical()
                            .id_salt("measure_summary_scroll")
                            .max_height(inner_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(format_summary(
                                            fg,
                                            bg,
                                            spectrum_update_delay,
                                        ))
                                        .monospace(),
                                    )
                                    .wrap(),
                                );
                            });
                    });
            },
            |ui| {
                #[cfg(test)]
                {
                    q1 = ui.max_rect();
                }
                draw_spectrum_plot(spectrum_plot, fg, bg, fg_color, bg_color, ui);
            },
            |ui| {
                #[cfg(test)]
                {
                    q2 = ui.max_rect();
                }
                draw_rate_plot(
                    count_rate_plot,
                    &fg.rate_axis,
                    &fg.count_rate_data,
                    &bg.rate_axis,
                    &bg.count_rate_data,
                    fg_color,
                    bg_color,
                    spectrum_update_delay,
                    ui,
                );
            },
            |ui| {
                #[cfg(test)]
                {
                    q3 = ui.max_rect();
                }
                draw_rate_plot(
                    dose_rate_plot,
                    &fg.rate_axis,
                    &fg.dose_rate_data,
                    &bg.rate_axis,
                    &bg.dose_rate_data,
                    fg_color,
                    bg_color,
                    spectrum_update_delay,
                    ui,
                );
            },
        );

        #[cfg(test)]
        {
            self.last_quadrant_rects = [q0, q1, q2, q3];
        }
    }
    fn render_controls_row(&mut self, ui: &mut egui::Ui) -> (bool, bool, bool) {
        let mut request_start = false;
        let mut request_clear = false;
        let mut request_report = false;

        toolbar(ui, |ui| {
            ui.strong("Controls");

            let prev_kind = self.active_kind;
            RadioGroup::new("Measurement kind", Bind::bound(&mut self.active_kind)).show(
                ui,
                |ui, _cx| {
                    ui.horizontal(|ui| {
                        Radio::new(MeasureKind::Foreground)
                            .label("Foreground")
                            .show(ui);
                        Radio::new(MeasureKind::Background)
                            .label("Background")
                            .show(ui);
                    });
                },
            );
            if self.active_kind != prev_kind {
                let new_kind = self.active_kind;
                self.active_kind = prev_kind;
                self.stop_measurement();
                self.active_kind = new_kind;
            }

            let start_label = if self.measuring {
                "Measuring..."
            } else {
                "Start Measurement"
            };
            if Button::new(start_label)
                .variant(Variant::PRIMARY)
                .enabled(!self.measuring)
                .show(ui)
                .clicked()
            {
                request_start = true;
            }

            if Button::new("Stop Measurement")
                .variant(Variant::SECONDARY)
                .enabled(self.measuring)
                .show(ui)
                .clicked()
            {
                self.stop_measurement();
            }

            if Button::new("Clear Measurement")
                .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                .show(ui)
                .clicked()
            {
                request_clear = true;
            }

            if Button::new("Make Report")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                request_report = true;
            }
        });

        (request_start, request_clear, request_report)
    }
    fn render_detector_status_row(&self, ui: &mut egui::Ui) -> Option<String> {
        let mut pending_detector_change = None;
        toolbar(ui, |ui| {
            ui.label("Detector:");
            let current_det = self.selected_detector.clone();
            let mut chosen = current_det.clone();
            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "measure_detector_combo",
                &mut chosen,
                self.detectors.iter().map(|det| (det.clone(), det.as_str())),
            )
            .a11y_label("Detector")
            .unlisted_label("(none)")
            .width(180.0 * em)
            .show(ui);
            if chosen != current_det {
                pending_detector_change = Some(chosen);
            }

            let snap = self
                .statuses
                .get(&self.selected_detector)
                .cloned()
                .unwrap_or_default();

            let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
            let state_color = match snap.state.as_str() {
                "Connected" => Some(tokens.colors.status.success),
                "Connecting" | "Stopping" => Some(tokens.colors.status.warning),
                "ConnectionFailed" | "ConnectionLost" | "Error" => Some(tokens.colors.status.error),
                _ => None,
            };
            fn display_val(v: &str) -> String {
                if v.is_empty() {
                    "—".to_owned()
                } else {
                    v.to_owned()
                }
            }

            let mut battery_text = display_val(&snap.battery);
            let mut status_text = display_val(&snap.state);
            let mut conn_text = display_val(&snap.connection);

            ui.weak("Battery");
            ui.add(
                egui::TextEdit::singleline(&mut battery_text)
                    .interactive(false)
                    .desired_width(84.0 * em),
            );
            ui.weak("Status");
            let mut status_edit = egui::TextEdit::singleline(&mut status_text)
                .interactive(false)
                .desired_width(124.0 * em);
            if let Some(color) = state_color {
                status_edit = status_edit.text_color(color);
            }
            ui.add(status_edit);
            ui.weak("Connection");
            ui.add(
                egui::TextEdit::singleline(&mut conn_text)
                    .interactive(false)
                    .desired_width(116.0 * em),
            );
        });
        pending_detector_change
    }
    /// Renders the report metadata dialog and returns `true` when submitted.
    pub fn render_report_dialog(&mut self, ui: &egui::Ui) -> bool {
        self.report_dialog.render(ui)
    }
    /// Renders the status bar, timer controls, action bar, and 2x2 plot grid.
    ///
    /// Returns `(pending_detector_change, request_start, request_clear, request_report)`.
    pub fn render_screen(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_update_delay: f64,
    ) -> (Option<String>, bool, bool, bool) {
        let pending_detector_change = self.render_detector_status_row(ui);
        self.render_timer_row(ui);
        let (request_start, request_clear, request_report) = self.render_controls_row(ui);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        self.render_central_grid(ui, spectrum_update_delay);

        (
            pending_detector_change,
            request_start,
            request_clear,
            request_report,
        )
    }
    fn render_timer_row(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        toolbar(ui, |ui| {
            ui.strong("Timer");
            ui.label("Hours:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.hours)
                .id_salt("measure_timer_hours")
                .range(0..=100)
                .width(60.0 * em)
                .show(ui);
            ui.label("Minutes:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.minutes)
                .id_salt("measure_timer_minutes")
                .range(0..=59)
                .width(60.0 * em)
                .show(ui);
            ui.label("Seconds:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.seconds)
                .id_salt("measure_timer_seconds")
                .range(0..=59)
                .width(60.0 * em)
                .show(ui);

            if Button::new("Confirm Time")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                self.confirm_time();
            }

            let elapsed = self.active_measurement().measurement_time;
            let limit = self.time_limit_seconds;
            let (fraction, text) = if limit > 0.0 {
                let rem = (limit - elapsed).max(0.0).round() as u64;
                (
                    (elapsed / limit).clamp(0.0, 1.0) as f32,
                    format!("Remaining: {}", format_hms(rem)),
                )
            } else {
                (0.0, "Remaining: 00:00:00".to_string())
            };
            Progress::new(fraction)
                .label(text)
                .sizing(craft_ui_contract::contract::Sizing::FillWidth)
                .show(ui);
        });
    }
    /// Stops acquisition and resets both foreground and background measurements.
    pub fn reset_all_measurements(&mut self) {
        self.measuring = false;
        self.completed_notified = false;
        self.fg = Measurement::default();
        self.bg = Measurement::default();
    }
    /// Applies updated plot theme colors to the spectrum and rate plots.
    pub fn retheme(&mut self, colors: &luracs_core::theme::ResolvedPlotColors) {
        if let Some(plot) = &mut self.spectrum_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.count_rate_plot {
            colors.apply_to(plot);
        }
        if let Some(plot) = &mut self.dose_rate_plot {
            colors.apply_to(plot);
        }
    }
    /// Sets the active detector name for subsequent measurements.
    pub fn set_detector(&mut self, det: String) {
        self.selected_detector = det;
    }
    /// Begins or resumes acquisition into the active measurement slot.
    pub const fn start_measuring(&mut self) {
        self.completed_notified = false;
        self.measuring = true;
    }
    /// Pauses acquisition and clears the differential baseline so resuming does
    /// not attribute idle detector counts to this measurement.
    pub fn stop_measurement(&mut self) {
        self.measuring = false;
        let det = self.selected_detector.clone();
        let m = self.active_measurement_mut();
        if m.previous_spectrum.is_some() {
            m.stop_timestamps.push(datetime::now());
        }
        m.detector_name = det;
        // INVARIANT: clearing the differential baseline on stop ensures the
        // first packet after resume re-seeds `previous_spectrum`/`previous_live_time`
        // rather than adding counts accumulated while paused.
        m.previous_spectrum = None;
        m.previous_live_time = None;
    }
}

impl Measurement {
    /// Accumulates differential counts and live time from a cumulative detector
    /// spectrum packet.
    pub fn push_spectrum(&mut self, y_axis: &[f64], live_time: f64) {
        // INVARIANT: the first packet of a run (or after a pause/resume) seeds
        // the differential baseline without adding counts or live time.
        let Some(prev_spec) = &self.previous_spectrum else {
            self.previous_spectrum = Some(y_axis.to_vec());
            self.previous_live_time = Some(live_time);
            if self.spectrum.is_none() {
                self.spectrum = Some(vec![0.0; y_axis.len()]);
            }
            return;
        };

        let acc = self.spectrum.get_or_insert_with(|| vec![0.0; y_axis.len()]);
        if acc.len() != y_axis.len() {
            acc.resize(y_axis.len(), 0.0);
        }

        for (i, (&curr, &prev)) in y_axis.iter().zip(prev_spec.iter()).enumerate() {
            acc[i] += (curr - prev).max(0.0);
        }

        self.accumulated_counts = acc.iter().sum();
        if let Some(prev_live) = self.previous_live_time {
            self.measurement_time += (live_time - prev_live).max(0.0);
        }

        self.previous_spectrum = Some(y_axis.to_vec());
        self.previous_live_time = Some(live_time);
    }

    /// Computes `x_axis` from polynomial calibration coefficients (highest
    /// degree first), or falls back to raw channel indices when `coeffs` is `None`.
    pub fn set_calibration(&mut self, coeffs: Option<&[f64]>, channels: usize) {
        if let Some(c) = coeffs {
            let x: Vec<f64> = (0..channels)
                .map(|ch| {
                    let xf = ch as f64;
                    c.iter().fold(0.0_f64, |acc, &coef| acc.mul_add(xf, coef))
                })
                .collect();
            self.x_axis = Some(x);
            self.calibration_coefficients = Some(c.to_vec());
        } else {
            self.x_axis = Some((0..channels).map(|ch| ch as f64).collect());
            self.calibration_coefficients = None;
        }
    }

    /// Converts this live measurement state into a serializable [`GroundMeasurement`].
    #[must_use]
    pub fn to_ground_measurement(&self) -> GroundMeasurement {
        GroundMeasurement {
            detector_name: self.detector_name.clone(),
            start_time: self.start_time.clone(),
            measurement_time: self.measurement_time,
            accumulated_counts: self.accumulated_counts,
            accumulated_dose: self.accumulated_dose,
            mean_count_rate: self.mean_count_rate,
            mean_dose_rate: self.mean_dose_rate,
            stop_timestamps: self.stop_timestamps.clone(),
            count_rate_data: self.count_rate_data.clone(),
            dose_rate_data: self.dose_rate_data.clone(),
            rate_axis: self.rate_axis.clone(),
        }
    }

    /// Appends a real-time count-rate and dose-rate sample and integrates dose.
    pub fn update_real_time(&mut self, rt: &WrappedRealTimePackage, spectrum_update_delay: f64) {
        if self.previous_spectrum.is_none() {
            return;
        }

        self.count_rate_data.push(rt.cps);
        self.dose_rate_data.push(rt.dr);
        self.rate_axis.push(self.measurement_time);

        if !self.count_rate_data.is_empty() {
            let sum_cps: f64 = self.count_rate_data.iter().sum();
            self.mean_count_rate = sum_cps / (self.count_rate_data.len() as f64);
        } else {
            self.mean_count_rate = rt.cps;
        }

        if !self.dose_rate_data.is_empty() {
            let valid: Vec<f64> = self
                .dose_rate_data
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .collect();
            if !valid.is_empty() {
                self.mean_dose_rate = valid.iter().sum::<f64>() / (valid.len() as f64);
            }
        } else if rt.dr.is_finite() {
            self.mean_dose_rate = rt.dr;
        }

        if rt.dr.is_finite() {
            // NOTE: `rt.dr` is in µSv/h and `spectrum_update_delay` is in seconds,
            // so dividing by 3600 integrates dose in µSv.
            self.accumulated_dose += rt.dr * spectrum_update_delay / 3600.0;
        }
    }
}

impl ReportFormDialog {
    /// Marks the report form dialog as open.
    pub const fn open(&mut self) {
        self.open = true;
    }
    fn render(&mut self, ui: &egui::Ui) -> bool {
        if !self.open {
            return false;
        }

        let mut submitted = false;
        let mut close_requested = false;

        let outcome = ViewportShell::new(
            "measure_report_form_dialog",
            "Measurement Report Details",
            WindowPolicy::Fixed {
                base_size: [440.0, 410.0],
            },
        )
        .show(
            ui,
            |ui| self.render_body(ui),
            |_| {},
            |ui| {
                if Button::new("Cancel")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    close_requested = true;
                }
                if Button::new("Next →")
                    .variant(Variant::PRIMARY)
                    .show(ui)
                    .clicked()
                {
                    submitted = true;
                    close_requested = true;
                }
            },
        );

        if outcome.close_requested || close_requested {
            self.open = false;
        }

        submitted
    }
    fn render_body(&mut self, ui: &mut egui::Ui) {
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        ui.heading("Enter additional report information");
        ui.add_space(tokens.size.gap_sm);

        form_grid(ui, "report_form_grid", 2, |ui| {
            ui.label("Name:");
            TextField::new("Name", Bind::bound(&mut self.author_name)).show(ui);
            ui.end_row();

            ui.label("Location:");
            TextField::new("Location", Bind::bound(&mut self.location)).show(ui);
            ui.end_row();

            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            ui.label("Longitude (°):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.longitude)
                .id_salt("report_longitude")
                .range(-180.0..=180.0)
                .speed(0.0001)
                .decimals(6)
                .width(120.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Latitude (°):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.latitude)
                .id_salt("report_latitude")
                .range(-90.0..=90.0)
                .speed(0.0001)
                .decimals(6)
                .width(120.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Weather:");
            TextField::new("Weather", Bind::bound(&mut self.weather)).show(ui);
            ui.end_row();

            ui.label("Wind Direction:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "report_wind_dir",
                &mut self.wind_direction_idx,
                WIND_DIRECTIONS.iter().enumerate().map(|(i, &dir)| (i, dir)),
            )
            .a11y_label("Wind Direction")
            .show(ui);
            ui.end_row();

            ui.label("Wind Speed (m/s):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.wind_speed)
                .id_salt("report_wind_speed")
                .range(0.0..=100.0)
                .speed(0.1)
                .decimals(1)
                .width(96.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Air Temperature (°C):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.air_temperature)
                .id_salt("report_air_temp")
                .range(-100.0..=100.0)
                .speed(0.1)
                .decimals(1)
                .width(96.0 * em)
                .show(ui);
            ui.end_row();

            ui.label("Comments:");
            TextField::new("Comments", Bind::bound(&mut self.remark))
                .lines(3)
                .wraps()
                .read_only(false)
                .show(ui);
            ui.end_row();
        });
    }
    /// Renders the form fields and action buttons inline, returning
    /// `(submitted, close_requested)`.
    pub fn render_contents(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut submitted = false;
        let mut close_requested = false;

        self.render_body(ui);

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        ui.add_space(tokens.size.gap_md);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.add_space(tokens.size.gap_sm);

        ui.horizontal(|ui| {
            if Button::new("Cancel")
                .variant(Variant::SECONDARY)
                .show(ui)
                .clicked()
            {
                close_requested = true;
            }
            if Button::new("Next →")
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                submitted = true;
                close_requested = true;
            }
        });

        (submitted, close_requested)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_2x2_grid_fills_pane_without_nested_scroll() {
        use egui_kittest::Harness;

        for (w, h) in [(800.0, 600.0), (1600.0, 900.0)] {
            let mut ms = MeasureScreen::new(None, ColorScheme::default());
            ms.on_device_connected("DetA");

            let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
                .with_size(egui::vec2(w, h))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, screen: &mut MeasureScreen| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        drop(screen.render_screen(ui, 1.0));
                    },
                    ms,
                );
            harness.run();

            let grid = harness.state().last_grid_rect;
            let quads = harness.state().last_quadrant_rects;
            for (idx, q) in quads.iter().enumerate() {
                assert!(
                    q.width() > 0.0 && q.height() > 0.0,
                    "at {w}x{h}, quadrant {idx} must have positive size, got {q:?}"
                );
                assert!(
                    q.min.x >= grid.min.x - 1.0
                        && q.max.x <= grid.max.x + 1.0
                        && q.min.y >= grid.min.y - 1.0
                        && q.max.y <= grid.max.y + 1.0,
                    "at {w}x{h}, quadrant {idx} ({q:?}) must fit inside grid rect ({grid:?})"
                );
            }
            for idx in 1..4 {
                assert!(
                    (quads[idx].width() - quads[0].width()).abs() <= 1.0,
                    "at {w}x{h}, quadrant {idx} width ({}) must equal quadrant 0 width ({})",
                    quads[idx].width(),
                    quads[0].width()
                );
                assert!(
                    (quads[idx].height() - quads[0].height()).abs() <= 1.0,
                    "at {w}x{h}, quadrant {idx} height ({}) must equal quadrant 0 height ({})",
                    quads[idx].height(),
                    quads[0].height()
                );
            }
        }
    }

    #[test]
    fn test_format_hms() {
        assert_eq!(format_hms(0), "00:00:00");
        assert_eq!(format_hms(3661), "01:01:01");
    }

    #[test]
    fn test_kittest_report_dialog_and_measure_screen() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        // 1. ReportFormDialog closed noop & open form
        let mut dlg = ReportFormDialog::default();
        let mut closed = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime).build_ui(|ui| {
            assert!(!dlg.render(ui));
        });
        closed.run();
        drop(closed);

        dlg.open();
        struct DlgState {
            dlg: ReportFormDialog,
            submitted: bool,
            closed: bool,
        }
        let mut dlg_harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(450.0, 460.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut DlgState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let (sub, c) = st.dlg.render_contents(ui);
                    st.submitted |= sub;
                    st.closed |= c;
                },
                DlgState {
                    dlg,
                    submitted: false,
                    closed: false,
                },
            );
        dlg_harness.run();
        dlg_harness.get_by_label("Next →").click();
        dlg_harness.run();
        assert!(dlg_harness.state().submitted);
        assert!(dlg_harness.state().closed);

        // 2. MeasureScreen::render_screen UI
        let mut ms = MeasureScreen::new(None, ColorScheme::default());
        ms.on_device_connected("DetA");
        ms.on_status_updated(
            "DetA",
            &WrappedStatusPackage {
                battery: Some(90),
                ..Default::default()
            },
        );
        ms.fg.measurement_time = 10.0;
        ms.fg.accumulated_counts = 100.0;
        ms.fg.set_calibration(None, 4);
        ms.fg.spectrum = Some(vec![10.0, 20.0, 30.0, 40.0]);
        ms.fg.rate_axis = vec![1.0, 2.0];
        ms.fg.count_rate_data = vec![50.0, 50.0];
        ms.fg.dose_rate_data = vec![0.1, 0.12];

        struct MsState {
            ms: MeasureScreen,
            start: bool,
            clear: bool,
            report: bool,
        }
        let mut ms_harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(920.0, 640.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut MsState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let (_, start, clear, report) = st.ms.render_screen(ui, 1.0);
                    st.start |= start;
                    st.clear |= clear;
                    st.report |= report;
                },
                MsState {
                    ms,
                    start: false,
                    clear: false,
                    report: false,
                },
            );
        ms_harness.run();

        ms_harness.get_by_label("Confirm Time").click();
        ms_harness.run();
        ms_harness.get_by_label("Start Measurement").click();
        ms_harness.run();
        assert!(ms_harness.state().start);

        ms_harness.state_mut().ms.measuring = true;
        ms_harness.run();
        ms_harness.get_by_label("Stop Measurement").click();
        ms_harness.run();
        assert!(!ms_harness.state().ms.measuring);

        ms_harness.get_by_label("Background").click();
        ms_harness.run();
        assert_eq!(ms_harness.state().ms.active_kind, MeasureKind::Background);

        ms_harness.get_by_label("Clear Measurement").click();
        ms_harness.run();
        assert!(ms_harness.state().clear);

        ms_harness.get_by_label("Make Report").click();
        ms_harness.run();
        assert!(ms_harness.state().report);
    }

    #[test]
    fn test_measure_screen_hooks_and_timed_completion() {
        use std::path::Path;

        let dir = std::env::temp_dir().join("luracs_measure_hooks_sm");
        drop(std::fs::create_dir_all(&dir));
        let sm = SpectrumManager::new(
            ColorScheme::default(),
            dir,
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();

        let mut ms = MeasureScreen::new(None, ColorScheme::default());
        ms.on_device_connected("Det1");
        ms.on_device_connected("Det2");
        assert_eq!(ms.selected_detector, "Det1");

        ms.on_status_updated(
            "Det1",
            &WrappedStatusPackage {
                battery: Some(85),
                ..Default::default()
            },
        );
        assert_eq!(ms.statuses["Det1"].battery, "85%");

        ms.hours = 0;
        ms.minutes = 0;
        ms.seconds = 2;
        ms.confirm_time();
        assert!((ms.time_limit_seconds - 2.0).abs() < 1e-6);

        ms.measuring = true;
        ms.on_realtime_updated(
            "Det1",
            &WrappedRealTimePackage {
                cps: 12.0,
                dr: 0.25,
                ..Default::default()
            },
        );

        let pkg1 = WrappedSpectrumPackage {
            y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0]),
            live_time: 1.0,
            calib_coeff: Some(vec![0.0, 1.0]),
            ..Default::default()
        };
        assert!(ms.on_spectrum_updated("Det1", &pkg1, &sm, 1.0).is_none());

        let pkg2 = WrappedSpectrumPackage {
            y_axis: Array1::from_vec(vec![3.0, 5.0, 8.0]),
            live_time: 3.0,
            calib_coeff: None,
            ..Default::default()
        };
        let done = ms.on_spectrum_updated("Det1", &pkg2, &sm, 1.0);
        assert!(done.is_some());
        assert!(!ms.measuring);

        let gm = ms.fg.to_ground_measurement();
        assert!((gm.accumulated_counts - 10.0).abs() < 1e-6);
        let summary = format_summary(&ms.fg, &ms.bg, 1.0);
        assert!(summary.contains("Foreground Summary"));

        ms.clear_active_measurement();
        assert_eq!(ms.fg.measurement_time, 0.0);
        ms.reset_all_measurements();
        ms.on_device_removed("Det1");
        assert_eq!(ms.selected_detector, "Det2");
    }

    #[test]
    fn test_measurement_accumulation_and_rates() {
        let mut m = Measurement::default();
        m.set_calibration(Some(&[0.0, 2.0, 10.0]), 4);
        assert_eq!(m.x_axis.as_ref().unwrap(), &vec![10.0, 12.0, 14.0, 16.0]);

        // First spectrum establishes baseline
        m.push_spectrum(&[10.0, 20.0, 30.0, 40.0], 5.0);
        assert_eq!(m.measurement_time, 0.0);
        assert_eq!(m.accumulated_counts, 0.0);

        // Real-time update after baseline
        let rt = WrappedRealTimePackage {
            cps: 100.0,
            dr: 0.36,
            ..Default::default()
        };
        m.update_real_time(&rt, 1.0);
        assert!((m.mean_count_rate - 100.0).abs() < 1e-6);
        assert!((m.accumulated_dose - 0.0001).abs() < 1e-9);

        // Second spectrum adds differential counts and livetime
        m.push_spectrum(&[15.0, 30.0, 45.0, 60.0], 7.0);
        assert!((m.measurement_time - 2.0).abs() < 1e-6);
        assert!((m.accumulated_counts - 50.0).abs() < 1e-6);
        assert_eq!(m.spectrum.as_ref().unwrap(), &vec![5.0, 10.0, 15.0, 20.0]);
    }
}
