//! Deconvolution panel.
//!
//! Port of `luracs.gui.deconvolution_window.DeconvolutionWindow`. Renders as a
//! docked workbench panel via [`DeconvolutionWindow::render_contents`].
//!
//! ## Algorithm backends
//!
//! Both algorithms run on a background thread and report progress via an
//! `mpsc` channel of [`Event`]s drained each frame.
//!
//! - **Richardson-Lucy (RL)**: builds a Gaussian PSF from the instrument's
//!   `resolution_params[0]` (the *k* constant), then runs `richardson_lucy`.
//! - **ML-EM**: loads a `.npz` response matrix on the UI thread (matching the
//!   Python flow), then runs `ml_em` on a worker thread.
//!
//! ## Integration
//!
//! Rendered inside the Craft workbench dock via
//! `render_contents(&mut self, ui, spectrum_manager, io_manager, settings, allow_close)`,
//! returning `true` when the user clicks Close.

use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};

use eframe::egui;
use ndarray::{Array1, Array2};
use ndarray_npy::NpzReader;

use luracs_core::settings::{SharedSettings, SharedSettingsExt};
use luracs_core::{IoManager, SpectrumManager};
use luracs_numerics::{MlEmOptions, ml_em, process_matrix, richardson_lucy};

use crate::gui::chrome::{ModalOutcome, ModalShell, render_footer_bar};
use crate::gui::widgets::form_grid::{MISSING_VALUE, form_grid};

// ===========================================================================
// Worker events
// ===========================================================================

#[derive(Debug)]
enum WorkerEvent {
    Progress { percent: u8, message: String },
    Done(Array1<f64>),
    Error(String),
}

// ===========================================================================
// Algorithm selector
// ===========================================================================

#[derive(Copy, Clone, PartialEq, Eq)]
enum Algorithm {
    Rl,
    Mlem,
}

// ===========================================================================
// Pending confirmation (large spectrum warning)
// ===========================================================================

struct PendingConfirmation {
    algorithm: Algorithm,
    channels: usize,
}

// ===========================================================================
// DeconvolutionWindow
// ===========================================================================

pub const VIEWPORT_ID: &str = "deconvolution_window";

pub struct DeconvolutionWindow {
    // Algorithm selection
    algorithm: Algorithm,

    // RL params
    rl_iterations: i32,
    rl_use_resolution: bool,
    rl_use_efficiency: bool,

    // MLEM params
    mlem_iterations: i32,
    mlem_response_path: String,
    response_file_slot: crate::gui::PendingFileSlot<Option<std::path::PathBuf>>,

    // Cached combo lists (synced from managers each rendered frame)
    instruments: Vec<(String, String)>,
    spectra: Vec<(String, String)>,
    selected_instrument: Option<String>,
    selected_spectrum: Option<String>,

    // Common
    subtract_background: bool,

    // Progress
    progress_percent: u8,
    progress_message: String,

    // Async plumbing
    rx: Option<Receiver<WorkerEvent>>,
    pending_source_key: Option<String>,
    is_calculating: bool,
    pub gui_actions: crate::gui::GuiActionQueue,

    // Deferred calculate request (set in draw, acted on in render)
    calculate_requested: bool,
    // Set by the confirmation modal to carry the confirmed algorithm forward
    confirmed_algorithm: Option<Algorithm>,

    // Local modals (not routed through the app modal stack because they are
    // tightly coupled to the in-progress calculation state)
    pending_confirmation: Option<PendingConfirmation>,
    error_message: Option<String>,
}

impl Default for DeconvolutionWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl DeconvolutionWindow {
    /// Fixed viewport base size at [`BASE_FONT_SIZE`](crate::gui::chrome::BASE_FONT_SIZE).
    pub const BASE_SIZE: [f32; 2] = [620.0, 340.0];

    pub const fn new() -> Self {
        Self {
            algorithm: Algorithm::Mlem,
            rl_iterations: 30,
            rl_use_resolution: true,
            rl_use_efficiency: false,
            mlem_iterations: 150,
            mlem_response_path: String::new(),
            instruments: Vec::new(),
            spectra: Vec::new(),
            selected_instrument: None,
            selected_spectrum: None,
            response_file_slot: crate::gui::PendingFileSlot::new(),
            subtract_background: false,
            progress_percent: 0,
            progress_message: String::new(),
            rx: None,
            pending_source_key: None,
            is_calculating: false,
            calculate_requested: false,
            confirmed_algorithm: None,
            pending_confirmation: None,
            error_message: None,
            gui_actions: crate::gui::GuiActionQueue::new(),
        }
    }

    /// Pre-fill the last-used response-matrix path from persisted settings.
    /// Call once after `Settings::load`.
    #[allow(dead_code)]
    pub fn apply_settings(&mut self, settings: &SharedSettings) {
        let settings = settings.read_settings();
        self.mlem_response_path = settings.session.last_deconv_response_file.clone();
    }

