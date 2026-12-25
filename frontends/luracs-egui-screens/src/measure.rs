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
use craft_ui_widgets::display::{Badge, BadgeShape, Progress};
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use jiff::ZonedDateTime;
use luracs_domain::datetime;
use ndarray::Array1;
use rsplot::core::items::CurveInterpolation;
use rsplot::{CurveSpec, LineStyle, Plot1D, YAxis};

use luracs_clients::{WrappedRealTimePackage, WrappedSpectrumPackage, WrappedStatusPackage};
use luracs_core::SpectrumManager;
use luracs_core::settings::{SharedSettings, SharedSettingsExt as _};
use luracs_core::theme::{ColorRotator, ColorScheme};
use luracs_domain::{GroundMeasurement, MeasurementReport, Spectrum, SpectrumData};
use luracs_egui_kit::chrome::{ViewportShell, WindowPolicy};
use luracs_egui_kit::layout::{grid_2x2, toolbar};
use luracs_egui_kit::theme_egui::{ResolvedPlotColorsExt as _, ToEguiColor as _};
use luracs_egui_kit::widgets::form_grid::form_grid;
use luracs_egui_kit::widgets::{apply_default_y_margins, apply_histogram_y_margins};
use luracs_egui_kit::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};
use luracs_io::N42ReportWriter;

const WIND_DIRECTIONS: [&str; 9] = ["-", "N", "NW", "W", "SW", "S", "SE", "E", "NE"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum MeasureKind {
    Background,
    #[default]
    Foreground,
}

#[derive(Debug, Clone, Default)]
struct DetectorStatusSnapshot {
    battery: String,
    connection: String,
    state: String,
}

/// Screen managing timed foreground/background acquisition, live plots, and
/// N42 measurement report generation.
pub struct MeasureScreen {
    active_kind: MeasureKind,
    bg: Measurement,
    bg_color: Color32,
    buffer_real_time: Option<WrappedRealTimePackage>,
    completed_notified: bool,
    count_rate_plot: Option<Plot1D>,
    count_rate_plot_fp: Option<u64>,
    detectors: Vec<String>,
    dose_rate_plot: Option<Plot1D>,
    dose_rate_plot_fp: Option<u64>,
    fg: Measurement,
    fg_color: Color32,
    hours: u32,
    #[cfg(test)]
    last_grid_rect: egui::Rect,
    #[cfg(test)]
    last_quadrant_rects: [egui::Rect; 4],
    measuring: bool,
    minutes: u32,
    report_dialog: ReportFormDialog,
    report_slot: PendingFileSlot<Option<std::path::PathBuf>>,
    seconds: u32,
    selected_detector: String,
    spectrum_plot: Option<Plot1D>,
    spectrum_plot_fp: Option<u64>,
    statuses: HashMap<String, DetectorStatusSnapshot>,
    time_limit_seconds: f64,
}

#[derive(Debug, Clone, Default)]
struct Measurement {
    accumulated_counts: f64,
    accumulated_dose: f64,
    calibration_coefficients: Option<Vec<f64>>,
    count_rate_data: Vec<f64>,
    detector_name: String,
    dose_rate_data: Vec<f64>,
    live_time: f64,
    mean_count_rate: f64,
    mean_dose_rate: f64,
    previous_live_time: Option<f64>,
    previous_spectrum: Option<Vec<f64>>,
    rate_axis: Vec<f64>,
    spectrum: Option<Vec<f64>>,
    start_time: Option<ZonedDateTime>,
    stop_timestamps: Vec<ZonedDateTime>,
    x_axis: Option<Vec<f64>>,
}

struct RateSeries<'plot> {
    axis: &'plot [f64],
    color: Color32,
    values: &'plot [f64],
}

#[derive(Debug, Clone, Default)]
struct ReportFormDialog {
    air_temperature: f64,
    author_name: String,
    latitude: f64,
    location: String,
    longitude: f64,
    open: bool,
    remark: String,
    weather: String,
    wind_direction_idx: usize,
    wind_speed: f64,
}

