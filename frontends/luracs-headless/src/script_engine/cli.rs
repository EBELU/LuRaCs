use clap::{Parser, Subcommand, ValueEnum};

use super::ScriptContext;

#[derive(ValueEnum, Clone, Copy, Debug)]
pub(super) enum CliNetworkDeviceKind {
    #[value(name = "detective_x", alias = "detective-x", alias = "detectivex")]
    DetectiveX,
    #[value(name = "digibase_e", alias = "digibase-e", alias = "digibasee")]
    DigiBaseE,
    #[value(name = "identifinder", alias = "identifinder400")]
    Identifinder,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub(super) enum CliSerialDeviceKind {
    #[value(name = "digidart")]
    DigiDart,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub(super) enum CliUsbDeviceKind {
    Auto,
    #[value(name = "detective_x", alias = "detective-x", alias = "detectivex")]
    DetectiveX,
    #[value(name = "digibase")]
    DigiBase,
    #[value(name = "digibase_rh", alias = "digibase-rh")]
    DigiBaseRh,
    #[value(name = "digidart")]
    DigiDart,
    Radiacode,
}

#[derive(Subcommand, Debug)]
pub(super) enum ConnectTarget {
    /// Connect a mock device.
    Mock,
    /// Connect a network device (`detective_x`, `identifinder`, `digibase_e`).
    Network {
        addr: String,
        #[arg(value_enum, default_value_t = CliNetworkDeviceKind::DetectiveX)]
        kind: CliNetworkDeviceKind,
        /// Subscribe to embedded detector GPS when supported (Detective X).
        #[arg(long)]
        use_gps: bool,
    },
    /// Connect an RS-232 serial detector (e.g. ORTEC digiDART).
    Serial {
        /// Serial baud rate (default: 38400).
        #[arg(long, default_value_t = luracs_clients::devices::digidart::DEFAULT_SERIAL_BAUD_RATE)]
        baud: u32,
        #[arg(index = 2, value_enum, default_value_t = CliSerialDeviceKind::DigiDart)]
        kind: CliSerialDeviceKind,
        /// Serial port path (e.g. `/dev/ttyUSB0` or `COM3`).
        #[arg(index = 1)]
        port: String,
    },
    /// Connect a USB device (`auto`, `radiacode`, `digibase`, `digibase_rh`, `digidart`, `detective_x`).
    Usb {
        #[arg(value_enum, default_value_t = CliUsbDeviceKind::Auto)]
        kind: CliUsbDeviceKind,
        /// USB Product ID in hex (`0x003f`) or decimal (0 auto-probes known PIDs for the kind).
        #[arg(long, value_parser = parse_u16_hex_or_dec)]
        pid: Option<u16>,
        /// Optional USB serial string.
        #[arg(long)]
        serial: Option<String>,
        /// Subscribe to embedded detector GPS when supported (Detective X).
        #[arg(long)]
        use_gps: bool,
        /// USB Vendor ID in hex (`0x0a2d`) or decimal (inferred from kind when omitted).
        #[arg(long, value_parser = parse_u16_hex_or_dec)]
        vid: Option<u16>,
    },
}

#[derive(Parser, Debug)]
#[command(
    name = "",
    no_binary_name = true,
    disable_version_flag = true,
    about = "LuRaCs interactive console"
)]
pub(super) struct ConsoleCli {
    #[command(subcommand)]
    pub(super) command: ConsoleCmd,
}

#[derive(Subcommand, Debug)]
pub(super) enum ConsoleCmd {
    /// Estimate and attach a non-parametric continuum baseline (`SNIP` or `arPLS`) to a spectrum.
    Baseline {
        /// Clear any attached background instead of estimating a continuum.
        #[arg(long)]
        clear: bool,
        /// Continuum estimation method (`snip` or `arpls`).
        #[arg(long, default_value = "snip")]
        method: String,
        /// Target spectrum name.
        spectrum: String,
        /// Optional `SNIP` clipping half-window in channels.
        #[arg(long)]
        window: Option<usize>,
    },
    /// Clear console output.
    Clear,
    /// List canonical `LuRaCs` commands (optionally filtered by category or substring).
    Commands {
        /// Optional category name (e.g. file, detector, panel) or substring filter.
        filter: Option<String>,
    },
    /// Scan, connect, or disconnect devices.
    #[command(visible_alias = "detector")]
    Device {
        #[command(subcommand)]
        action: DeviceCmd,
    },
    /// Shorthand for `list devices`.
    Devices,
    /// Execute commands from a script file.
    Exec { script_path: String },
    /// Close the application.
    #[command(visible_aliases = ["quit", "shutdown"])]
    Exit,
    /// Connect or disconnect GPS.
    Gps {
        #[command(subcommand)]
        action: GpsCmd,
    },
    /// Refresh the file index.
    Index {
        #[arg(default_value = "all")]
        scope: String,
    },
    /// List connected devices, spectra, ROIs, or spectrograms.
    List {
        #[command(subcommand)]
        target: ListTarget,
    },
    /// Plot one or all spectra in the terminal (headless mode only).
    Plot {
        /// Plot counts per second (counts / `live_time`).
        #[arg(long)]
        cps: bool,
        /// Maximum X-axis value (Emin <= x <= Emax).
        #[arg(long = "Emax", alias = "emax")]
        emax: Option<f64>,
        /// Minimum X-axis value (Emin <= x <= Emax).
        #[arg(long = "Emin", alias = "emin")]
        emin: Option<f64>,
        /// Use logarithmic Y scale (log10).
        #[arg(long)]
        log: bool,
        /// Spectrum name, or "all" to plot all loaded spectra.
        #[arg(default_value = "all")]
        target: String,
    },
    /// Reset spectra on all devices.
    Reset,
    /// Manage Regions of Interest (ROIs).
    Roi {
        #[command(subcommand)]
        action: RoiCmd,
    },
    /// Shorthand for `list rois`.
    Rois,
    /// Shorthand for `list spectra`.
    Spectra,
    /// Start, pause, resume, or close spectrograms.
    Spectrogram {
        #[command(subcommand)]
        action: SpectrogramCmd,
    },
    /// Start acquisition on all devices.
    Start,
    /// Stop acquisition on all devices.
    Stop,
    /// Switch the UI theme.
    Theme { name: String },
}