    /// Returns whether one of this panel's local `ModalShell` sub-dialogs is open.
    #[must_use]
    pub const fn has_open_modal(&self) -> bool {
        self.pending_confirmation.is_some() || self.error_message.is_some()
    }

    /// Takes and clears any pending worker/validation error message so the caller
    /// can promote it into a root modal when the Deconvolution panel cannot be shown.
    pub const fn take_error_message(&mut self) -> Option<String> {
        self.error_message.take()
    }

    #[doc(hidden)]
    pub fn set_error_for_test(&mut self, message: impl Into<String>) {
        self.error_message = Some(message.into());
    }

    /// Drains background RL/ML-EM worker events even when the panel tab is inactive.
    pub fn poll_worker(&mut self, ctx: &egui::Context, spectrum_manager: &SpectrumManager) {
        self.poll_events(spectrum_manager);
        if self.is_calculating {
            ctx.request_repaint();
        }
    }

    fn step_frame(
        &mut self,
        ctx: &egui::Context,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        settings: &SharedSettings,
    ) {
        self.refresh_lists(io_manager, spectrum_manager);

        self.poll_events(spectrum_manager);

        // Act on the Calculate button click (deferred from the previous frame).
        if self.calculate_requested {
            self.calculate_requested = false;
            self.on_calculate(spectrum_manager, io_manager, settings, ctx);
        }

        // Act on a confirmed large-spectrum calculation.
        if let Some(algo) = self.confirmed_algorithm.take() {
            self.dispatch_calculation(spectrum_manager, io_manager, settings, ctx, algo);
        }
    }

