//! Staged draft copy of editable application settings (`SettingsDraft`).

use std::collections::BTreeMap;

use luracs_core::settings::Settings;
use luracs_core::theme::ColorScheme;

/// Discrete 3-way radio representation of the `(pen, brush)` plotting flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DrawMode {
    #[default]
    Both,
    Brush,
    Pen,
}

/// Staged GPS settings fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct GpsDraft {
    pub(super) move_to_current_max_rate_s: f64,
    pub(super) point_alpha: u8,
    pub(super) sample_frequency: f64,
    pub(super) save_extra_gps_data: bool,
    pub(super) save_extra_measurement_time_data: bool,
}

/// Staged import settings fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ImportingDraft {
    pub(super) load_calibration: bool,
    pub(super) load_instrument: bool,
    pub(super) load_rois: bool,
}

/// Staged logging settings fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct LoggingDraft {
    pub(super) buffer_length: usize,
    pub(super) catch_exceptions: bool,
    pub(super) sinks: LoggingSinksDraft,
    pub(super) verbose_calculations: bool,
}

/// Staged logging output-sink flags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct LoggingSinksDraft {
    pub(super) write_to_console: bool,
    pub(super) write_to_file: bool,
}

/// Staged peak-fitting optimizer settings fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct OptimizerDraft {
    pub(super) integrate_bins: bool,
    pub(super) max_iter: usize,
    pub(super) tolerance: f64,
    pub(super) use_chi2_weight: bool,
}

/// Staged spectrum plotting settings fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct PlottingDraft {
    pub(super) draw_mode: DrawMode,
    pub(super) energy_max: f64,
    pub(super) tabbed_spectrum_view: bool,
}

/// Staged real-time buffer settings fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct RealTimeDraft {
    pub(super) values_buffer_length: usize,
}

/// Staged acquisition scanning settings fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct ScanningDraft {
    pub(super) headless_scan_length: u32,
    pub(super) ortec_rbf_dir: String,
    pub(super) spectrum_update_delay_s: f64,
    pub(super) ui_scan_length: u32,
    pub(super) update_loop_delay_s: f64,
}

/// Staged copy of every editable setting, kept in lockstep with
/// [`luracs_core::settings::Settings`] by [`SettingsDraft::from_settings`].
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct SettingsDraft {
    pub(super) gps: GpsDraft,
    pub(super) importing: ImportingDraft,
    pub(super) keybindings: BTreeMap<String, String>,
    pub(super) logging: LoggingDraft,
    pub(super) optimizer: OptimizerDraft,
    pub(super) plotting: PlottingDraft,
    pub(super) real_time: RealTimeDraft,
    pub(super) scanning: ScanningDraft,
    pub(super) spectrogram: SpectrogramDraft,
    pub(super) theme: ThemeDraft,
}

/// Staged spectrogram settings fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct SpectrogramDraft {
    pub(super) history_length: usize,
    pub(super) roi_display_duration_s: f64,
}

/// Staged theme and appearance settings fields.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ThemeDraft {
    pub(super) appearance: luracs_egui_kit::theme_egui::CraftAppearance,
    pub(super) color_rotator_scheme: ColorScheme,
    pub(super) font_size: u32,
    pub(super) name: String,
}

impl DrawMode {
    pub(super) const fn from_flags(pen: bool, brush: bool) -> Self {
        // INVARIANT: `(false, false)` defensively maps to `Both` so spectrum
        // traces can never become completely invisible.
        match (pen, brush) {
            (true, false) => Self::Pen,
            (false, true) => Self::Brush,
            _ => Self::Both,
        }
    }

    pub(super) const fn to_flags(self) -> (bool, bool) {
        match self {
            Self::Pen => (true, false),
            Self::Brush => (false, true),
            Self::Both => (true, true),
        }
    }
}

impl SettingsDraft {
    /// Create a new `SettingsDraft` from a `Settings` instance.
    pub(super) fn from_settings(settings: &Settings) -> Self {
        Self {
            gps: GpsDraft {
                move_to_current_max_rate_s: settings.gps.move_to_current_max_rate_s,
                point_alpha: settings.gps.point_alpha,
                sample_frequency: settings.gps.sample_frequency,
                save_extra_gps_data: settings.gps.save_extra_gps_data,
                save_extra_measurement_time_data: settings.gps.save_extra_measurement_time_data,
            },
            importing: ImportingDraft {
                load_calibration: settings.importing.load_calibration,
                load_instrument: settings.importing.load_instrument,
                load_rois: settings.importing.load_rois,
            },
            keybindings: luracs_core::Keymap::from_overrides(&settings.keybindings)
                .overrides()
                .clone(),
            logging: LoggingDraft {
                buffer_length: settings.logging.buffer_length,
                catch_exceptions: settings.logging.catch_exceptions,
                sinks: LoggingSinksDraft {
                    write_to_console: settings.logging.write_to_console,
                    write_to_file: settings.logging.write_to_file,
                },
                verbose_calculations: settings.logging.verbose_calculations,
            },
            optimizer: OptimizerDraft {
                integrate_bins: settings.optimizer.integrate_bins,
                max_iter: settings.optimizer.max_iter,
                tolerance: settings.optimizer.tolerance,
                use_chi2_weight: settings.optimizer.use_chi2_weight,
            },
            plotting: PlottingDraft {
                draw_mode: DrawMode::from_flags(settings.plotting.pen, settings.plotting.brush),
                energy_max: settings.plotting.energy_max,
                tabbed_spectrum_view: settings.plotting.tabbed_spectrum_view,
            },
            real_time: RealTimeDraft {
                values_buffer_length: settings.real_time.values_buffer_length,
            },
            scanning: ScanningDraft {
                headless_scan_length: settings.scanning.headless_scan_length,
                ortec_rbf_dir: settings.scanning.ortec_rbf_dir.clone().unwrap_or_default(),
                spectrum_update_delay_s: settings.scanning.spectrum_update_delay_s,
                ui_scan_length: settings.scanning.ui_scan_length,
                update_loop_delay_s: settings.scanning.update_loop_delay_s,
            },
            spectrogram: SpectrogramDraft {
                history_length: settings.spectrogram.history_length,
                roi_display_duration_s: settings.spectrogram.roi_display_duration_s,
            },
            theme: ThemeDraft {
                appearance: luracs_egui_kit::theme_egui::CraftAppearance::from_theme_settings(
                    &settings.theme,
                ),
                color_rotator_scheme: settings.theme.color_rotator_scheme,
                font_size: settings.theme.font_size,
                name: settings.theme.name.clone(),
            },
        }
    }
}

pub(super) const fn color_scheme_choices() -> [(ColorScheme, &'static str); 3] {
    [
        (ColorScheme::LibreOffice, "LibreOffice"),
        (ColorScheme::Mpl, "Matplotlib"),
        (ColorScheme::Catppuccin, "Catppuccin"),
    ]
}