impl std::fmt::Debug for MeasureScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeasureScreen")
            .field("active_kind", &self.active_kind)
            .field("detectors", &self.detectors)
            .field("measuring", &self.measuring)
            .field("selected_detector", &self.selected_detector)
            .field("time_limit_seconds", &self.time_limit_seconds)
            .finish_non_exhaustive()
    }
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
        let total = u64::from(self.hours)
            .saturating_mul(3600)
            .saturating_add(u64::from(self.minutes).saturating_mul(60))
            .saturating_add(u64::from(self.seconds));
        self.time_limit_seconds = crate::u64_to_f64(total);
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
            .and_then(|os_str| os_str.to_str())
            .unwrap_or("MeasurementReport")
            .to_owned();

        let fg_y = self.fg.spectrum.clone().unwrap_or_default();
        let channels = fg_y
            .len()
            .max(self.bg.spectrum.as_ref().map_or(0, Vec::len));
        if channels == 0 {
            return Err("No spectrum channels recorded to export.".to_owned());
        }

        let mut spec = Spectrum::new(channels, &stem);
        spec.instrument_id = Some(self.fg.detector_name.clone());

        if !fg_y.is_empty() {
            spec.set_foreground(
                SpectrumData {
                    avg_cps: Some(self.fg.mean_count_rate),
                    avg_dose_rate: Some(self.fg.mean_dose_rate),
                    channels,
                    end_date: None,
                    instrument: None,
                    live_time: self.fg.live_time,
                    real_time: None,
                    spectrum_name: Some(stem.clone()),
                    start_date: self.fg.start_time.clone(),
                    total_counts: crate::f64_to_u64_saturating(self.fg.accumulated_counts.round()),
                    y_axis: Array1::from_vec(fg_y),
                },
                None,
            );
        }

        if self.bg.live_time > 0.0_f64
            && let Some(bg_y) = self.bg.spectrum.clone()
        {
            spec.set_background(
                SpectrumData {
                    avg_cps: Some(self.bg.mean_count_rate),
                    avg_dose_rate: Some(self.bg.mean_dose_rate),
                    channels,
                    end_date: None,
                    instrument: None,
                    live_time: self.bg.live_time,
                    real_time: None,
                    spectrum_name: Some(stem),
                    start_date: self.bg.start_time.clone(),
                    total_counts: crate::f64_to_u64_saturating(self.bg.accumulated_counts.round()),
                    y_axis: Array1::from_vec(bg_y),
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
        let wind_dir = WIND_DIRECTIONS
            .get(form.wind_direction_idx)
            .copied()
            .unwrap_or("-")
            .to_owned();
        let report = MeasurementReport {
            air_temperature: form.air_temperature,
            author_name: form.author_name.clone(),
            bg_measurement: self.bg.to_ground_measurement(),
            date: datetime::now(),
            fg_measurement: self.fg.to_ground_measurement(),
            latitude: form.latitude,
            location: form.location.clone(),
            longitude: form.longitude,
            remark: form.remark.replace('\n', "; ").trim().to_owned(),
            weather: form.weather.clone(),
            wind_direction: wind_dir,
            wind_speed: form.wind_speed,
        };

        N42ReportWriter::new(&spec, path, &report)
            .and_then(|writer| writer.write_out())
            .map_err(|err| format!("Failed to write report: {err}"))
    }

    fn handle_render_actions(
        &mut self,
        pending_detector_change: Option<String>,
        request_start: bool,
        request_clear: bool,
        request_report: bool,
        modal_stack: &mut Vec<Modal>,
    ) {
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
            if self.has_active_measurement() {
                self.open_report_dialog();
            } else {
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "No Measurement",
                    "No measurement to report on.",
                ))));
            }
        }
    }

    /// Returns `true` if the active measurement slot has accumulated live time.
    #[must_use]
    pub const fn has_active_measurement(&self) -> bool {
        self.active_measurement().live_time > 0.0_f64
    }

    /// Returns `true` if either foreground or background has recorded data.
    #[must_use]
    pub const fn has_recorded_data(&self) -> bool {
        self.fg.live_time > 0.0_f64 || self.bg.live_time > 0.0_f64
    }

    /// Returns `true` if a non-zero acquisition time limit is configured.
    #[must_use]
    pub const fn has_time_limit(&self) -> bool {
        self.time_limit_seconds > 0.0_f64
    }

    /// Returns `true` when no detector is currently selected.
    #[must_use]
    pub const fn is_detector_empty(&self) -> bool {
        self.selected_detector.is_empty()
    }

    /// Creates a new measurement screen with optional GPU-backed plots.
    #[must_use]
    pub fn new(render_state: Option<&RenderState>, scheme: ColorScheme) -> Self {
        let (spectrum_plot, count_rate_plot, dose_rate_plot) =
            render_state.map_or((None, None, None), |rs| {
                let mut spectrum_plot = Plot1D::new(rs, 0x4001);
                apply_histogram_y_margins(&mut spectrum_plot);
                spectrum_plot.set_y_min_pos(Some(0.0_f64));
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
            active_kind: MeasureKind::Foreground,
            bg: Measurement::default(),
            bg_color,
            buffer_real_time: None,
            completed_notified: false,
            count_rate_plot,
            count_rate_plot_fp: None,
            detectors: Vec::new(),
            dose_rate_plot,
            dose_rate_plot_fp: None,
            fg: Measurement::default(),
            fg_color,
            hours: 0,
            #[cfg(test)]
            last_grid_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_quadrant_rects: [egui::Rect::NOTHING; 4],
            measuring: false,
            minutes: 0,
            report_dialog: ReportFormDialog::default(),
            report_slot: PendingFileSlot::default(),
            seconds: 0,
            selected_detector: String::new(),
            spectrum_plot,
            spectrum_plot_fp: None,
            statuses: HashMap::new(),
            time_limit_seconds: 0.0_f64,
        }
    }

    /// Registers a connected detector and selects it if none is active.
    pub fn on_device_connected(&mut self, name: &str) {
        if !self.detectors.iter().any(|det| det == name) {
            self.detectors.push(name.to_owned());
        }
        if self.selected_detector.is_empty() {
            name.clone_into(&mut self.selected_detector);
        }
        self.statuses.entry(name.to_owned()).or_default();
    }

    /// Removes a disconnected detector and falls back to the first remaining one.
    pub fn on_device_removed(&mut self, name: &str) {
        self.detectors.retain(|det| det != name);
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
        self.buffer_real_time = Some(*rt);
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
        if self.time_limit_seconds > 0.0_f64
            && (self.time_limit_seconds - self.active_measurement().live_time) < 0.05_f64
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

        let rt_buf = self.buffer_real_time;
        let meas = self.active_measurement_mut();
        if meas.live_time == 0.0_f64 && meas.start_time.is_none() {
            meas.start_time = Some(datetime::now());
        }
        if let Some((coeffs, channels)) = calib_from_mgr {
            meas.set_calibration(coeffs.as_deref(), channels);
        }
        if let Some(rt) = &rt_buf {
            meas.update_real_time(rt, spectrum_update_delay);
        }
        if let Some(slice) = spectrum.y_axis.as_slice() {
            meas.push_spectrum(slice, spectrum.live_time);
        } else {
            let owned: Vec<f64> = spectrum.y_axis.iter().copied().collect();
            meas.push_spectrum(&owned, spectrum.live_time);
        }

        if self.time_limit_seconds > 0.0_f64
            && (self.time_limit_seconds - self.active_measurement().live_time) < 0.05_f64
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
        let entry = self.statuses.entry(name.to_owned()).or_default();
        entry.battery = status
            .battery
            .map_or_else(|| "N/A".into(), |pct| format!("{pct}%"));
        entry.state = status
            .device_state
            .map_or_else(|| "Unknown".into(), |state| format!("{state:?}"));
        entry.connection = status
            .connection_type
            .map_or_else(|| "Unknown".into(), |conn| format!("{conn:?}"));
    }

    /// Opens the N42 measurement report metadata dialog.
    pub const fn open_report_dialog(&mut self) {
        self.report_dialog.open();
    }

    fn poll_report_export(&mut self, settings: &SharedSettings, modal_stack: &mut Vec<Modal>) {
        let Some(Some(path)) = self.report_slot.take_ready() else {
            return;
        };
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
            Err(err) => {
                tracing::error!(path = %path.display(), error = %err, "Failed to export measurement report");
                modal_stack.push(Modal::root(ModalKind::Info(InfoModal::new(
                    "Report Export Failed",
                    err,
                ))));
            }
        }
    }

    /// Renders the measurement screen, modal prompts, and report export dialog.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        settings: &SharedSettings,
        modal_stack: &mut Vec<Modal>,
    ) {
        self.poll_report_export(settings, modal_stack);

        let spectrum_update_delay = settings
            .read_settings()
            .scanning
            .spectrum_update_delay_s
            .max(0.05_f64);

        let (pending_detector_change, request_start, request_clear, request_report) =
            self.render_screen(ui, spectrum_update_delay);

        self.handle_render_actions(
            pending_detector_change,
            request_start,
            request_clear,
            request_report,
            modal_stack,
        );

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
        let (mut quad0, mut quad1, mut quad2, mut quad3) = (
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
        let spectrum_plot_fp = &mut self.spectrum_plot_fp;
        let count_rate_plot = &mut self.count_rate_plot;
        let count_rate_plot_fp = &mut self.count_rate_plot_fp;
        let dose_rate_plot = &mut self.dose_rate_plot;
        let dose_rate_plot_fp = &mut self.dose_rate_plot_fp;

        grid_2x2(
            ui,
            "measure_central_grid",
            |cell_ui| {
                #[cfg(test)]
                {
                    quad0 = cell_ui.max_rect();
                }
                draw_summary_quadrant(cell_ui, fg, bg, spectrum_update_delay);
            },
            |cell_ui| {
                #[cfg(test)]
                {
                    quad1 = cell_ui.max_rect();
                }
                draw_spectrum_plot(
                    spectrum_plot,
                    spectrum_plot_fp,
                    fg,
                    bg,
                    fg_color,
                    bg_color,
                    cell_ui,
                );
            },
            |cell_ui| {
                #[cfg(test)]
                {
                    quad2 = cell_ui.max_rect();
                }
                draw_rate_plot(
                    count_rate_plot,
                    count_rate_plot_fp,
                    RateSeries {
                        axis: &fg.rate_axis,
                        color: fg_color,
                        values: &fg.count_rate_data,
                    },
                    RateSeries {
                        axis: &bg.rate_axis,
                        color: bg_color,
                        values: &bg.count_rate_data,
                    },
                    spectrum_update_delay,
                    cell_ui,
                );
            },
            |cell_ui| {
                #[cfg(test)]
                {
                    quad3 = cell_ui.max_rect();
                }
                draw_rate_plot(
                    dose_rate_plot,
                    dose_rate_plot_fp,
                    RateSeries {
                        axis: &fg.rate_axis,
                        color: fg_color,
                        values: &fg.dose_rate_data,
                    },
                    RateSeries {
                        axis: &bg.rate_axis,
                        color: bg_color,
                        values: &bg.dose_rate_data,
                    },
                    spectrum_update_delay,
                    cell_ui,
                );
            },
        );

        #[cfg(test)]
        {
            self.last_quadrant_rects = [quad0, quad1, quad2, quad3];
        }
    }

    fn render_controls_row(&mut self, ui: &mut egui::Ui) -> (bool, bool, bool) {
        let mut request_start = false;
        let mut request_clear = false;
        let mut request_report = false;

        toolbar(ui, |bar_ui| {
            bar_ui.strong("Controls");

            let prev_kind = self.active_kind;
            RadioGroup::new("Measurement kind", Bind::bound(&mut self.active_kind)).show(
                bar_ui,
                |grp_ui, _| {
                    grp_ui.horizontal(|row_ui| {
                        Radio::new(MeasureKind::Foreground)
                            .label("Foreground")
                            .show(row_ui);
                        Radio::new(MeasureKind::Background)
                            .label("Background")
                            .show(row_ui);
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
                .show(bar_ui)
                .clicked()
            {
                request_start = true;
            }

            if Button::new("Stop Measurement")
                .variant(Variant::SECONDARY)
                .enabled(self.measuring)
                .show(bar_ui)
                .clicked()
            {
                self.stop_measurement();
            }

            if Button::new("Clear Measurement")
                .variant(Variant::look(Emphasis::Solid, Tone::Bad))
                .show(bar_ui)
                .clicked()
            {
                request_clear = true;
            }

            if Button::new("Make Report")
                .variant(Variant::SECONDARY)
                .show(bar_ui)
                .clicked()
            {
                request_report = true;
            }
        });

        (request_start, request_clear, request_report)
    }

    fn render_detector_status_row(&self, ui: &mut egui::Ui) -> Option<String> {
        let mut pending_detector_change = None;
        toolbar(ui, |bar_ui| {
            bar_ui.label("Detector:");
            let current_det = self.selected_detector.clone();
            let mut chosen = current_det.clone();
            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(bar_ui.ctx())
                .typography
                .body
                / 13.5_f32)
                .max(1.0_f32);
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "measure_detector_combo",
                &mut chosen,
                self.detectors.iter().map(|det| (det.clone(), det.as_str())),
            )
            .a11y_label("Detector")
            .unlisted_label("(none)")
            .width(180.0_f32 * em)
            .show(bar_ui);
            if chosen != current_det {
                pending_detector_change = Some(chosen);
            }

            let snap = self
                .statuses
                .get(&self.selected_detector)
                .cloned()
                .unwrap_or_default();

            let status_tone = match snap.state.as_str() {
                "Connected" => Tone::Good,
                "Connecting" | "Stopping" => Tone::Warn,
                "ConnectionFailed" | "ConnectionLost" | "Error" => Tone::Bad,
                _ => Tone::Neutral,
            };

            let battery_text = display_status_value(&snap.battery);
            let status_text = display_status_value(&snap.state);
            let conn_text = display_status_value(&snap.connection);

            bar_ui.weak("Battery");
            Badge::new(battery_text)
                .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                .shape(BadgeShape::Tag)
                .show(bar_ui);
            bar_ui.weak("Status");
            Badge::new(status_text)
                .variant(Variant::look(Emphasis::Soft, status_tone))
                .shape(BadgeShape::Tag)
                .show(bar_ui);
            bar_ui.weak("Connection");
            Badge::new(conn_text)
                .variant(Variant::look(Emphasis::Soft, Tone::Neutral))
                .shape(BadgeShape::Tag)
                .show(bar_ui);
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
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        toolbar(ui, |bar_ui| {
            bar_ui.strong("Timer");
            bar_ui.label("Hours:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.hours)
                .id_salt("measure_timer_hours")
                .range(0..=100)
                .width(60.0_f32 * em)
                .show(bar_ui);
            bar_ui.label("Minutes:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.minutes)
                .id_salt("measure_timer_minutes")
                .range(0..=59)
                .width(60.0_f32 * em)
                .show(bar_ui);
            bar_ui.label("Seconds:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.seconds)
                .id_salt("measure_timer_seconds")
                .range(0..=59)
                .width(60.0_f32 * em)
                .show(bar_ui);

            if Button::new("Confirm Time")
                .variant(Variant::SECONDARY)
                .show(bar_ui)
                .clicked()
            {
                self.confirm_time();
            }

            let elapsed = self.active_measurement().live_time;
            let limit = self.time_limit_seconds;
            let (fraction, text) = if limit > 0.0_f64 {
                let rem = crate::f64_to_u64_saturating((limit - elapsed).max(0.0_f64).round());
                (
                    crate::f64_to_f32((elapsed / limit).clamp(0.0_f64, 1.0_f64)),
                    format!("Remaining: {}", format_hms(rem)),
                )
            } else {
                (0.0_f32, "Remaining: 00:00:00".to_owned())
            };
            Progress::new(fraction)
                .label(text)
                .sizing(craft_ui_contract::contract::Sizing::FillWidth)
                .show(bar_ui);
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
        let meas = self.active_measurement_mut();
        if meas.previous_spectrum.is_some() {
            meas.stop_timestamps.push(datetime::now());
        }
        meas.detector_name = det;
        // INVARIANT: clearing the differential baseline on stop ensures the
        // first packet after resume re-seeds `previous_spectrum`/`previous_live_time`
        // rather than adding counts accumulated while paused.
        meas.previous_spectrum = None;
        meas.previous_live_time = None;
    }
}

impl Measurement {
    fn push_spectrum(&mut self, y_axis: &[f64], live_time: f64) {
        // INVARIANT: the first packet of a run (or after a pause/resume) seeds
        // the differential baseline without adding counts or live time.
        let Some(prev_spec) = &self.previous_spectrum else {
            self.previous_spectrum = Some(y_axis.to_vec());
            self.previous_live_time = Some(live_time);
            if self.spectrum.is_none() {
                self.spectrum = Some(vec![0.0_f64; y_axis.len()]);
            }
            return;
        };

        let acc = self
            .spectrum
            .get_or_insert_with(|| vec![0.0_f64; y_axis.len()]);
        if acc.len() != y_axis.len() {
            acc.resize(y_axis.len(), 0.0_f64);
        }

        for (acc_bin, (&curr, &prev)) in acc.iter_mut().zip(y_axis.iter().zip(prev_spec.iter())) {
            *acc_bin += (curr - prev).max(0.0_f64);
        }

        self.accumulated_counts = acc.iter().sum();
        if let Some(prev_live) = self.previous_live_time {
            self.live_time += (live_time - prev_live).max(0.0_f64);
        }

        self.previous_spectrum = Some(y_axis.to_vec());
        self.previous_live_time = Some(live_time);
    }

    fn set_calibration(&mut self, coeffs: Option<&[f64]>, channels: usize) {
        if let Some(cal_coeffs) = coeffs {
            let x_vals: Vec<f64> = (0..channels)
                .map(|ch_idx| {
                    let xf = crate::usize_to_f64(ch_idx);
                    cal_coeffs
                        .iter()
                        .fold(0.0_f64, |acc, &coef| acc.mul_add(xf, coef))
                })
                .collect();
            self.x_axis = Some(x_vals);
            self.calibration_coefficients = Some(cal_coeffs.to_vec());
        } else {
            self.x_axis = Some((0..channels).map(crate::usize_to_f64).collect());
            self.calibration_coefficients = None;
        }
    }

    #[must_use]
    fn to_ground_measurement(&self) -> GroundMeasurement {
        GroundMeasurement {
            accumulated_counts: self.accumulated_counts,
            accumulated_dose: self.accumulated_dose,
            count_rate_data: self.count_rate_data.clone(),
            detector_name: self.detector_name.clone(),
            dose_rate_data: self.dose_rate_data.clone(),
            measurement_time: self.live_time,
            mean_count_rate: self.mean_count_rate,
            mean_dose_rate: self.mean_dose_rate,
            rate_axis: self.rate_axis.clone(),
            start_time: self.start_time.clone(),
            stop_timestamps: self.stop_timestamps.clone(),
        }
    }

    fn update_real_time(&mut self, rt: &WrappedRealTimePackage, spectrum_update_delay: f64) {
        if self.previous_spectrum.is_none() {
            return;
        }

        self.count_rate_data.push(rt.cps);
        self.dose_rate_data.push(rt.dr);
        self.rate_axis.push(self.live_time);

        if self.count_rate_data.is_empty() {
            self.mean_count_rate = rt.cps;
        } else {
            let sum_cps: f64 = self.count_rate_data.iter().sum();
            self.mean_count_rate = sum_cps / crate::usize_to_f64(self.count_rate_data.len());
        }

        if !self.dose_rate_data.is_empty() {
            let valid: Vec<f64> = self
                .dose_rate_data
                .iter()
                .copied()
                .filter(|val| val.is_finite())
                .collect();
            if !valid.is_empty() {
                self.mean_dose_rate = valid.iter().sum::<f64>() / crate::usize_to_f64(valid.len());
            }
        } else if rt.dr.is_finite() {
            self.mean_dose_rate = rt.dr;
        }

        if rt.dr.is_finite() {
            // NOTE: `rt.dr` is in µSv/h and `spectrum_update_delay` is in seconds,
            // so dividing by 3600 integrates dose in µSv.
            self.accumulated_dose += rt.dr * spectrum_update_delay / 3600.0_f64;
        }
    }
}

impl ReportFormDialog {
    const fn open(&mut self) {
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
                base_size: [440.0_f32, 410.0_f32],
            },
        )
        .show(
            ui,
            |body_ui| self.render_body(body_ui),
            |_| {},
            |footer_ui| {
                if Button::new("Cancel")
                    .variant(Variant::SECONDARY)
                    .show(footer_ui)
                    .clicked()
                {
                    close_requested = true;
                }
                if Button::new("Next →")
                    .variant(Variant::PRIMARY)
                    .show(footer_ui)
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

        form_grid(ui, "report_form_grid", 2, |grid_ui| {
            grid_ui.label("Name:");
            TextField::new("Name", Bind::bound(&mut self.author_name)).show(grid_ui);
            grid_ui.end_row();

            grid_ui.label("Location:");
            TextField::new("Location", Bind::bound(&mut self.location)).show(grid_ui);
            grid_ui.end_row();

            let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(grid_ui.ctx())
                .typography
                .body
                / 13.5_f32)
                .max(1.0_f32);
            grid_ui.label("Longitude (°):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.longitude)
                .id_salt("report_longitude")
                .range(-180.0_f64..=180.0_f64)
                .speed(0.0001_f64)
                .decimals(6)
                .width(120.0_f32 * em)
                .show(grid_ui);
            grid_ui.end_row();

            grid_ui.label("Latitude (°):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.latitude)
                .id_salt("report_latitude")
                .range(-90.0_f64..=90.0_f64)
                .speed(0.0001_f64)
                .decimals(6)
                .width(120.0_f32 * em)
                .show(grid_ui);
            grid_ui.end_row();

            grid_ui.label("Weather:");
            TextField::new("Weather", Bind::bound(&mut self.weather)).show(grid_ui);
            grid_ui.end_row();

            grid_ui.label("Wind Direction:");
            luracs_egui_kit::widgets::CraftSelect::pairs(
                "report_wind_dir",
                &mut self.wind_direction_idx,
                WIND_DIRECTIONS
                    .iter()
                    .enumerate()
                    .map(|(idx, &dir)| (idx, dir)),
            )
            .a11y_label("Wind Direction")
            .show(grid_ui);
            grid_ui.end_row();

            grid_ui.label("Wind Speed (m/s):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.wind_speed)
                .id_salt("report_wind_speed")
                .range(0.0_f64..=100.0_f64)
                .speed(0.1_f64)
                .decimals(1)
                .width(96.0_f32 * em)
                .show(grid_ui);
            grid_ui.end_row();

            grid_ui.label("Air Temperature (°C):");
            luracs_egui_kit::widgets::NumberField::new(&mut self.air_temperature)
                .id_salt("report_air_temp")
                .range(-100.0_f64..=100.0_f64)
                .speed(0.1_f64)
                .decimals(1)
                .width(96.0_f32 * em)
                .show(grid_ui);
            grid_ui.end_row();

            grid_ui.label("Comments:");
            TextField::new("Comments", Bind::bound(&mut self.remark))
                .lines(3)
                .wraps()
                .read_only(false)
                .show(grid_ui);
            grid_ui.end_row();
        });
    }

    #[cfg(test)]
    fn render_contents(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut submitted = false;
        let mut close_requested = false;

        self.render_body(ui);

        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        ui.add_space(tokens.size.gap_md);
        craft_ui_widgets::display::Divider::horizontal().show(ui);
        ui.add_space(tokens.size.gap_sm);

        ui.horizontal(|row_ui| {
            if Button::new("Cancel")
                .variant(Variant::SECONDARY)
                .show(row_ui)
                .clicked()
            {
                close_requested = true;
            }
            if Button::new("Next →")
                .variant(Variant::PRIMARY)
                .show(row_ui)
                .clicked()
            {
                submitted = true;
                close_requested = true;
            }
        });

        (submitted, close_requested)
    }
}

fn display_status_value(val: &str) -> String {
    if val.is_empty() {
        "—".to_owned()
    } else {
        val.to_owned()
    }
}

fn draw_rate_plot(
    plot_opt: &mut Option<Plot1D>,
    cached_fp: &mut Option<u64>,
    fg: RateSeries<'_>,
    bg: RateSeries<'_>,
    delay: f64,
    ui: &mut egui::Ui,
) {
    let Some(plot) = plot_opt else {
        return;
    };
    let fp = rate_plot_fingerprint(&fg, &bg, delay);
    if *cached_fp != Some(fp) {
        plot.clear();

        for (label, series) in [("Foreground", fg), ("Background", bg)] {
            let pairs: Vec<(f64, f64)> = series
                .axis
                .iter()
                .zip(series.values.iter())
                .filter(|(_, val)| val.is_finite())
                .map(|(&x_val, &y_val)| (x_val + delay, y_val))
                .collect();
            if !pairs.is_empty() {
                let px: Vec<f64> = pairs.iter().map(|pair| pair.0).collect();
                let py: Vec<f64> = pairs.iter().map(|pair| pair.1).collect();
                plot.add_curve_with_legend_and_interpolation(
                    &px,
                    &py,
                    series.color,
                    label,
                    CurveInterpolation::Linear,
                );
            }
        }
        *cached_fp = Some(fp);
    }

    drop(luracs_egui_kit::widgets::show_plot_1d(ui, plot));
}

fn draw_spectrum_plot(
    plot_opt: &mut Option<Plot1D>,
    cached_fp: &mut Option<u64>,
    fg: &Measurement,
    bg: &Measurement,
    fg_color: Color32,
    bg_color: Color32,
    ui: &mut egui::Ui,
) {
    let Some(plot) = plot_opt else {
        return;
    };
    let fp = spectrum_plot_fingerprint(fg, bg, fg_color, bg_color);
    if *cached_fp != Some(fp) {
        plot.clear();

        for (label, meas, color) in [("Foreground", fg, fg_color), ("Background", bg, bg_color)] {
            if let (Some(x_vals), Some(y_vals)) = (&meas.x_axis, &meas.spectrum)
                && !x_vals.is_empty()
                && x_vals.len() == y_vals.len()
            {
                let div = meas.live_time.max(1.0_f64);
                let scaled: Vec<f64> = y_vals.iter().map(|&val| val / div).collect();

                let fill_color =
                    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 80);
                let fill_h = plot.add_curve(x_vals, &scaled, fill_color);
                let mut fill_spec = CurveSpec::new(x_vals, &scaled, fill_color);
                fill_spec.line_style = LineStyle::None;
                fill_spec.fill = true;
                fill_spec.interpolation = CurveInterpolation::StepMid;
                plot.update_curve_spec(fill_h, fill_spec);

                plot.add_curve_with_legend_and_interpolation(
                    x_vals,
                    &scaled,
                    color,
                    label,
                    CurveInterpolation::StepMid,
                );
            }
        }
        *cached_fp = Some(fp);
    }

    drop(luracs_egui_kit::widgets::show_plot_1d(ui, plot));
}

fn draw_summary_quadrant(
    ui: &mut egui::Ui,
    fg: &Measurement,
    bg: &Measurement,
    spectrum_update_delay: f64,
) {
    let avail = ui.available_size();
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let control_cr =
        egui::CornerRadius::same(crate::f32_to_u8_clamped(tokens.shape.control_radius));
    let pad = tokens.size.pad_sm.round().clamp(0.0_f32, 127.0_f32);
    egui::Frame::NONE
        .fill(tokens.colors.surface.field)
        .stroke(egui::Stroke::new(
            tokens.shape.stroke_width,
            tokens.colors.line.border,
        ))
        .corner_radius(control_cr)
        .inner_margin(egui::Margin::same(crate::f32_to_i8_clamped(pad)))
        .show(ui, |frame_ui| {
            let inset = 2.0_f32 * (pad + tokens.shape.stroke_width);
            let inner_w = (avail.x - inset).max(40.0_f32);
            let inner_h = (avail.y - inset).max(40.0_f32);
            frame_ui.set_min_size(egui::vec2(inner_w, inner_h));
            egui::ScrollArea::vertical()
                .id_salt("measure_summary_scroll")
                .max_height(inner_h)
                .auto_shrink([false, false])
                .show(frame_ui, |scroll_ui| {
                    scroll_ui.add(
                        egui::Label::new(
                            egui::RichText::new(format_summary(fg, bg, spectrum_update_delay))
                                .monospace(),
                        )
                        .wrap(),
                    );
                });
        });
}

#[must_use]
fn format_hms(total_secs: u64) -> String {
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    format!("{hours:02}:{mins:02}:{secs:02}")
}

#[must_use]
fn format_summary(fg: &Measurement, bg: &Measurement, spectrum_update_delay: f64) -> String {
    let rate = 1.0_f64 / spectrum_update_delay.max(1e-4_f64);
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
        format_hms(crate::f64_to_u64_saturating(fg.live_time.round())),
        crate::f64_to_u64_saturating(fg.accumulated_counts.round()),
        fg.mean_count_rate,
        fg.accumulated_dose,
        fg.mean_dose_rate,
        rate,
        format_hms(crate::f64_to_u64_saturating(bg.live_time.round())),
        crate::f64_to_u64_saturating(bg.accumulated_counts.round()),
        bg.mean_count_rate,
        bg.accumulated_dose,
        bg.mean_dose_rate,
    )
}

fn rate_plot_fingerprint(fg: &RateSeries<'_>, bg: &RateSeries<'_>, delay: f64) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mix = |mut acc: u64, val: u64| -> u64 {
        acc ^= val;
        acc.wrapping_mul(FNV_PRIME)
    };
    let mut hash = mix(FNV_OFFSET, delay.to_bits());
    for series in [fg, bg] {
        hash = mix(hash, series.axis.len() as u64);
        hash = mix(hash, series.values.len() as u64);
        hash = mix(hash, series.values.as_ptr() as usize as u64);
        hash = mix(hash, series.values.first().map_or(0, |val| val.to_bits()));
        hash = mix(hash, series.values.last().map_or(0, |val| val.to_bits()));
        hash = mix(
            hash,
            u64::from(u32::from_le_bytes(series.color.to_array())),
        );
    }
    hash
}

fn spectrum_plot_fingerprint(
    fg: &Measurement,
    bg: &Measurement,
    fg_color: Color32,
    bg_color: Color32,
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mix = |mut acc: u64, val: u64| -> u64 {
        acc ^= val;
        acc.wrapping_mul(FNV_PRIME)
    };
    let mut hash = FNV_OFFSET;
    for (meas, color) in [(fg, fg_color), (bg, bg_color)] {
        hash = mix(hash, u64::from(u32::from_le_bytes(color.to_array())));
        hash = mix(hash, meas.live_time.to_bits());
        hash = mix(hash, meas.accumulated_counts.to_bits());
        if let Some(x_vals) = &meas.x_axis {
            hash = mix(hash, x_vals.len() as u64);
            hash = mix(hash, x_vals.as_ptr() as usize as u64);
        } else {
            hash = mix(hash, 0);
        }
        if let Some(y_vals) = &meas.spectrum {
            hash = mix(hash, y_vals.len() as u64);
            hash = mix(hash, y_vals.as_ptr() as usize as u64);
            hash = mix(hash, y_vals.first().map_or(0, |val| val.to_bits()));
            hash = mix(hash, y_vals.last().map_or(0, |val| val.to_bits()));
        } else {
            hash = mix(hash, 0);
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;

    #[test]
    fn format_hms_formats_seconds() {
        assert_eq!(format_hms(0), "00:00:00");
        assert_eq!(format_hms(3661), "01:01:01");
    }

    #[test]
    fn kittest_measure_screen() {
        struct MsState {
            clear: bool,
            ms: MeasureScreen,
            report: bool,
            start: bool,
        }

        let mut ms = MeasureScreen::new(None, ColorScheme::default());
        ms.on_device_connected("DetA");
        ms.on_status_updated(
            "DetA",
            &WrappedStatusPackage {
                battery: Some(90),
                ..Default::default()
            },
        );
        ms.fg.live_time = 10.0_f64;
        ms.fg.accumulated_counts = 100.0_f64;
        ms.fg.set_calibration(None, 4);
        ms.fg.spectrum = Some(vec![10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64]);
        ms.fg.rate_axis = vec![1.0_f64, 2.0_f64];
        ms.fg.count_rate_data = vec![50.0_f64, 50.0_f64];
        ms.fg.dose_rate_data = vec![0.1_f64, 0.12_f64];

        let mut ms_harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(920.0_f32, 640.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut MsState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let (_, start, clear, report) = st.ms.render_screen(ui, 1.0_f64);
                    st.start |= start;
                    st.clear |= clear;
                    st.report |= report;
                },
                MsState {
                    clear: false,
                    ms,
                    report: false,
                    start: false,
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
    fn kittest_report_dialog() {
        struct DlgState {
            closed: bool,
            dlg: ReportFormDialog,
            submitted: bool,
        }

        let mut dlg = ReportFormDialog::default();
        let mut closed = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .build_ui(|ui| {
                assert!(!dlg.render(ui));
            });
        closed.run();
        drop(closed);

        dlg.open();
        let mut dlg_harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(450.0_f32, 460.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut DlgState| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    let (sub, was_closed) = st.dlg.render_contents(ui);
                    st.submitted |= sub;
                    st.closed |= was_closed;
                },
                DlgState {
                    closed: false,
                    dlg,
                    submitted: false,
                },
            );
        dlg_harness.run();
        dlg_harness.get_by_label("Next →").click();
        dlg_harness.run();
        assert!(dlg_harness.state().submitted);
        assert!(dlg_harness.state().closed);
    }

    #[test]
    fn measure_2x2_grid_fills_pane_without_nested_scroll() {
        for (width, height) in [(800.0_f32, 600.0_f32), (1600.0_f32, 900.0_f32)] {
            let mut ms = MeasureScreen::new(None, ColorScheme::default());
            ms.on_device_connected("DetA");

            let mut harness = Harness::builder()
                .with_context_setup(luracs_egui_kit::install_craft_runtime)
                .with_size(egui::vec2(width, height))
                .with_accessibility_check(false)
                .build_ui_state(
                    |ui, screen: &mut MeasureScreen| {
                        ui.ctx()
                            .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                        drop(screen.render_screen(ui, 1.0_f64));
                    },
                    ms,
                );
            harness.run();

            let grid = harness.state().last_grid_rect;
            let quads = harness.state().last_quadrant_rects;
            for (idx, quad) in quads.iter().enumerate() {
                assert!(
                    quad.width() > 0.0_f32 && quad.height() > 0.0_f32,
                    "at {width}x{height}, quadrant {idx} must have positive size, got {quad:?}"
                );
                assert!(
                    quad.min.x >= grid.min.x - 1.0_f32
                        && quad.max.x <= grid.max.x + 1.0_f32
                        && quad.min.y >= grid.min.y - 1.0_f32
                        && quad.max.y <= grid.max.y + 1.0_f32,
                    "at {width}x{height}, quadrant {idx} ({quad:?}) must fit inside grid rect ({grid:?})"
                );
            }
            let quad0 = quads.first().copied().unwrap_or(egui::Rect::NOTHING);
            for (idx, quad) in quads.iter().enumerate().skip(1) {
                assert!(
                    (quad.width() - quad0.width()).abs() <= 1.0_f32,
                    "at {width}x{height}, quadrant {idx} width ({}) must equal quadrant 0 width ({})",
                    quad.width(),
                    quad0.width()
                );
                assert!(
                    (quad.height() - quad0.height()).abs() <= 1.0_f32,
                    "at {width}x{height}, quadrant {idx} height ({}) must equal quadrant 0 height ({})",
                    quad.height(),
                    quad0.height()
                );
            }
        }
    }

    #[test]
    fn measure_screen_hooks_and_timed_completion() {
        use std::path::Path;

        let dir = std::env::temp_dir().join("luracs_measure_hooks_sm");
        drop(std::fs::create_dir_all(&dir));
        let s_mgr = SpectrumManager::new(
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
        assert_eq!(
            ms.statuses.get("Det1").map(|snap| snap.battery.as_str()),
            Some("85%")
        );

        ms.hours = 0;
        ms.minutes = 0;
        ms.seconds = 2;
        ms.confirm_time();
        assert!((ms.time_limit_seconds - 2.0_f64).abs() < 1e-6_f64);

        ms.measuring = true;
        ms.on_realtime_updated(
            "Det1",
            &WrappedRealTimePackage {
                cps: 12.0_f64,
                dr: 0.25_f64,
                ..Default::default()
            },
        );

        let pkg1 = WrappedSpectrumPackage {
            calib_coeff: Some(vec![0.0_f64, 1.0_f64]),
            live_time: 1.0_f64,
            y_axis: Array1::from_vec(vec![1.0_f64, 2.0_f64, 3.0_f64]),
            ..Default::default()
        };
        assert!(
            ms.on_spectrum_updated("Det1", &pkg1, &s_mgr, 1.0_f64)
                .is_none()
        );

        let pkg2 = WrappedSpectrumPackage {
            calib_coeff: None,
            live_time: 3.0_f64,
            y_axis: Array1::from_vec(vec![3.0_f64, 5.0_f64, 8.0_f64]),
            ..Default::default()
        };
        let done = ms.on_spectrum_updated("Det1", &pkg2, &s_mgr, 1.0_f64);
        assert!(done.is_some());
        assert!(!ms.measuring);

        let gm = ms.fg.to_ground_measurement();
        assert!((gm.accumulated_counts - 10.0_f64).abs() < 1e-6_f64);
        let summary = format_summary(&ms.fg, &ms.bg, 1.0_f64);
        assert!(summary.contains("Foreground Summary"));

        ms.clear_active_measurement();
        assert!((ms.fg.live_time - 0.0_f64).abs() < f64::EPSILON);
        ms.reset_all_measurements();
        ms.on_device_removed("Det1");
        assert_eq!(ms.selected_detector, "Det2");
    }

    #[test]
    fn measurement_accumulation_and_rates() {
        let mut meas = Measurement::default();
        meas.set_calibration(Some(&[0.0_f64, 2.0_f64, 10.0_f64]), 4);
        assert_eq!(
            meas.x_axis.as_ref().unwrap(),
            &vec![10.0_f64, 12.0_f64, 14.0_f64, 16.0_f64]
        );

        // First spectrum establishes baseline
        meas.push_spectrum(&[10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64], 5.0_f64);
        assert!((meas.live_time - 0.0_f64).abs() < f64::EPSILON);
        assert!((meas.accumulated_counts - 0.0_f64).abs() < f64::EPSILON);

        // Real-time update after baseline
        let rt = WrappedRealTimePackage {
            cps: 100.0_f64,
            dr: 0.36_f64,
            ..Default::default()
        };
        meas.update_real_time(&rt, 1.0_f64);
        assert!((meas.mean_count_rate - 100.0_f64).abs() < 1e-6_f64);
        assert!((meas.accumulated_dose - 0.0001_f64).abs() < 1e-9_f64);

        // Second spectrum adds differential counts and livetime
        meas.push_spectrum(&[15.0_f64, 30.0_f64, 45.0_f64, 60.0_f64], 7.0_f64);
        assert!((meas.live_time - 2.0_f64).abs() < 1e-6_f64);
        assert!((meas.accumulated_counts - 50.0_f64).abs() < 1e-6_f64);
        assert_eq!(
            meas.spectrum.as_ref().unwrap(),
            &vec![5.0_f64, 10.0_f64, 15.0_f64, 20.0_f64]
        );
    }
}