    /// Renders the deconvolution panel inline inside a docked tab or container.
    /// Returns `true` if the user clicked the Close button.
    pub fn render_contents(
        &mut self,
        ui: &mut egui::Ui,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        settings: &SharedSettings,
        allow_close: bool,
    ) -> bool {
        self.step_frame(ui.ctx(), spectrum_manager, io_manager, settings);

        let modal_open = self.has_open_modal();
        let can_calculate = !self.is_calculating && !modal_open;
        let mut close_requested = false;
        let mut calculate_clicked = false;

        egui::Panel::bottom(ui.make_persistent_id("deconvolution_dock_footer"))
            .resizable(false)
            .show(ui, |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    render_footer_bar(
                        ui,
                        |_| {},
                        |ui| {
                            if allow_close && ui.button("Close").clicked() {
                                close_requested = true;
                            }
                            if ui
                                .add_enabled(can_calculate, egui::Button::new("Calculate"))
                                .clicked()
                            {
                                calculate_clicked = true;
                            }
                        },
                    );
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::same(6)))
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("deconvolution_dock_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!modal_open, |ui| {
                            self.draw_main_ui(ui);
                        });
                    });
                self.draw_modal(ui);
            });

        if calculate_clicked {
            self.calculate_requested = true;
        }
        if self.is_calculating {
            ui.ctx().request_repaint();
        }
        close_requested
    }

    // -----------------------------------------------------------------------
    // List refresh
    // -----------------------------------------------------------------------

    fn refresh_lists(&mut self, io_manager: &IoManager, spectrum_manager: &SpectrumManager) {
        let mut instruments: Vec<(String, String)> = io_manager
            .generic_instrument_library
            .iter()
            .map(|(k, inst)| (k.clone(), inst.name_or_model().to_string()))
            .collect();
        instruments.extend(
            io_manager
                .unique_instrument_library
                .iter()
                .map(|(k, inst)| (k.clone(), inst.name_or_model().to_string())),
        );
        instruments.sort_by(|(ka, la), (kb, lb)| la.cmp(lb).then_with(|| ka.cmp(kb)));
        self.instruments = instruments;

        let mut spectra: Vec<(String, String)> = spectrum_manager
            .spectrum_registry
            .keys()
            .map(|k| (k.clone(), k.clone()))
            .collect();
        spectra.sort_by(|(a, _), (b, _)| a.cmp(b));
        self.spectra = spectra;

        if self
            .selected_spectrum
            .as_ref()
            .is_none_or(|sel| !self.spectra.iter().any(|(k, _)| k == sel))
        {
            self.selected_spectrum = self.spectra.first().map(|(k, _)| k.clone());
        }
        if self
            .selected_instrument
            .as_ref()
            .is_none_or(|sel| !self.instruments.iter().any(|(k, _)| k == sel))
        {
            self.selected_instrument = self.instruments.first().map(|(k, _)| k.clone());
        }
    }

    // -----------------------------------------------------------------------
    // Event polling
    // -----------------------------------------------------------------------

    fn poll_events(&mut self, spectrum_manager: &SpectrumManager) {
        let Some(rx) = self.rx.take() else { return };
        let mut keep = true;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                WorkerEvent::Progress { percent, message } => {
                    self.progress_percent = percent;
                    self.progress_message = message;
                }
                WorkerEvent::Done(result) => {
                    let key = self.pending_source_key.take();
                    self.is_calculating = false;
                    keep = false;
                    if let Some(key) = key {
                        self.catch_result(spectrum_manager, &key, result);
                    }
                }
                WorkerEvent::Error(msg) => {
                    self.is_calculating = false;
                    keep = false;
                    self.set_error(msg);
                }
            }
        }
        if keep {
            self.rx = Some(rx);
        }
    }

    // -----------------------------------------------------------------------
    // Result handling
    // -----------------------------------------------------------------------

    fn catch_result(
        &mut self,
        spectrum_manager: &SpectrumManager,
        source_key: &str,
        data: Array1<f64>,
    ) {
        use luracs_domain::SpectrumData;

        let deconv_name = format!("{source_key}_deconvolved");
        let n = data.len();

        let y_array: Array1<f64> = Array1::from_iter(data.iter().copied());

        let source = spectrum_manager.spectrum_registry.get(source_key);
        let (channels, x_axis) = source
            .map(|s| (s.channels, s.x_axis.clone()))
            .unwrap_or_else(|| (n, Array1::from_iter((0..n).map(|i| i as f64))));
        let source_fg = source.and_then(|s| s.foreground.as_ref());
        let total_counts = y_array
            .iter()
            .filter(|v| v.is_finite() && **v > 0.0)
            .sum::<f64>()
            .round() as u64;

        let sd = SpectrumData {
            y_axis: y_array,
            channels,
            total_counts,
            live_time: source_fg.map_or(1.0, |fg| fg.live_time),
            real_time: source_fg.and_then(|fg| fg.real_time),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: source_fg.and_then(|fg| fg.start_date.clone()),
            end_date: source_fg.and_then(|fg| fg.end_date.clone()),
            spectrum_name: Some(deconv_name.clone()),
            instrument: None,
        };

        self.gui_actions
            .push_cmd(luracs_core::AppCommand::CreateDeconvolvedSpectrum {
                name: deconv_name,
                source_name: Some(source_key.to_owned()),
                channels,
                x_axis,
                data: sd,
            });
    }

    // -----------------------------------------------------------------------
    // Error helper
    // -----------------------------------------------------------------------

    fn set_error(&mut self, msg: impl Into<String>) {
        self.error_message = Some(msg.into());
    }

    // -----------------------------------------------------------------------
    // Validation
    // -----------------------------------------------------------------------

    fn validate_spectrum(&mut self, spectrum_manager: &SpectrumManager) -> Option<(String, usize)> {
        let key = self.selected_spectrum.clone().or_else(|| {
            self.set_error("No spectrum selected");
            None
        })?;
        let spec = spectrum_manager.spectrum_registry.get(&key).or_else(|| {
            self.set_error(format!("Spectrum '{key}' not found"));
            None
        })?;
        if self.subtract_background && spec.background.is_none() {
            self.set_error("Selected spectrum has no background to subtract. Aborting.");
            return None;
        }
        Some((key, spec.channels))
    }

    // -----------------------------------------------------------------------
    // Calculate dispatch
    // -----------------------------------------------------------------------

    fn on_calculate(
        &mut self,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        settings: &SharedSettings,
        ctx: &egui::Context,
    ) {
        let (_, channels) = match self.validate_spectrum(spectrum_manager) {
            Some(v) => v,
            None => return,
        };
        if channels > 5000 {
            self.pending_confirmation = Some(PendingConfirmation {
                algorithm: self.algorithm,
                channels,
            });
            return;
        }
        self.dispatch_calculation(spectrum_manager, io_manager, settings, ctx, self.algorithm);
    }

    fn dispatch_calculation(
        &mut self,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        settings: &SharedSettings,
        ctx: &egui::Context,
        algo: Algorithm,
    ) {
        match algo {
            Algorithm::Rl => self.calculate_rl(spectrum_manager, io_manager, ctx),
            Algorithm::Mlem => self.calculate_mlem(spectrum_manager, settings, ctx),
        }
    }

    fn calculate_rl(
        &mut self,
        spectrum_manager: &SpectrumManager,
        io_manager: &IoManager,
        ctx: &egui::Context,
    ) {
        let source_key = match self.selected_spectrum.clone() {
            Some(k) => k,
            None => return,
        };
        let instrument_key = match self.selected_instrument.clone() {
            Some(k) => k,
            None => {
                self.set_error("No instrument selected");
                return;
            }
        };

        // Extract the resolution k parameter (first element of resolution_params).
        // Try the unique library first, fall back to the generic one.
        let k = {
            let from_unique = io_manager
                .unique_instrument_library
                .get(&instrument_key)
                .and_then(|inst| inst.as_unique())
                .and_then(|u| u.resolution_params.as_ref())
                .and_then(|p| p.first().copied());

            from_unique.or_else(|| {
                io_manager
                    .generic_instrument_library
                    .get(&instrument_key)
                    .and_then(|inst| inst.as_generic())
                    .and_then(|g| g.resolution_params.as_ref())
                    .and_then(|p| p.first().copied())
            })
        };

        let k = match k {
            Some(v) => v,
            None => {
                self.set_error("Selected instrument has no resolution parameters");
                return;
            }
        };

        let (y_axis, x_axis) = match spectrum_manager.spectrum_registry.get(&source_key) {
            Some(spec) => (
                effective_y_axis(spec, self.subtract_background),
                spec.x_axis.clone(),
            ),
            None => return,
        };

        let iterations = self.rl_iterations as usize;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || run_rl_worker(tx, x_axis, y_axis, k, iterations));

        self.rx = Some(rx);
        self.pending_source_key = Some(source_key);
        self.is_calculating = true;
        self.progress_percent = 0;
        self.progress_message = "Starting RL…".into();
        ctx.request_repaint();
    }

    fn calculate_mlem(
        &mut self,
        spectrum_manager: &SpectrumManager,
        settings: &SharedSettings,
        ctx: &egui::Context,
    ) {
        let path = self.mlem_response_path.trim().to_string();
        if path.is_empty() {
            self.set_error("No response matrix path set");
            return;
        }
        if !Path::new(&path).is_file() {
            self.set_error(format!("{path} is not a file!"));
            return;
        }

        let source_key = match self.selected_spectrum.clone() {
            Some(k) => k,
            None => return,
        };

        let (y_axis, x_axis) = match spectrum_manager.spectrum_registry.get(&source_key) {
            Some(spec) => (
                effective_y_axis(spec, self.subtract_background),
                spec.x_axis.clone(),
            ),
            None => return,
        };

        let (resp, idx, bin) = match load_response_npz(&path) {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(path = %path, error = %e, "Failed to load deconvolution response matrix");
                self.set_error(e);
                return;
            }
        };

        // Persist the last-used path.
        {
            let mut settings = settings.write_settings();
            settings.session.last_deconv_response_file = path.clone();
            if let Err(e) = settings.save() {
                tracing::warn!(error = %e, "Failed to save settings after updating response matrix path");
            }
        }

        let iterations = self.mlem_iterations as usize;
        tracing::info!(
            spectrum = %source_key,
            response_file = %path,
            iterations,
            "Starting ML-EM deconvolution worker"
        );
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || run_mlem_worker(tx, y_axis, resp, idx, bin, x_axis, iterations));

        self.rx = Some(rx);
        self.pending_source_key = Some(source_key);
        self.is_calculating = true;
        self.progress_percent = 0;
        self.progress_message = "Starting ML-EM…".into();
        ctx.request_repaint();
    }

    // -----------------------------------------------------------------------
    // UI drawing
    // -----------------------------------------------------------------------

    fn draw_main_ui(&mut self, ui: &mut egui::Ui) {
        form_grid(ui, "deconv_form", 2, |ui| {
            // Algorithm selector
            ui.label("Algorithm");
            let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
            let current = match self.algorithm {
                Algorithm::Rl => "Generalized Richardson-Lucy",
                Algorithm::Mlem => "ML-EM",
            };
            luracs_ui_kit::CraftSelect::new("deconv_algorithm_combo", current)
                .width(280.0 * em)
                .show(ui, |ui| {
                    luracs_ui_kit::CraftSelect::option_value(
                        ui,
                        &mut self.algorithm,
                        Algorithm::Rl,
                        "Generalized Richardson-Lucy",
                    );
                    luracs_ui_kit::CraftSelect::option_value(
                        ui,
                        &mut self.algorithm,
                        Algorithm::Mlem,
                        "ML-EM",
                    );
                });
            ui.end_row();

            // Algorithm-specific parameters flattened into the outer 2-col form grid
            match self.algorithm {
                Algorithm::Rl => self.draw_rl_rows(ui),
                Algorithm::Mlem => self.draw_mlem_rows(ui),
            }

            // Instrument
            ui.label("Instrument");
            self.draw_instrument_combo(ui);
            ui.end_row();

            // Spectrum
            ui.label("Spectrum");
            self.draw_spectrum_combo(ui);
            ui.end_row();

            // Background subtraction toggle
            ui.label("");
            ui.checkbox(&mut self.subtract_background, "Subtract Background");
            ui.end_row();

            // Progress bar
            ui.label("Progress");
            let frac = self.progress_percent as f32 / 100.0;
            ui.add(
                egui::ProgressBar::new(frac)
                    .text(if self.progress_message.is_empty() {
                        format!("{}%", self.progress_percent)
                    } else {
                        self.progress_message.clone()
                    })
                    .desired_width(400.0),
            );
            ui.end_row();
        });
    }

    fn draw_rl_rows(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        ui.label("Iterations");
        luracs_ui_kit::NumberField::new(&mut self.rl_iterations)
            .id_salt("deconv_rl_iterations")
            .range(1..=100_000)
            .width(110.0 * em)
            .show(ui);
        ui.end_row();

        ui.label("Priors");
        ui.horizontal(|ui| {
            // Resolution prior is always applied; the checkbox is shown but
            // disabled to communicate that (matches the Python original).
            ui.add_enabled(
                false,
                egui::Checkbox::new(&mut self.rl_use_resolution, "Use Resolution"),
            );
            ui.checkbox(&mut self.rl_use_efficiency, "Use Efficiency");
        });
        ui.end_row();
    }

    fn draw_mlem_rows(&mut self, ui: &mut egui::Ui) {
        if let Some(Some(path)) = self.response_file_slot.take_ready() {
            self.mlem_response_path = path.display().to_string();
        }
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        ui.label("Iterations");
        luracs_ui_kit::NumberField::new(&mut self.mlem_iterations)
            .id_salt("deconv_mlem_iterations")
            .range(1..=100_000)
            .width(110.0 * em)
            .show(ui);
        ui.end_row();

        ui.label("Response Matrix");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.mlem_response_path)
                    .desired_width(280.0)
                    .hint_text("Path to .npz response matrix"),
            );
            if ui.button("Browse…").clicked() {
                let dlg = rfd::FileDialog::new().add_filter("NPZ Files", &["npz"]);
                self.response_file_slot
                    .spawn(ui.ctx(), move || dlg.pick_file());
            }
        });
        ui.end_row();
    }

    fn draw_instrument_combo(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        let current = self
            .selected_instrument
            .as_ref()
            .and_then(|k| self.instruments.iter().find(|(kk, _)| kk == k))
            .map(|(_, d)| d.clone())
            .unwrap_or_else(|| MISSING_VALUE.into());
        luracs_ui_kit::CraftSelect::new("deconv_instrument_combo", current)
            .width(280.0 * em)
            .show(ui, |ui| {
                for (key, display) in self.instruments.clone() {
                    luracs_ui_kit::CraftSelect::option_value(
                        ui,
                        &mut self.selected_instrument,
                        Some(key),
                        &display,
                    );
                }
            });
    }

    fn draw_spectrum_combo(&mut self, ui: &mut egui::Ui) {
        let em = (luracs_ui_theme::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        let current = self
            .selected_spectrum
            .as_ref()
            .and_then(|k| self.spectra.iter().find(|(kk, _)| kk == k))
            .map(|(_, d)| d.clone())
            .unwrap_or_else(|| MISSING_VALUE.into());
        luracs_ui_kit::CraftSelect::new("deconv_spectrum_combo", current)
            .width(280.0 * em)
            .show(ui, |ui| {
                for (key, display) in self.spectra.clone() {
                    luracs_ui_kit::CraftSelect::option_value(
                        ui,
                        &mut self.selected_spectrum,
                        Some(key),
                        &display,
                    );
                }
            });
    }

    fn draw_modal(&mut self, ui: &egui::Ui) {
        if !ui.is_enabled() {
            return;
        }

        // Error modal
        if let Some(msg) = self.error_message.clone() {
            let outcome = ModalShell::new("deconv_error_modal", "⚠ Error")
                .primary_label("OK")
                .cancel_label(None)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&msg).color(ui.visuals().error_fg_color),
                        )
                        .wrap(),
                    );
                });
            if matches!(outcome, ModalOutcome::Confirmed | ModalOutcome::Cancelled) {
                self.error_message = None;
            }
        }

        // Confirmation modal (large spectrum warning)
        if let Some(pending) = self.pending_confirmation.take() {
            let outcome = ModalShell::new("deconv_confirm_modal", "Proceed?")
                .primary_label("Yes")
                .cancel_label(Some("No"))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(format!(
                            "The chosen spectrum has a large number of channels ({}).\n\
                             This operation can use a lot of memory. Proceed?",
                            pending.channels
                        ))
                        .wrap(),
                    );
                });
            match outcome {
                ModalOutcome::Confirmed => self.confirmed_algorithm = Some(pending.algorithm),
                ModalOutcome::Cancelled => {}
                ModalOutcome::None => self.pending_confirmation = Some(pending),
            }
        }
    }
}

