//! Staged draft copy of editable application settings (`SettingsDraft`).

use std::collections::BTreeMap;

use luracs_core::settings::Settings;
use luracs_core::theme::ColorScheme;

// ===========================================================================
// Draw-mode helper
// ===========================================================================
//
// The Python dialog used three radio buttons that map to two bools. Keep
// the three-button UX, represent it as a discrete enum in the draft.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum DrawMode {
    Pen,
    Brush,
    #[default]
    Both,
}

impl DrawMode {
    pub(super) const fn from_flags(pen: bool, brush: bool) -> Self {
        match (pen, brush) {
            (true, false) => Self::Pen,
            (false, true) => Self::Brush,
            _ => Self::Both, // covers (true, true) and the defensive (false, false)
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

// ===========================================================================
// ColourScheme presentation
// ===========================================================================
//
// The exact variant names come from `luracs_core::theme::ColorScheme`. Assumed here
// to match the Python `ColorSchemes` values: LibreOffice / Matplotlib /
// Catppuccin. Adjust if your enum differs.
pub(super) const fn color_scheme_choices() -> [(ColorScheme, &'static str); 3] {
    [
        (ColorScheme::LibreOffice, "LibreOffice"),
        (ColorScheme::Mpl, "Matplotlib"),
        (ColorScheme::Catppuccin, "Catppuccin"),
    ]
}

// ===========================================================================
// Draft
// ===========================================================================

/// Staged copy of every editable setting. Kept in lockstep with
/// [`luracs_core::settings::Settings`] by [`SettingsDraft::from_settings`].
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct SettingsDraft {
    // Theme
    pub(super) theme_name: String,
    pub(super) appearance: crate::theme_egui::CraftAppearance,
    pub(super) color_rotator_scheme: ColorScheme,
    pub(super) font_size: u32,

    // Shortcuts
    pub(super) keybindings: BTreeMap<String, String>,

    // Plotting
    pub(super) draw_mode: DrawMode,
    pub(super) energy_max: f64,
    pub(super) tabbed_spectrum_view: bool,

    // Importing
    pub(super) load_rois: bool,
    pub(super) load_instrument: bool,
    pub(super) load_calibration: bool,

    // Scanning
    pub(super) update_loop_delay_s: f64,
    pub(super) spectrum_update_delay_s: f64,
    pub(super) ui_scan_length: u32,
    pub(super) headless_scan_length: u32,

    // GPS
    pub(super) gps_sample_frequency: f64,
    pub(super) gps_point_alpha: u8,
    pub(super) gps_move_to_current_max_rate_s: f64,
    pub(super) gps_save_extra_gps_data: bool,
    pub(super) gps_save_extra_measurement_time_data: bool,

    // Optimizer
    pub(super) optimizer_max_iter: usize,
    pub(super) optimizer_tolerance: f64,
    pub(super) optimizer_use_chi2_weight: bool,

    // Real-time
    pub(super) real_time_values_buffer_length: usize,

    // Spectrogram
    pub(super) spectrogram_history_length: usize,
    pub(super) spectrogram_roi_display_duration_s: f64,

    // Logging
    pub(super) logging_verbose_calculations: bool,
    pub(super) logging_buffer_length: usize,
    pub(super) logging_catch_exceptions: bool,
    pub(super) logging_write_to_file: bool,
    pub(super) logging_write_to_console: bool,
}

impl SettingsDraft {
    /// Create a new `SettingsDraft` from a `Settings` instance.
    pub(super) fn from_settings(s: &Settings) -> Self {
        Self {
            theme_name: s.theme.name.clone(),
            appearance: crate::theme_egui::CraftAppearance::from_theme_settings(&s.theme),
            color_rotator_scheme: s.theme.color_rotator_scheme,
            font_size: s.theme.font_size,
            keybindings: luracs_core::Keymap::from_overrides(&s.keybindings)
                .overrides()
                .clone(),

            draw_mode: DrawMode::from_flags(s.plotting.pen, s.plotting.brush),
            energy_max: s.plotting.energy_max,
            tabbed_spectrum_view: s.plotting.tabbed_spectrum_view,

            load_rois: s.importing.load_rois,
            load_instrument: s.importing.load_instrument,
            load_calibration: s.importing.load_calibration,

            update_loop_delay_s: s.scanning.update_loop_delay_s,
            spectrum_update_delay_s: s.scanning.spectrum_update_delay_s,
            ui_scan_length: s.scanning.ui_scan_length,
            headless_scan_length: s.scanning.headless_scan_length,

            gps_sample_frequency: s.gps.sample_frequency,
            gps_point_alpha: s.gps.point_alpha,
            gps_move_to_current_max_rate_s: s.gps.move_to_current_max_rate_s,
            gps_save_extra_gps_data: s.gps.save_extra_gps_data,
            gps_save_extra_measurement_time_data: s.gps.save_extra_measurement_time_data,

            optimizer_max_iter: s.optimizer.max_iter,
            optimizer_tolerance: s.optimizer.tolerance,
            optimizer_use_chi2_weight: s.optimizer.use_chi2_weight,

            real_time_values_buffer_length: s.real_time.values_buffer_length,

            spectrogram_history_length: s.spectrogram.history_length,
            spectrogram_roi_display_duration_s: s.spectrogram.roi_display_duration_s,

            logging_verbose_calculations: s.logging.verbose_calculations,
            logging_buffer_length: s.logging.buffer_length,
            logging_catch_exceptions: s.logging.catch_exceptions,
            logging_write_to_file: s.logging.write_to_file,
            logging_write_to_console: s.logging.write_to_console,
        }
    }
}

// ===========================================================================
// Dialog
// ===========================================================================
