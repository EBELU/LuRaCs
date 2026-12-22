//! Unified static command catalog shared by the desktop GUI and headless CLI.
//!
//! Every menu action, shortcut, command palette entry, dock panel focus action,
//! and workspace preset is declared once in [`CommandRegistry`] with a stable
//! dot-separated ASCII `snake_case` identifier, label, category, optional
//! default shortcut, and availability metadata evaluated against
//! [`AvailabilityContext`].

// INVARIANT: Every `CommandSpec::id` is unique, non-empty, dot-separated lowercase ASCII
// `snake_case`, and every `Some(shortcut)` parses cleanly via `KeyChord::parse`.
const COMMANDS: &[CommandSpec] = &[
    // File
    CommandSpec {
        id: "file.import",
        label: "Import",
        category: CommandCategory::File,
        shortcut: Some("Ctrl+O"),
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "file.data_library.open",
        label: "Data Library",
        category: CommandCategory::File,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "file.data_library.export",
        label: "Export Data Library",
        category: CommandCategory::File,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "file.data_library.import",
        label: "Import Data Library",
        category: CommandCategory::File,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "file.location.show",
        label: "Show File Location",
        category: CommandCategory::File,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "file.drivers.import",
        label: "Import Drivers",
        category: CommandCategory::File,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "file.drivers.open",
        label: "Drivers",
        category: CommandCategory::File,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "file.recent.clear",
        label: "Clear Recent Files",
        category: CommandCategory::File,
        shortcut: None,
        destructive: true,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "file.exit",
        label: "Exit",
        category: CommandCategory::File,
        shortcut: Some("Ctrl+Q"),
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    // View
    CommandSpec {
        id: "view.map.track_location",
        label: "Map: Track Current Location",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.map.move_current",
        label: "Map: Move to Current Location",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.map.move_start",
        label: "Map: Move to Track Start",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.map.move_end",
        label: "Map: Move to Track End",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.real_time.mark_average",
        label: "Real Time: Mark Average",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.spectrogram_rois.compact",
        label: "Spectrogram ROIs: Compact View",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.spectrum.cursor_emissions",
        label: "Spectrum: Show Cursor Emissions",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.spectrum.roi_labels",
        label: "Spectrum: Show ROI Labels",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.spectrum.uncertainty_band",
        label: "Spectrum: Show Uncertainty Band",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.spectrum.tabbed",
        label: "Tabbed Spectrum View",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.spectrum.combined",
        label: "Combined Spectrum View",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "view.inspector.toggle",
        label: "Show Inspector",
        category: CommandCategory::View,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    // Detector
    CommandSpec {
        id: "detector.acquisition.start",
        label: "Start Acquisition",
        category: CommandCategory::Detector,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: true,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "detector.acquisition.stop",
        label: "Stop Acquisition",
        category: CommandCategory::Detector,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: true,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "detector.reset_all",
        label: "Reset All Spectra",
        category: CommandCategory::Detector,
        shortcut: None,
        destructive: true,
        needs_spectrum: false,
        needs_detector: true,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "detector.disconnect_all",
        label: "Disconnect All",
        category: CommandCategory::Detector,
        shortcut: None,
        destructive: true,
        needs_spectrum: false,
        needs_detector: true,
        available_in_si_mode: true,
    },
    // Devices
    CommandSpec {
        id: "devices.usb.open",
        label: "Connect USB",
        category: CommandCategory::Devices,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "devices.ble.open",
        label: "Connect Bluetooth",
        category: CommandCategory::Devices,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "devices.network.open",
        label: "Connect Network",
        category: CommandCategory::Devices,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "devices.serial.open",
        label: "Connect Serial",
        category: CommandCategory::Devices,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "devices.serial_gps.open",
        label: "Connect Serial GPS",
        category: CommandCategory::Devices,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    // Gamma Tools
    CommandSpec {
        id: "gamma.calibration.open",
        label: "Calibration",
        category: CommandCategory::GammaTools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "gamma.resolution.open",
        label: "Resolution",
        category: CommandCategory::GammaTools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "gamma.snip.open",
        label: "SNIP",
        category: CommandCategory::GammaTools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "tools.spectrum_edit.open",
        label: "Spectrum Edit",
        category: CommandCategory::Tools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "gamma.efficiency.open",
        label: "Efficiency",
        category: CommandCategory::GammaTools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "gamma.deconvolution.open",
        label: "Deconvolution",
        category: CommandCategory::GammaTools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "gamma.peak_features.open",
        label: "Peak Features",
        category: CommandCategory::GammaTools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    // Tools
    CommandSpec {
        id: "tools.calc_roi.add",
        label: "Add Calc ROI",
        category: CommandCategory::Tools,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    // Panels (20 dockable panels; only Measure is available in locked SI Mode)
    CommandSpec {
        id: "panel.spectrum.focus",
        label: "Spectrum",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.spectrogram.focus",
        label: "Spectrogram",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.map.focus",
        label: "Map",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.measure.focus",
        label: "Measure",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "panel.isotopics.focus",
        label: "Isotopics",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.derivatives.focus",
        label: "Spectrum Derivatives",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.spectrum_rois.focus",
        label: "Spectrum ROIs",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.spectrogram_rois.focus",
        label: "Spectrogram ROIs",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.spectrum_info.focus",
        label: "Spectrum Info",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.data_library.focus",
        label: "Data Library",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.calibration.focus",
        label: "Calibration",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.resolution.focus",
        label: "Resolution",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.snip.focus",
        label: "SNIP",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.spectrum_edit.focus",
        label: "Spectrum Edit",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.efficiency.focus",
        label: "Efficiency",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.deconvolution.focus",
        label: "Deconvolution",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.peak_features.focus",
        label: "Peak Features",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.real_time.focus",
        label: "Real Time Values",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.detectors.focus",
        label: "Detectors",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.console.focus",
        label: "Console",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.system_log.focus",
        label: "System Log",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "panel.inspector.focus",
        label: "Inspector",
        category: CommandCategory::Panel,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    // Workspace presets
    CommandSpec {
        id: "workspace.preset.default",
        label: "Preset: Default",
        category: CommandCategory::Workspace,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "workspace.preset.analysis",
        label: "Preset: Analysis",
        category: CommandCategory::Workspace,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "workspace.preset.survey",
        label: "Preset: Survey",
        category: CommandCategory::Workspace,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "workspace.preset.calibration",
        label: "Preset: Calibration & QA",
        category: CommandCategory::Workspace,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "workspace.preset.measure",
        label: "Preset: Measure",
        category: CommandCategory::Workspace,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    CommandSpec {
        id: "workspace.preset.reset",
        label: "Reset Active Layout",
        category: CommandCategory::Workspace,
        shortcut: None,
        destructive: true,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: false,
    },
    // Options
    CommandSpec {
        id: "options.settings.open",
        label: "Settings",
        category: CommandCategory::Options,
        shortcut: Some("Ctrl+,"),
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "options.si_mode.toggle",
        label: "Toggle SI Mode",
        category: CommandCategory::Options,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "options.command_palette.open",
        label: "Command Palette",
        category: CommandCategory::Options,
        shortcut: Some("Ctrl+K"),
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    // Help
    CommandSpec {
        id: "help.documentation.open",
        label: "Documentation",
        category: CommandCategory::Help,
        shortcut: Some("F1"),
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "help.bibliography.open",
        label: "Bibliography",
        category: CommandCategory::Help,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
    CommandSpec {
        id: "help.about.show",
        label: "About LuRaCs",
        category: CommandCategory::Help,
        shortcut: None,
        destructive: false,
        needs_spectrum: false,
        needs_detector: false,
        available_in_si_mode: true,
    },
];

/// Runtime application state used to evaluate whether a command is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AvailabilityContext {
    /// Whether at least one spectrum is currently loaded.
    pub has_spectrum: bool,
    /// Whether at least one live detector is currently connected.
    pub has_detector: bool,
    /// Whether locked SI Mode is active, restricting the UI to the Measure workflow.
    pub si_mode: bool,
}

/// Top-level functional grouping for a [`CommandSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandCategory {
    /// File import, data library, driver, and application exit actions.
    File,
    /// Plot, map, and spectrum display toggles.
    View,
    /// Live detector acquisition, reset, and disconnect actions.
    Detector,
    /// Hardware connection dialogs (USB, Bluetooth, network, serial GPS).
    Devices,
    /// Gamma spectroscopy calibration, resolution, efficiency, and peak tools.
    GammaTools,
    /// Auxiliary analysis tools such as calculated ROIs.
    Tools,
    /// Focus commands for dockable workspace panels.
    Panel,
    /// Named workspace layout presets and layout reset.
    Workspace,
    /// Application settings, SI Mode toggle, and command palette.
    Options,
    /// Documentation, bibliography, and about dialogs.
    Help,
}

/// Canonical static catalog of all `LuRaCs` commands.
///
/// # Examples
///
/// ```
/// use luracs_core::command_registry::{AvailabilityContext, CommandCategory, CommandRegistry};
///
/// let spec = CommandRegistry::find("detector.acquisition.start").unwrap();
/// assert_eq!(spec.category, CommandCategory::Detector);
///
/// let no_detector = AvailabilityContext::default();
/// assert!(!CommandRegistry::is_enabled(spec, &no_detector));
/// assert_eq!(
///     CommandRegistry::disabled_reason(spec, &no_detector),
///     Some("Requires a connected detector")
/// );
/// ```
#[derive(Debug, Clone, Copy)]
pub struct CommandRegistry;

/// Static specification of a single `LuRaCs` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    /// Unique dot-separated lowercase ASCII `snake_case` identifier (e.g. `"file.import"`).
    pub id: &'static str,
    /// Human-readable display label for menus and the command palette.
    pub label: &'static str,
    /// Top-level functional category.
    pub category: CommandCategory,
    /// Optional default keyboard shortcut string parseable by [`crate::KeyChord::parse`].
    pub shortcut: Option<&'static str>,
    /// Whether executing the command discards state or disconnects hardware.
    pub destructive: bool,
    /// Whether the command requires at least one loaded spectrum.
    pub needs_spectrum: bool,
    /// Whether the command requires at least one connected detector.
    pub needs_detector: bool,
    /// Whether the command remains accessible while locked SI Mode is active.
    pub available_in_si_mode: bool,
}

impl CommandCategory {
    /// All command categories in canonical display order.
    pub const ALL: [Self; 10] = [
        Self::File,
        Self::View,
        Self::Detector,
        Self::Devices,
        Self::GammaTools,
        Self::Tools,
        Self::Panel,
        Self::Workspace,
        Self::Options,
        Self::Help,
    ];

    /// Returns the human-readable category label for menus, badges, and CLI output.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::View => "View",
            Self::Detector => "Detector",
            Self::Devices => "Devices",
            Self::GammaTools => "Gamma Tools",
            Self::Tools => "Tools",
            Self::Panel => "Panel",
            Self::Workspace => "Workspace",
            Self::Options => "Options",
            Self::Help => "Help",
        }
    }

    /// Parses a category name or slug case-insensitively.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let normalized = input.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        match normalized.as_str() {
            "file" => Some(Self::File),
            "view" => Some(Self::View),
            "detector" => Some(Self::Detector),
            "devices" | "device" => Some(Self::Devices),
            "gamma_tools" | "gammatools" | "gamma" => Some(Self::GammaTools),
            "tools" => Some(Self::Tools),
            "panel" | "panels" => Some(Self::Panel),
            "workspace" | "presets" | "preset" => Some(Self::Workspace),
            "options" => Some(Self::Options),
            "help" => Some(Self::Help),
            _ => None,
        }
    }

    /// Returns the lowercase ASCII slug for CLI filtering and autocomplete.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::View => "view",
            Self::Detector => "detector",
            Self::Devices => "devices",
            Self::GammaTools => "gamma_tools",
            Self::Tools => "tools",
            Self::Panel => "panel",
            Self::Workspace => "workspace",
            Self::Options => "options",
            Self::Help => "help",
        }
    }
}