// ===========================================================================
// y-axis helper (free function so the worker thread can use it too)
// ===========================================================================

fn effective_y_axis(spec: &luracs_domain::Spectrum, subtract_background: bool) -> Array1<f64> {
    let arr = if subtract_background {
        // Falls back to foreground CPS when background is absent.
        spec.get_bkg_sub(false)
            .unwrap_or_else(|| Array1::zeros(spec.channels))
    } else {
        spec.get_foreground(false, false)
            .unwrap_or_else(|| Array1::zeros(spec.channels))
    };

    Array1::from_iter(arr.iter().copied())
}

// ===========================================================================
// Worker functions (run on background threads)
// ===========================================================================

type ResponseData = (Array2<f64>, Array1<f64>, Array1<f64>);

/// Read a 2D numeric array from an `.npz` archive, accepting both `f64` (`<f8`)
/// and `f32` (`<f4`) dtypes and widening `f32` to `f64`.
fn read_npz_array2_f64<R: std::io::Read + std::io::Seek>(
    npz: &mut NpzReader<R>,
    name: &str,
) -> Result<Array2<f64>, String> {
    match npz.by_name::<ndarray::OwnedRepr<f64>, ndarray::Ix2>(name) {
        Ok(arr) => Ok(arr),
        Err(first_err) => {
            if let Ok(arr32) = npz.by_name::<ndarray::OwnedRepr<f32>, ndarray::Ix2>(name) {
                return Ok(arr32.mapv(f64::from));
            }
            Err(format!("{name}: {first_err}"))
        }
    }
}