#[derive(Subcommand, Debug)]
pub(super) enum DeviceCmd {
    /// Connect a device.
    Connect {
        #[command(subcommand)]
        target: ConnectTarget,
    },
    /// Disconnect a device by name.
    Disconnect {
        name: String,
        #[arg(long)]
        remove_spectrum: bool,
    },
    /// Scan for hardware devices.
    Scan {
        #[command(subcommand)]
        target: ScanTarget,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum GpsCmd {
    /// Disconnect GPS.
    Disconnect,
    /// Connect a mock GPS source.
    Mock,
    /// Connect a serial GPS source.
    Serial {
        #[arg(index = 2, default_value_t = 9600)]
        baud: u32,
        #[arg(index = 1)]
        port: String,
    },
}

#[derive(Subcommand, Debug)]
pub(super) enum ListTarget {
    #[command(alias = "detectors")]
    Devices,
    Rois,
    Spectra,
    Spectrograms,
}

#[derive(Subcommand, Debug)]
pub(super) enum RoiCmd {
    /// Add and fit a new ROI.
    Add {
        #[arg(long)]
        alias: Option<String>,
        /// Peak fit model (`gaussian`, `skewed`, `voigt`, `crystalball`, `hypermet`, `none`).
        #[arg(long)]
        fit: Option<String>,
        #[arg(index = 2)]
        hi: f64,
        #[arg(index = 1)]
        lo: f64,
    },
    /// Clear all ROIs.
    Clear,
    /// Enable or disable ROI CPS mode.
    Cps {
        #[arg(value_enum)]
        state: ToggleState,
    },
    /// Fit an ROI by tag.
    Fit { tag: String },
    /// Remove an ROI by tag.
    Remove { tag: String },
}

#[derive(Subcommand, Debug)]
pub(super) enum ScanTarget {
    /// Scan OS serial ports.
    Serial,
    /// Scan USB for connected devices.
    Usb,
}

#[derive(Subcommand, Debug)]
pub(super) enum SpectrogramCmd {
    /// Close a spectrogram recording.
    Close { db_name: String },
    /// Pause a spectrogram recording.
    Pause { db_name: String },
    /// Resume a spectrogram recording.
    Resume { db_name: String },
    /// Start a spectrogram recording.
    Start {
        #[arg(index = 4, default_value_t = 1)]
        channel_truncation: usize,
        #[arg(index = 1)]
        db_name: String,
        #[arg(index = 2)]
        device: String,
        #[arg(index = 3, default_value_t = 1.0)]
        interval_s: f64,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub(super) enum ToggleState {
    #[value(alias = "false", alias = "0")]
    Off,
    #[value(alias = "true", alias = "1")]
    On,
}

impl ConsoleCmd {
    pub(super) fn check_context(&self, ctx: ScriptContext) -> Result<(), String> {
        match ctx {
            ScriptContext::GuiConsole => {
                if let Some(reason) = self.headless_only_reason() {
                    return Err(format!(
                        "Command is not available in the GUI console (headless only: {reason})."
                    ));
                }
            }
            ScriptContext::Headless => {
                if let Some(reason) = self.gui_only_reason() {
                    return Err(format!(
                        "Command is not available in headless mode (GUI only: {reason})."
                    ));
                }
            }
        }
        Ok(())
    }

    /// Returns `Some(reason)` if this command may only run in [`ScriptContext::GuiConsole`].
    const fn gui_only_reason(&self) -> Option<&'static str> {
        match self {
            Self::Theme { .. } => Some("themes are only supported in the GUI"),
            Self::Baseline { .. }
            | Self::Clear
            | Self::Commands { .. }
            | Self::Device { .. }
            | Self::Devices
            | Self::Exec { .. }
            | Self::Exit
            | Self::Gps { .. }
            | Self::Index { .. }
            | Self::List { .. }
            | Self::Plot { .. }
            | Self::Reset
            | Self::Roi { .. }
            | Self::Rois
            | Self::Spectra
            | Self::Spectrogram { .. }
            | Self::Start
            | Self::Stop => None,
        }
    }

    /// Returns `Some(reason)` if this command may only run in [`ScriptContext::Headless`].
    const fn headless_only_reason(&self) -> Option<&'static str> {
        match self {
            Self::Plot { .. } => Some("terminal plots are only supported in headless mode"),
            Self::Baseline { .. }
            | Self::Clear
            | Self::Commands { .. }
            | Self::Device { .. }
            | Self::Devices
            | Self::Exec { .. }
            | Self::Exit
            | Self::Gps { .. }
            | Self::Index { .. }
            | Self::List { .. }
            | Self::Reset
            | Self::Roi { .. }
            | Self::Rois
            | Self::Spectra
            | Self::Spectrogram { .. }
            | Self::Start
            | Self::Stop
            | Self::Theme { .. } => None,
        }
    }
}

fn parse_u16_hex_or_dec(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .map_or_else(
            || {
                trimmed
                    .parse::<u16>()
                    .map_err(|err| format!("invalid u16 {raw:?}: {err}"))
            },
            |hex| {
                u16::from_str_radix(hex, 16)
                    .map_err(|err| format!("invalid hex u16 {raw:?}: {err}"))
            },
        )
}