impl CommandRegistry {
    /// Returns the complete canonical slice of `LuRaCs` command specifications.
    #[must_use]
    pub const fn all() -> &'static [CommandSpec] {
        COMMANDS
    }

    /// Iterates over all command specifications belonging to `cat`.
    pub fn by_category(cat: CommandCategory) -> impl Iterator<Item = &'static CommandSpec> {
        COMMANDS.iter().filter(move |spec| spec.category == cat)
    }

    /// Returns a human-readable explanation if `spec` is disabled under `ctx`,
    /// or `None` if it is enabled.
    #[must_use]
    pub const fn disabled_reason(
        spec: &CommandSpec,
        ctx: &AvailabilityContext,
    ) -> Option<&'static str> {
        // INVARIANT: SI Mode lockout takes precedence over detector/spectrum requirements so
        // operators always see the mode restriction first.
        if ctx.si_mode && !spec.available_in_si_mode {
            return Some("Not available in SI Mode");
        }
        if spec.needs_detector && !ctx.has_detector {
            return Some("Requires a connected detector");
        }
        if spec.needs_spectrum && !ctx.has_spectrum {
            return Some("Requires a loaded spectrum");
        }
        None
    }

    /// Looks up a command specification by its exact dot-separated identifier.
    #[must_use]
    pub fn find(id: &str) -> Option<&'static CommandSpec> {
        COMMANDS.iter().find(|spec| spec.id == id)
    }

    /// Returns `true` if a command with `id` exists and is currently executable under `ctx`.
    #[must_use]
    pub fn is_available(id: &str, ctx: &AvailabilityContext) -> bool {
        Self::find(id).is_some_and(|spec| Self::is_enabled(spec, ctx))
    }

    /// Returns `true` if `spec` is currently executable under `ctx`.
    #[must_use]
    pub const fn is_enabled(spec: &CommandSpec, ctx: &AvailabilityContext) -> bool {
        Self::disabled_reason(spec, ctx).is_none()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn all_command_ids_are_unique_and_dot_separated() {
        let mut seen = HashSet::new();
        for spec in CommandRegistry::all() {
            assert!(
                !spec.id.is_empty(),
                "command ID must not be empty for label {}",
                spec.label
            );
            assert!(
                spec.id.contains('.'),
                "command ID '{}' must be dot-separated",
                spec.id
            );
            assert!(
                spec.id.split('.').all(|seg| !seg.is_empty()
                    && seg
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')),
                "command ID '{}' must use lowercase ASCII snake_case dot segments",
                spec.id
            );
            assert!(
                seen.insert(spec.id),
                "duplicate command ID detected: '{}'",
                spec.id
            );
            assert!(
                !spec.label.is_empty(),
                "command label must not be empty for '{}'",
                spec.id
            );
        }
    }

    #[test]
    fn canonical_counts_and_categories_are_complete() {
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::File).count(),
            9
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::View).count(),
            12
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::Detector).count(),
            4
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::Devices).count(),
            5
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::GammaTools).count(),
            6
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::Tools).count(),
            2
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::Panel).count(),
            22
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::Workspace).count(),
            6
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::Options).count(),
            3
        );
        assert_eq!(
            CommandRegistry::by_category(CommandCategory::Help).count(),
            3
        );
        assert_eq!(CommandRegistry::all().len(), 72);

        for cat in CommandCategory::ALL {
            assert!(!cat.label().is_empty());
            assert_eq!(CommandCategory::parse(cat.slug()), Some(cat));
            assert_eq!(CommandCategory::parse(cat.label()), Some(cat));
            assert!(
                CommandRegistry::by_category(cat).next().is_some(),
                "category {:?} must have at least one command",
                cat
            );
        }
    }

    #[test]
    fn detector_and_spectrum_availability_predicates_and_reasons() {
        let empty = AvailabilityContext::default();
        let with_detector = AvailabilityContext {
            has_spectrum: false,
            has_detector: true,
            si_mode: false,
        };
        let with_spectrum = AvailabilityContext {
            has_spectrum: true,
            has_detector: false,
            si_mode: false,
        };

        let start = CommandRegistry::find("detector.acquisition.start").unwrap();
        assert!(!CommandRegistry::is_enabled(start, &empty));
        assert_eq!(
            CommandRegistry::disabled_reason(start, &empty),
            Some("Requires a connected detector")
        );
        assert!(CommandRegistry::is_enabled(start, &with_detector));
        assert_eq!(
            CommandRegistry::disabled_reason(start, &with_detector),
            None
        );

        let calc_roi = CommandRegistry::find("tools.calc_roi.add").unwrap();
        assert!(CommandRegistry::is_enabled(calc_roi, &empty));

        let spectrum_only = CommandSpec {
            id: "test.spectrum_only",
            label: "Spectrum Only",
            category: CommandCategory::Tools,
            shortcut: None,
            destructive: false,
            needs_spectrum: true,
            needs_detector: false,
            available_in_si_mode: false,
        };
        assert!(!CommandRegistry::is_enabled(&spectrum_only, &empty));
        assert_eq!(
            CommandRegistry::disabled_reason(&spectrum_only, &empty),
            Some("Requires a loaded spectrum")
        );
        assert!(CommandRegistry::is_enabled(&spectrum_only, &with_spectrum));
        assert_eq!(
            CommandRegistry::disabled_reason(&spectrum_only, &with_spectrum),
            None
        );

        // SI Mode takes precedence over needs_spectrum when both fail.
        let si_empty = AvailabilityContext {
            has_spectrum: false,
            has_detector: false,
            si_mode: true,
        };
        assert_eq!(
            CommandRegistry::disabled_reason(&spectrum_only, &si_empty),
            Some("Not available in SI Mode")
        );
    }

    #[test]
    fn find_returns_expected_specs_and_none_for_unknown() {
        let import = CommandRegistry::find("file.import").expect("file.import must exist");
        assert_eq!(import.category, CommandCategory::File);
        assert_eq!(import.shortcut, Some("Ctrl+O"));

        let start = CommandRegistry::find("detector.acquisition.start")
            .expect("detector.acquisition.start must exist");
        assert_eq!(start.category, CommandCategory::Detector);
        assert!(start.needs_detector);
        assert!(!start.destructive);

        let reset =
            CommandRegistry::find("detector.reset_all").expect("detector.reset_all must exist");
        assert!(reset.destructive);
        assert!(reset.needs_detector);

        let palette = CommandRegistry::find("options.command_palette.open")
            .expect("options.command_palette.open must exist");
        assert_eq!(palette.shortcut, Some("Ctrl+K"));

        assert!(CommandRegistry::find("nonexistent.command").is_none());
    }

    #[test]
    fn si_mode_gating_locks_panels_and_presets_except_measure_and_exit() {
        let si_ctx = AvailabilityContext {
            has_spectrum: true,
            has_detector: true,
            si_mode: true,
        };

        let measure = CommandRegistry::find("panel.measure.focus").unwrap();
        assert!(CommandRegistry::is_enabled(measure, &si_ctx));
        assert_eq!(CommandRegistry::disabled_reason(measure, &si_ctx), None);

        let si_toggle = CommandRegistry::find("options.si_mode.toggle").unwrap();
        assert!(CommandRegistry::is_enabled(si_toggle, &si_ctx));

        let file_exit = CommandRegistry::find("file.exit").unwrap();
        assert!(CommandRegistry::is_enabled(file_exit, &si_ctx));

        let spectrum = CommandRegistry::find("panel.spectrum.focus").unwrap();
        assert!(!CommandRegistry::is_enabled(spectrum, &si_ctx));
        assert_eq!(
            CommandRegistry::disabled_reason(spectrum, &si_ctx),
            Some("Not available in SI Mode")
        );

        let enabled_panels_in_si: Vec<&str> = CommandRegistry::by_category(CommandCategory::Panel)
            .filter(|spec| CommandRegistry::is_enabled(spec, &si_ctx))
            .map(|spec| spec.id)
            .collect();
        assert_eq!(enabled_panels_in_si, vec!["panel.measure.focus"]);

        for preset in CommandRegistry::by_category(CommandCategory::Workspace) {
            assert!(
                !CommandRegistry::is_enabled(preset, &si_ctx),
                "workspace command '{}' should be disabled in SI Mode",
                preset.id
            );
        }

        for view_toggle in [
            "view.map.track_location",
            "view.real_time.mark_average",
            "view.spectrogram_rois.compact",
            "view.spectrum.cursor_emissions",
            "view.spectrum.roi_labels",
            "view.spectrum.uncertainty_band",
        ] {
            let spec = CommandRegistry::find(view_toggle)
                .unwrap_or_else(|| panic!("missing view toggle command {view_toggle}"));
            assert_eq!(spec.category, CommandCategory::View);
            assert!(
                !CommandRegistry::is_enabled(spec, &si_ctx),
                "view toggle '{view_toggle}' should be disabled in SI Mode"
            );
            assert!(CommandRegistry::is_enabled(
                spec,
                &AvailabilityContext::default()
            ));
        }
    }
}