/// Read a 1D numeric array from an `.npz` archive, accepting `f64`, `f32`, and
/// common integer dtypes (`i64`, `i32`, `u64`, `u32`) and widening to `f64`.
fn read_npz_array1_f64<R: std::io::Read + std::io::Seek>(
    npz: &mut NpzReader<R>,
    name: &str,
) -> Result<Array1<f64>, String> {
    match npz.by_name::<ndarray::OwnedRepr<f64>, ndarray::Ix1>(name) {
        Ok(arr) => Ok(arr),
        Err(first_err) => {
            if let Ok(arr) = npz.by_name::<ndarray::OwnedRepr<f32>, ndarray::Ix1>(name) {
                return Ok(arr.mapv(f64::from));
            }
            if let Ok(arr) = npz.by_name::<ndarray::OwnedRepr<i64>, ndarray::Ix1>(name) {
                return Ok(arr.mapv(|v| v as f64));
            }
            if let Ok(arr) = npz.by_name::<ndarray::OwnedRepr<i32>, ndarray::Ix1>(name) {
                return Ok(arr.mapv(f64::from));
            }
            if let Ok(arr) = npz.by_name::<ndarray::OwnedRepr<u64>, ndarray::Ix1>(name) {
                return Ok(arr.mapv(|v| v as f64));
            }
            if let Ok(arr) = npz.by_name::<ndarray::OwnedRepr<u32>, ndarray::Ix1>(name) {
                return Ok(arr.mapv(f64::from));
            }
            Err(format!("{name}: {first_err}"))
        }
    }
}

/// Load + validate the `.npz` response matrix on the calling thread.
fn load_response_npz(path: &str) -> Result<ResponseData, String> {
    use std::fs::File;
    let file = File::open(path).map_err(|e| format!("open {path}: {e}"))?;
    let mut npz = NpzReader::new(file).map_err(|e| format!("parse npz: {e}"))?;

    let names: Vec<String> = npz.names().map_err(|e| format!("list names: {e}"))?;
    for req in ["response_matrix", "indices", "bin_centres"] {
        if !names.iter().any(|n| n == req) {
            return Err(format!("Missing array in response matrix: {req}"));
        }
    }

    let response_matrix = read_npz_array2_f64(&mut npz, "response_matrix")?;
    let indices = read_npz_array1_f64(&mut npz, "indices")?;
    let bin_centres = read_npz_array1_f64(&mut npz, "bin_centres")?;

    Ok((response_matrix, indices, bin_centres))
}

/// RL worker: build a Gaussian PSF and run ML-EM iterations.
fn run_rl_worker(
    tx: Sender<WorkerEvent>,
    x_axis: Array1<f64>,
    y_axis: Array1<f64>,
    k: f64,
    iterations: usize,
) {
    drop(tx.send(WorkerEvent::Progress {
        percent: 0,
        message: "Running RL…".into(),
    }));

    let n = y_axis.len();
    let sensitivity = Array1::ones(n);
    let opts = MlEmOptions { iterations };

    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        richardson_lucy(&x_axis, &y_axis, k, &sensitivity, &opts)
    })) {
        Ok(result) => {
            drop(tx.send(WorkerEvent::Progress {
                percent: 100,
                message: "Done!".into(),
            }));
            drop(tx.send(WorkerEvent::Done(result)));
        }
        Err(_) => {
            drop(tx.send(WorkerEvent::Error("RL calculation panicked".into())));
        }
    }
}

/// MLEM worker: process the response matrix, then run `ml_em`.
fn run_mlem_worker(
    tx: Sender<WorkerEvent>,
    y_axis: Array1<f64>,
    response_matrix: Array2<f64>,
    indices: Array1<f64>,
    bin_centres: Array1<f64>,
    x_axis: Array1<f64>,
    iterations: usize,
) {
    drop(tx.send(WorkerEvent::Progress {
        percent: 0,
        message: "Processing response matrix…".into(),
    }));

    let idx_slice = indices.as_slice().unwrap_or(&[]);
    let bin_slice = bin_centres.as_slice().unwrap_or(&[]);
    let x_slice = x_axis.as_slice().unwrap_or(&[]);

    let csr = process_matrix(&response_matrix, idx_slice, bin_slice, x_slice, x_slice);

    drop(tx.send(WorkerEvent::Progress {
        percent: 50,
        message: "Running ML-EM…".into(),
    }));

    let n = y_axis.len();
    let sensitivity = Array1::ones(n);
    let opts = MlEmOptions { iterations };

    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        ml_em(&y_axis, &csr, &sensitivity, &opts)
    })) {
        Ok(result) => {
            drop(tx.send(WorkerEvent::Progress {
                percent: 100,
                message: "Done!".into(),
            }));
            drop(tx.send(WorkerEvent::Done(result)));
        }
        Err(_) => {
            drop(tx.send(WorkerEvent::Error("ML-EM calculation panicked".into())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use luracs_domain::{Spectrum, SpectrumData};

    #[test]
    fn test_deconvolution_window_kittest_ui_and_modals() {
        use std::sync::{Arc, RwLock};

        let mut win = DeconvolutionWindow::new();
        win.selected_instrument = Some("inst1".into());
        win.selected_spectrum = Some("spec1".into());

        let dir = std::env::temp_dir().join("luracs_test_deconv_kittest");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let mut spectrum_manager = SpectrumManager::new(
            luracs_core::theme::ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        spectrum_manager
            .spectrum_registry
            .insert("spec1".into(), Spectrum::new(32, "Spec 1"));
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io_manager = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let settings: SharedSettings =
            Arc::new(RwLock::new(luracs_core::settings::Settings::new().unwrap()));

        let mut harness = Harness::builder()
            .with_size(egui::vec2(620.0, 340.0))
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, win: &mut DeconvolutionWindow| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    win.render_contents(ui, &spectrum_manager, &io_manager, &settings, true);
                },
                win,
            );
        harness.run();

        // Open Algorithm CraftSelect and switch to "Generalized Richardson-Lucy"
        harness
            .query_all_by_role(egui::accesskit::Role::ComboBox)
            .next()
            .unwrap()
            .click();
        harness.run();
        harness.get_by_label("Generalized Richardson-Lucy").click();
        harness.run();
        assert!(matches!(harness.state().algorithm, Algorithm::Rl));

        // Switch back to ML-EM
        harness
            .query_all_by_role(egui::accesskit::Role::ComboBox)
            .next()
            .unwrap()
            .click();
        harness.run();
        harness.get_by_label("ML-EM").click();
        harness.run();
        assert!(matches!(harness.state().algorithm, Algorithm::Mlem));

        // Click Calculate -> sets calculate_requested (before step_frame consumes it on the next frame)
        harness.get_by_label("Calculate").click();
        harness.step();
        assert!(harness.state().calculate_requested);
        harness.state_mut().calculate_requested = false;

        // Error modal -> OK clears error_message
        harness.state_mut().set_error("bad input");
        harness.run();
        assert!(harness.query_by_label("bad input").is_some());
        harness.get_by_label("OK").click();
        harness.run();
        assert!(harness.state().error_message.is_none());

        // Confirmation modal -> Yes sets confirmed_algorithm
        harness.state_mut().pending_confirmation = Some(PendingConfirmation {
            algorithm: Algorithm::Rl,
            channels: 4096,
        });
        harness.run();
        harness.get_by_label("Yes").click();
        harness.step();
        assert!(matches!(
            harness.state().confirmed_algorithm,
            Some(Algorithm::Rl)
        ));
        harness.state_mut().confirmed_algorithm = None;

        // Confirmation modal -> No clears without setting confirmed_algorithm
        harness.state_mut().confirmed_algorithm = None;
        harness.state_mut().pending_confirmation = Some(PendingConfirmation {
            algorithm: Algorithm::Mlem,
            channels: 4096,
        });
        harness.run();
        harness.get_by_label("No").click();
        harness.run();
        assert!(harness.state().confirmed_algorithm.is_none());

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn test_deconvolution_workers_and_helpers() {
        let mut spec = Spectrum::new(32, "D");
        spec.set_foreground(
            SpectrumData {
                y_axis: Array1::from_elem(32, 10.0),
                channels: 32,
                total_counts: 320,
                live_time: 10.0,
                real_time: None,
                avg_dose_rate: None,
                avg_cps: None,
                start_date: None,
                end_date: None,
                spectrum_name: None,
                instrument: None,
            },
            None,
        );
        assert_eq!(effective_y_axis(&spec, false).len(), 32);
        assert_eq!(effective_y_axis(&spec, true).len(), 32);

        assert!(load_response_npz("/nonexistent/deconv_matrix.npz").is_err());

        let (tx, rx) = std::sync::mpsc::channel();
        let x = Array1::from_iter((0..32).map(|i| i as f64 * 10.0));
        let y = Array1::from_elem(32, 5.0);
        run_rl_worker(tx, x, y, 1.0, 2);
        let events: Vec<WorkerEvent> = rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(e, WorkerEvent::Done(_))));
    }

    #[test]
    fn deconvolution_has_close_button_and_bounded_error_modal() {
        use std::sync::{Arc, RwLock};

        let mut win = DeconvolutionWindow::new();
        win.selected_instrument = Some("inst1".into());
        win.selected_spectrum = Some("spec1".into());

        let dir = std::env::temp_dir().join("luracs_test_deconv_close_modal");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spectrum_manager = SpectrumManager::new(
            luracs_core::theme::ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        spectrum_manager
            .spectrum_registry
            .insert("spec1".into(), Spectrum::new(32, "Spec 1"));
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io_manager = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let settings: SharedSettings =
            Arc::new(RwLock::new(luracs_core::settings::Settings::new().unwrap()));

        let viewport_w = 620.0;
        let viewport_h = 340.0;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(viewport_w, viewport_h))
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, (win, closed): &mut (DeconvolutionWindow, bool)| {
                    ui.ctx()
                        .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                    if !*closed
                        && win.render_contents(ui, &spectrum_manager, &io_manager, &settings, true)
                    {
                        *closed = true;
                    }
                },
                (win, false),
            );
        harness.run();

        // Footer must contain Close button.
        assert!(
            harness.query_by_label("Close").is_some(),
            "Deconvolution footer must contain a Close button"
        );

        // Error modal with a 200-char path must fit inside viewport without clipping OK.
        let long_path = format!("/{}/response_matrix.npz", "a".repeat(200));
        harness
            .state_mut()
            .0
            .set_error(format!("{long_path} is not a file!"));
        harness.run();

        let ok_rect = harness.get_by_label("OK").rect();
        assert!(
            ok_rect.min.x >= 0.0
                && ok_rect.max.x <= viewport_w
                && ok_rect.min.y >= 0.0
                && ok_rect.max.y <= viewport_h,
            "OK button must fit inside {viewport_w}x{viewport_h} viewport, got {ok_rect:?}"
        );

        harness.get_by_label("OK").click();
        harness.run();
        assert!(harness.state().0.error_message.is_none());

        harness.get_by_label("Close").click();
        harness.run();
        assert!(harness.state().1);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn load_response_npz_accepts_f32_and_integer_arrays() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_deconv_npz_f32_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let npz_path = dir.join("f32_response.npz");

        {
            let file = std::fs::File::create(&npz_path).expect("create npz");
            let mut npz = ndarray_npy::NpzWriter::new(file);
            let mat: Array2<f32> = ndarray::arr2(&[[1.0_f32, 0.25_f32], [0.5_f32, 2.0_f32]]);
            let idx: Array1<i32> = ndarray::arr1(&[10_i32, 20_i32]);
            let bins: Array1<f32> = ndarray::arr1(&[100.5_f32, 200.5_f32]);
            npz.add_array("response_matrix", &mat).expect("add mat");
            npz.add_array("indices", &idx).expect("add idx");
            npz.add_array("bin_centres", &bins).expect("add bins");
            npz.finish().expect("finish npz");
        }

        let (mat, idx, bins) =
            load_response_npz(npz_path.to_str().expect("utf8 path")).expect("load f32 npz");
        assert_eq!(mat.shape(), &[2, 2]);
        assert!((mat[[0, 1]] - 0.25).abs() < 1e-6);
        assert!((mat[[1, 1]] - 2.0).abs() < 1e-6);
        assert_eq!(idx.to_vec(), vec![10.0, 20.0]);
        assert_eq!(bins.to_vec(), vec![100.5, 200.5]);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn deconvolution_picks_up_spectra_loaded_after_initial_render() {
        use std::sync::{Arc, RwLock};

        let dir = std::env::temp_dir().join(format!(
            "luracs_test_deconv_live_sync_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut spectrum_manager = SpectrumManager::new(
            luracs_core::theme::ColorScheme::default(),
            dir.clone(),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
        let io_manager = IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
        let settings: SharedSettings =
            Arc::new(RwLock::new(luracs_core::settings::Settings::new().unwrap()));

        let mut win = DeconvolutionWindow::new();
        let ctx = egui::Context::default();

        // Frame 1: no spectra loaded yet.
        win.step_frame(&ctx, &spectrum_manager, &io_manager, &settings);
        assert!(win.spectra.is_empty());
        assert!(win.selected_spectrum.is_none());

        // Frame 2: spectrum loaded dynamically -> immediately visible & auto-selected.
        spectrum_manager
            .spectrum_registry
            .insert("Raysid-GRF-Eu152".into(), Spectrum::new(1024, "Raysid"));
        win.step_frame(&ctx, &spectrum_manager, &io_manager, &settings);
        assert_eq!(
            win.selected_spectrum.as_deref(),
            Some("Raysid-GRF-Eu152")
        );

        // Frame 3: spectrum removed -> selection cleared cleanly.
        spectrum_manager.spectrum_registry.clear();
        win.step_frame(&ctx, &spectrum_manager, &io_manager, &settings);
        assert!(win.selected_spectrum.is_none());

        drop(std::fs::remove_dir_all(&dir));
    }
}
