//! Typed CLI script engine shared by headless mode and the GUI console.
//!
//! Uses `shlex` for shell-like tokenization and `clap` derive subcommands for
//! declarative command, flag, and `help` parsing. Reads state strictly through
//! a shared [`AppCore`] reference and emits imperative [`AppCommand`]s instead
//! of mutating managers directly.

use std::path::Path;

use clap::{CommandFactory as _, Parser, Subcommand, ValueEnum};
use luracs_clients::{ConnectionType, DeviceAddress, DeviceKind};
use luracs_core::command_registry::{CommandCategory, CommandRegistry};
use luracs_core::settings::SharedSettingsExt as _;
use luracs_core::{AppCommand, AppCore, NewRoi};
use rgb::RGB8;
use textplots::{Chart, ColorPlot as _, Shape};

// INVARIANT: Caps nested `exec` script recursion to prevent stack overflow
// and infinite self-inclusion loops.
const MAX_EXEC_DEPTH: usize = 8;

#[derive(ValueEnum, Clone, Copy, Debug)]
enum CliNetworkDeviceKind {
    #[value(name = "detective_x", alias = "detective-x", alias = "detectivex")]
    DetectiveX,
    #[value(name = "digibase_e", alias = "digibase-e", alias = "digibasee")]
    DigiBaseE,
    #[value(name = "identifinder", alias = "identifinder400")]
    Identifinder,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum CliSerialDeviceKind {
    #[value(name = "digidart")]
    DigiDart,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum CliUsbDeviceKind {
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

/// Snapshot of runtime [`AppCore`] identifiers used for tab completion.
#[derive(Debug, Default, Clone)]
pub struct CompletionSnapshot {
    /// Connected detector names.
    pub devices: Vec<String>,
    /// Defined region-of-interest (ROI) tags, sorted lexicographically.
    pub rois: Vec<String>,
    /// Loaded spectrum names, sorted lexicographically.
    pub spectra: Vec<String>,
    /// Open spectrogram database names, sorted lexicographically.
    pub spectrograms: Vec<String>,
    /// Registered UI theme names (empty when no theme manager is attached).
    pub themes: Vec<String>,
}

#[derive(Subcommand, Debug)]
enum ConnectTarget {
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
struct ConsoleCli {
    #[command(subcommand)]
    command: ConsoleCmd,
}

#[derive(Subcommand, Debug)]
enum ConsoleCmd {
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
enum DeviceCmd {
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
enum GpsCmd {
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
enum ListTarget {
    #[command(alias = "detectors")]
    Devices,
    Rois,
    Spectra,
    Spectrograms,
}

type PlotSeries = (String, Vec<(f32, f32)>, u64, RGB8);

#[derive(Subcommand, Debug)]
enum RoiCmd {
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
enum ScanTarget {
    /// Scan OS serial ports.
    Serial,
    /// Scan USB for connected devices.
    Usb,
}

/// Execution environment for [`ScriptEngine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScriptContext {
    /// Embedded console tab inside the `egui` frontend (`luracs-egui`).
    GuiConsole,
    /// Interactive or scripted headless CLI (`luracs-headless`).
    #[default]
    Headless,
}

/// Typed CLI DSL and script-file evaluator for `LuRaCs`.
///
/// # Examples
///
/// ```
/// use luracs_headless::{CompletionSnapshot, ScriptContext, ScriptEngine};
///
/// let engine = ScriptEngine::headless();
/// assert_eq!(engine.context(), ScriptContext::Headless);
///
/// let snapshot = CompletionSnapshot {
///     devices: vec!["MockDet".into()],
///     ..Default::default()
/// };
/// assert_eq!(
///     engine.complete_with("device disconnect M", &snapshot),
///     vec!["device disconnect MockDet"]
/// );
/// ```
#[derive(Debug, Default, Clone, Copy)]
pub struct ScriptEngine {
    context: ScriptContext,
}

/// Result of evaluating one command line or script file.
#[derive(Debug, Default)]
pub struct ScriptOutput {
    /// Whether the host frontend should clear the terminal or console buffer.
    pub clear_requested: bool,
    /// Imperative core commands to be dispatched by the host frontend.
    pub commands: Vec<AppCommand>,
    /// Whether the host frontend should initiate application shutdown.
    pub exit_requested: bool,
    /// Human-readable output lines produced by the command (including help or error messages).
    pub lines: Vec<String>,
}

#[derive(Subcommand, Debug)]
enum SpectrogramCmd {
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
enum ToggleState {
    #[value(alias = "false", alias = "0")]
    Off,
    #[value(alias = "true", alias = "1")]
    On,
}

impl CompletionSnapshot {
    /// Captures current completion candidates from [`AppCore`].
    #[must_use]
    pub fn from_core(core: &AppCore) -> Self {
        let mut spectra: Vec<String> = core
            .spectrum_manager()
            .spectrum_registry
            .keys()
            .cloned()
            .collect();
        spectra.sort();

        let mut rois: Vec<String> = core.roi_manager().registry().keys().cloned().collect();
        rois.sort();

        let mut spectrograms: Vec<String> = core
            .spectrogram_manager()
            .spectrogram_registry
            .iter()
            .cloned()
            .collect();
        spectrograms.sort();

        let themes = core.theme_manager().map_or_else(Vec::new, |tm| {
            tm.registry().names().map(str::to_owned).collect()
        });

        Self {
            devices: core.run_manager().list_devices(),
            rois,
            spectra,
            spectrograms,
            themes,
        }
    }
}

impl ConsoleCmd {
    fn check_context(&self, ctx: ScriptContext) -> Result<(), String> {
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

impl ScriptEngine {
    fn collect_subcommand_candidates(
        cmd: &clap::Command,
        positional_idx: usize,
        partial: &str,
        path: &[&str],
        snapshot: &CompletionSnapshot,
    ) -> Vec<String> {
        let mut candidates: Vec<String> = Vec::new();

        if positional_idx == 0 {
            for sub in cmd.get_subcommands() {
                if !sub.is_hide_set() {
                    candidates.push(sub.get_name().to_owned());
                    for alias in sub.get_visible_aliases() {
                        candidates.push(alias.to_owned());
                    }
                }
            }
            if cmd.get_subcommands().any(|sub| !sub.is_hide_set())
                && !cmd.is_disable_help_subcommand_set()
            {
                candidates.push("help".to_owned());
            }
        }

        if partial.starts_with('-') {
            for arg in cmd.get_arguments() {
                if let Some(long) = arg.get_long() {
                    candidates.push(format!("--{long}"));
                }
            }
        }

        candidates.extend(dynamic_candidates(path, positional_idx, snapshot));
        candidates
    }

    /// Returns matching command, subcommand, flag, or runtime argument completions for `prefix`.
    #[must_use]
    pub fn complete(&self, prefix: &str, core: &AppCore) -> Vec<String> {
        self.complete_with(prefix, &CompletionSnapshot::from_core(core))
    }

    /// Returns matching completions for `prefix` using a pre-captured [`CompletionSnapshot`].
    ///
    /// # Examples
    ///
    /// ```
    /// use luracs_headless::{CompletionSnapshot, ScriptEngine};
    ///
    /// let engine = ScriptEngine::new();
    /// let snapshot = CompletionSnapshot {
    ///     rois: vec!["ROI_0".into(), "ROI_1".into()],
    ///     ..Default::default()
    /// };
    ///
    /// assert!(engine.complete_with("sp", &snapshot).contains(&"spectra".into()));
    /// assert_eq!(
    ///     engine.complete_with("roi fit ROI_0", &snapshot),
    ///     vec!["roi fit ROI_0"]
    /// );
    /// ```
    #[must_use]
    pub fn complete_with(&self, prefix: &str, snapshot: &CompletionSnapshot) -> Vec<String> {
        let trimmed = prefix.trim_start();
        let has_trailing_space = prefix.ends_with(' ');
        let Ok(tokens) = tokenize(trimmed) else {
            return Vec::new();
        };

        let (partial, completed_tokens) = if has_trailing_space {
            ("", tokens.as_slice())
        } else {
            tokens
                .split_last()
                .map_or(("", &[][..]), |(last, rest)| (last.as_str(), rest))
        };

        let root = ConsoleCli::command();
        let mut cmd = &root;
        let mut path: Vec<&str> = Vec::new();
        let mut positional_idx = 0_usize;

        for tok in completed_tokens {
            if let Some(sub) = find_subcommand(cmd, tok) {
                cmd = sub;
                path.push(cmd.get_name());
                positional_idx = 0;
            } else if !tok.starts_with('-') {
                positional_idx = positional_idx.saturating_add(1);
            }
        }

        let candidates =
            Self::collect_subcommand_candidates(cmd, positional_idx, partial, &path, snapshot);
        let prefix_base = Self::compute_prefix_base(trimmed, has_trailing_space);

        candidates
            .into_iter()
            .filter(|cand| cand.starts_with(partial))
            .map(|cand| format!("{prefix_base}{cand}"))
            .collect()
    }

    fn compute_prefix_base(trimmed: &str, has_trailing_space: bool) -> String {
        if has_trailing_space {
            trimmed.to_owned()
        } else if let Some((pos, ch)) = trimmed.char_indices().rfind(|&(_, ch)| ch.is_whitespace())
        {
            trimmed
                .get(..pos.saturating_add(ch.len_utf8()))
                .unwrap_or(trimmed)
                .to_owned()
        } else {
            String::new()
        }
    }

    /// Returns the [`ScriptContext`] this engine evaluates under.
    #[must_use]
    pub const fn context(&self) -> ScriptContext {
        self.context
    }

    fn dispatch_baseline(
        spectrum: &str,
        method: &str,
        window: Option<usize>,
        clear: bool,
        out: &mut ScriptOutput,
    ) {
        if clear {
            out.commands.push(AppCommand::ClearSpectrumBackground {
                name: spectrum.to_owned(),
            });
            out.line(format!("Cleared background for '{spectrum}'."));
            return;
        }
        match method.parse::<luracs_core::ContinuumMethod>() {
            Ok(parsed_method) => {
                out.commands.push(AppCommand::EstimateContinuumBackground {
                    target_spectrum: spectrum.to_owned(),
                    method: parsed_method,
                    config: luracs_core::ContinuumBaselineConfig {
                        max_half_window: window,
                        ..Default::default()
                    },
                });
                out.line(format!(
                    "Queued {parsed_method} continuum baseline for '{spectrum}'."
                ));
            }
            Err(_) => {
                out.line(format!(
                    "Unknown baseline method '{method}' (expected 'snip' or 'arpls')."
                ));
            }
        }
    }

    fn dispatch_command(
        self,
        command: ConsoleCmd,
        core: &AppCore,
        depth: usize,
        out: &mut ScriptOutput,
    ) {
        match command {
            ConsoleCmd::Clear => out.clear_requested = true,
            ConsoleCmd::Exit => {
                out.line("Shutting down…");
                out.exit_requested = true;
            }
            ConsoleCmd::Start => {
                out.commands.push(AppCommand::StartAcquisitionAll);
                out.line("Started acquisition on all devices.");
            }
            ConsoleCmd::Stop => {
                out.commands.push(AppCommand::StopAcquisitionAll);
                out.line("Stopped acquisition on all devices.");
            }
            ConsoleCmd::Reset => {
                out.commands.push(AppCommand::ResetAllSpectra);
                out.line("Reset spectra on all devices.");
            }
            ConsoleCmd::Devices => list_devices(core, out),
            ConsoleCmd::Spectra => list_spectra(core, out),
            ConsoleCmd::Rois => list_rois(core, out),
            ConsoleCmd::List { target } => match target {
                ListTarget::Devices => list_devices(core, out),
                ListTarget::Spectra => list_spectra(core, out),
                ListTarget::Rois => list_rois(core, out),
                ListTarget::Spectrograms => list_spectrograms(core, out),
            },
            ConsoleCmd::Roi { action } => handle_roi(action, out),
            ConsoleCmd::Device { action } => handle_device(action, out),
            ConsoleCmd::Gps { action } => handle_gps(action, out),
            ConsoleCmd::Spectrogram { action } => handle_spectrogram(action, out),
            ConsoleCmd::Index { scope } => {
                if scope == "all" {
                    out.commands.push(AppCommand::RunFileIndex);
                    out.line("Triggered file index refresh.");
                } else {
                    out.line("Usage: index [all]");
                }
            }
            ConsoleCmd::Theme { name } => {
                out.commands
                    .push(AppCommand::SetTheme { name: name.clone() });
                out.line(format!("Requested theme '{name}'."));
            }
            ConsoleCmd::Plot {
                target,
                emin,
                emax,
                log,
                cps,
            } => handle_plot(&target, emin, emax, log, cps, core, out),
            ConsoleCmd::Commands { filter } => list_commands(filter.as_deref(), out),
            ConsoleCmd::Baseline {
                spectrum,
                method,
                window,
                clear,
            } => Self::dispatch_baseline(&spectrum, &method, window, clear, out),
            ConsoleCmd::Exec { script_path } => {
                self.handle_exec(&script_path, core, depth, out);
            }
        }
    }

    /// Evaluates a single input line against [`AppCore`] without mutating it directly.
    pub fn eval(&self, line: &str, core: &AppCore) -> ScriptOutput {
        self.eval_with_depth(line, core, 0)
    }

    fn eval_with_depth(self, line: &str, core: &AppCore, depth: usize) -> ScriptOutput {
        let mut out = ScriptOutput::default();
        let tokens = match tokenize(line) {
            Ok(tokens) => tokens,
            Err(err) => {
                out.line(format!("Parse error: {err}"));
                return out;
            }
        };
        if tokens.is_empty() {
            return out;
        }

        let cli = match ConsoleCli::try_parse_from(&tokens) {
            Ok(cli) => cli,
            Err(err) => {
                let text = err.render().to_string();
                out.push_multiline(&text);
                return out;
            }
        };

        if let Err(msg) = cli.command.check_context(self.context) {
            tracing::debug!(context = ?self.context, "Script command rejected for context");
            out.line(msg);
            return out;
        }

        tracing::debug!(command = ?cli.command, context = ?self.context, "Executing script command");
        self.dispatch_command(cli.command, core, depth, &mut out);
        out
    }

    /// Creates a [`ScriptEngine`] for the embedded GUI console tab.
    #[must_use]
    pub const fn gui_console() -> Self {
        Self::with_context(ScriptContext::GuiConsole)
    }

    fn handle_exec(self, raw_path: &str, core: &AppCore, depth: usize, out: &mut ScriptOutput) {
        if depth >= MAX_EXEC_DEPTH {
            tracing::warn!(path = %raw_path, depth, "Script exec exceeded max recursion depth");
            out.line(format!(
                "exec: max recursion depth ({MAX_EXEC_DEPTH}) exceeded"
            ));
            return;
        }

        let Some((resolved, content)) = Self::load_exec_script(raw_path, core, out) else {
            return;
        };

        tracing::info!(path = %resolved.display(), depth, "Executing script file");

        out.line(format!("Executing {}…", resolved.display()));
        let next_depth = depth.saturating_add(1);
        for (idx, line) in content.lines().enumerate() {
            let step = self.eval_with_depth(line, core, next_depth);
            let line_no = idx.saturating_add(1);
            for step_line in step.lines {
                out.line(format!("  [{}:{line_no}] {step_line}", resolved.display()));
            }
            out.commands.extend(step.commands);
            out.clear_requested |= step.clear_requested;
            out.exit_requested |= step.exit_requested;
            if out.exit_requested {
                break;
            }
        }
    }

    /// Creates a [`ScriptEngine`] for headless CLI execution.
    #[must_use]
    pub const fn headless() -> Self {
        Self::with_context(ScriptContext::Headless)
    }

    fn load_exec_script(
        raw_path: &str,
        core: &AppCore,
        out: &mut ScriptOutput,
    ) -> Option<(std::path::PathBuf, String)> {
        let candidate = Path::new(raw_path);
        let resolved = if candidate.is_file() {
            candidate.to_path_buf()
        } else {
            let appdata_path = core.settings.read_settings().paths.appdata.join(candidate);
            if appdata_path.is_file() {
                appdata_path
            } else {
                tracing::warn!(path = %raw_path, "Script file not found");
                out.line(format!("exec: file not found: {raw_path}"));
                return None;
            }
        };

        match std::fs::read_to_string(&resolved) {
            Ok(content) => Some((resolved, content)),
            Err(err) => {
                tracing::warn!(path = %resolved.display(), error = %err, "Failed to read script file");
                out.line(format!(
                    "exec: failed to read {}: {err}",
                    resolved.display()
                ));
                None
            }
        }
    }

    /// Creates a [`ScriptEngine`] defaulting to [`ScriptContext::Headless`].
    #[must_use]
    pub const fn new() -> Self {
        Self::with_context(ScriptContext::Headless)
    }

    /// Creates a [`ScriptEngine`] bound to a specific [`ScriptContext`].
    #[must_use]
    pub const fn with_context(context: ScriptContext) -> Self {
        Self { context }
    }
}

impl ScriptOutput {
    fn line(&mut self, msg: impl Into<String>) {
        self.lines.push(msg.into());
    }

    fn push_multiline(&mut self, text: &str) {
        for line in text.trim_end_matches('\n').lines() {
            self.lines.push(line.to_owned());
        }
    }
}

fn build_plot_series(
    names: Vec<String>,
    core: &AppCore,
    emin: Option<f64>,
    emax: Option<f64>,
    log_scale: bool,
    cps: bool,
) -> Vec<PlotSeries> {
    let registry = &core.spectrum_manager().spectrum_registry;
    let mut series: Vec<PlotSeries> = Vec::new();
    for spec_name in names {
        let Some(spectrum) = registry.get(&spec_name) else {
            continue;
        };
        let Some(data) = spectrum.foreground.as_ref() else {
            continue;
        };

        let len = spectrum.x_axis.len().min(data.y_axis.len());
        let divisor = if cps && data.live_time > 0.0_f64 {
            data.live_time
        } else {
            1.0_f64
        };

        let points: Vec<(f32, f32)> = spectrum
            .x_axis
            .iter()
            .zip(data.y_axis.iter())
            .take(len)
            .filter(|&(&x, _)| emin.is_none_or(|lo| x >= lo) && emax.is_none_or(|hi| x <= hi))
            .map(|(&x, &y)| {
                let scaled = y / divisor;
                let y_val = if log_scale {
                    // NOTE: Shifts counts by +1 before log10 so zero-count bins
                    // map to 0.0 instead of -inf.
                    (scaled.max(0.0_f64) + 1.0_f64).log10()
                } else {
                    scaled
                };
                (f64_to_f32(x), f64_to_f32(y_val))
            })
            .collect();

        if !points.is_empty() {
            let fg = spectrum.color_foreground;
            let color = RGB8::new(fg.red, fg.green, fg.blue);
            series.push((spec_name, points, data.total_counts, color));
        }
    }
    series
}

fn collect_plot_names(target: &str, core: &AppCore, out: &mut ScriptOutput) -> Option<Vec<String>> {
    let registry = &core.spectrum_manager().spectrum_registry;
    if target == "all" {
        let mut keys: Vec<String> = registry.keys().cloned().collect();
        keys.sort();
        if keys.is_empty() {
            out.line("(no spectra loaded)");
            return None;
        }
        Some(keys)
    } else if registry.contains_key(target) {
        Some(vec![target.to_owned()])
    } else {
        out.line(format!("Spectrum '{target}' not found."));
        None
    }
}

fn dynamic_candidates(
    path: &[&str],
    positional_idx: usize,
    snapshot: &CompletionSnapshot,
) -> Vec<String> {
    match (path, positional_idx) {
        (["help"], 0) => ConsoleCli::command()
            .get_subcommands()
            .filter(|sub| !sub.is_hide_set())
            .map(|sub| sub.get_name().to_owned())
            .collect(),
        (["roi", "remove" | "fit"], 0) => snapshot.rois.clone(),
        (["roi", "cps"], 0) => vec!["on".into(), "off".into()],
        (["device", "disconnect"], 0) | (["spectrogram", "start"], 1) => snapshot.devices.clone(),
        (["device", "connect", "network"], 1) => {
            vec![
                "detective_x".into(),
                "identifinder".into(),
                "digibase_e".into(),
            ]
        }
        (["device", "connect", "usb"], 0) => vec![
            "auto".into(),
            "radiacode".into(),
            "digibase".into(),
            "digibase_rh".into(),
            "digidart".into(),
            "detective_x".into(),
        ],
        (["device", "connect", "serial"], 1) => vec!["digidart".into()],
        (["spectrogram", "pause" | "resume" | "close"], 0) => snapshot.spectrograms.clone(),
        (["index"], 0) => vec!["all".into()],
        (["theme"], 0) => snapshot.themes.clone(),
        (["commands"], 0) => {
            let mut opts: Vec<String> = CommandCategory::ALL
                .iter()
                .map(|cat| cat.slug().to_owned())
                .collect();
            opts.extend(CommandRegistry::all().iter().map(|spec| spec.id.to_owned()));
            opts
        }
        (["plot"], 0) => {
            let mut opts = vec!["all".to_owned()];
            opts.extend(snapshot.spectra.iter().cloned());
            opts
        }
        (["baseline"], 0) => snapshot.spectra.clone(),
        _ => Vec::new(),
    }
}

fn f64_to_f32(val: f64) -> f32 {
    if val == 0.0_f64 {
        return if val.is_sign_negative() {
            -0.0_f32
        } else {
            0.0_f32
        };
    }
    if val.is_nan() {
        return f32::NAN;
    }
    if val.is_infinite() {
        return if val.is_sign_negative() {
            f32::NEG_INFINITY
        } else {
            f32::INFINITY
        };
    }
    let bits = val.to_bits();
    let sign = u32::try_from((bits >> 63_u32) & 1_u64).unwrap_or(0) << 31_u32;
    let exp64 = i32::try_from((bits >> 52_u32) & 0x7FF_u64).unwrap_or(0_i32);
    if exp64 == 0_i32 {
        return f32::from_bits(sign);
    }
    let sig = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    let exp32 = exp64.saturating_sub(1023).saturating_add(127);
    if exp32 >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    if exp32 <= 0_i32 {
        return round_subnormal_f32(sign, sig, exp32);
    }
    let truncated = sig >> 29_u32;
    let round_bit = (sig >> 28_u32) & 1_u64;
    let sticky = (sig & 0x0FFF_FFFF_u64) != 0;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (truncated & 1_u64) != 0));
    let rounded = truncated.saturating_add(inc);
    let (final_exp, mant) = if rounded >= (1_u64 << 24_u32) {
        (exp32.saturating_add(1), 0_u32)
    } else {
        (exp32, u32::try_from(rounded & 0x007F_FFFF_u64).unwrap_or(0))
    };
    if final_exp >= 255_i32 {
        return f32::from_bits(sign | 0x7F80_0000_u32);
    }
    let exp_bits = u32::try_from(final_exp).unwrap_or(0) << 23_u32;
    f32::from_bits(sign | exp_bits | mant)
}

fn find_subcommand<'cmd>(cmd: &'cmd clap::Command, token: &str) -> Option<&'cmd clap::Command> {
    cmd.get_subcommands()
        .find(|sub| sub.get_name() == token || sub.get_all_aliases().any(|alias| alias == token))
}

fn handle_device(action: DeviceCmd, out: &mut ScriptOutput) {
    match action {
        DeviceCmd::Scan { target } => handle_device_scan(&target, out),
        DeviceCmd::Connect { target } => handle_device_connect(target, out),
        DeviceCmd::Disconnect {
            name,
            remove_spectrum,
        } => {
            out.commands.push(AppCommand::DisconnectDevice {
                name: name.clone(),
                remove_spectrum,
            });
            out.line(format!("Disconnecting '{name}'…"));
        }
    }
}

fn handle_device_connect(target: ConnectTarget, out: &mut ScriptOutput) {
    match target {
        ConnectTarget::Mock => {
            out.commands.push(AppCommand::ConnectDevice {
                address: DeviceAddress::Other("None".into()),
                kind: DeviceKind::Mock,
                connection: ConnectionType::Ble,
                use_gps: false,
            });
            out.line("Connecting mock device…");
        }
        ConnectTarget::Network {
            addr,
            kind,
            use_gps,
        } => {
            let (device_kind, default_port, effective_gps) = match kind {
                CliNetworkDeviceKind::DetectiveX => (DeviceKind::DetectiveX, 80, use_gps),
                CliNetworkDeviceKind::Identifinder => (DeviceKind::Identifinder400, 80, false),
                CliNetworkDeviceKind::DigiBaseE => (
                    DeviceKind::DigiBase,
                    luracs_clients::devices::digibase::DEFAULT_ETHERNET_PORT,
                    false,
                ),
            };
            out.commands.push(AppCommand::ConnectDevice {
                address: DeviceAddress::from_network_str_with_default_port(&addr, default_port),
                kind: device_kind,
                connection: ConnectionType::Network,
                use_gps: effective_gps,
            });
            out.line(format!("Connecting network device at {addr}…"));
        }
        ConnectTarget::Usb {
            kind,
            vid,
            pid,
            serial,
            use_gps,
        } => {
            if let Some((device_kind, vendor_id, product_id, resolved_serial)) =
                resolve_usb_target(kind, vid, pid, serial)
            {
                let effective_gps = use_gps && device_kind == DeviceKind::DetectiveX;
                out.commands.push(AppCommand::ConnectDevice {
                    address: DeviceAddress::Usb {
                        vendor_id,
                        product_id,
                        serial: resolved_serial,
                    },
                    kind: device_kind.clone(),
                    connection: ConnectionType::Usb,
                    use_gps: effective_gps,
                });
                out.line(format!(
                    "Connecting USB {device_kind} ({vendor_id:04x}:{product_id:04x})…"
                ));
            } else {
                out.line(
                    "No supported USB detector found. Specify a kind (e.g. `device connect usb detective_x`) or `--vid` and `--pid`.",
                );
            }
        }
        ConnectTarget::Serial { baud, kind, port } => {
            let device_kind = match kind {
                CliSerialDeviceKind::DigiDart => DeviceKind::DigiDart,
            };
            out.commands.push(AppCommand::ConnectDevice {
                address: DeviceAddress::Serial {
                    port: port.clone(),
                    baud_rate: baud,
                },
                kind: device_kind,
                connection: ConnectionType::Serial,
                use_gps: false,
            });
            out.line(format!("Connecting serial detector on {port} @ {baud}…"));
        }
    }
}

fn handle_device_scan(target: &ScanTarget, out: &mut ScriptOutput) {
    match target {
        ScanTarget::Usb => {
            let found = luracs_clients::scan_usb_devices();
            if found.is_empty() {
                out.line("(no USB devices found)");
            } else {
                for dev in found {
                    out.line(format!(
                        "{:04x}:{:04x} {} (bus {}, addr {})",
                        dev.vendor_id, dev.product_id, dev.product, dev.bus_id, dev.device_address
                    ));
                }
            }
        }
        ScanTarget::Serial => match luracs_clients::serial_scan::try_scan_serial_ports() {
            Ok(ports) if ports.is_empty() => out.line("(no serial ports found)"),
            Ok(ports) => {
                for port in ports {
                    out.line(format!("{} ({})", port.port_name, port.description));
                }
            }
            Err(err) => out.line(format!("Serial scan failed: {err}")),
        },
    }
}

fn handle_gps(action: GpsCmd, out: &mut ScriptOutput) {
    match action {
        GpsCmd::Mock => {
            out.commands.push(AppCommand::ConnectMockGps);
            out.line("Connecting mock GPS…");
        }
        GpsCmd::Serial { baud, port } => {
            out.commands.push(AppCommand::ConnectSerialGps {
                port: port.clone(),
                baud_rate: baud,
            });
            out.line(format!("Connecting serial GPS on {port} @ {baud}…"));
        }
        GpsCmd::Disconnect => {
            out.commands.push(AppCommand::DisconnectGps);
            out.line("Disconnected GPS.");
        }
    }
}

fn handle_plot(
    target: &str,
    emin: Option<f64>,
    emax: Option<f64>,
    log_scale: bool,
    cps: bool,
    core: &AppCore,
    out: &mut ScriptOutput,
) {
    if let (Some(lo), Some(hi)) = (emin, emax)
        && lo >= hi
    {
        out.line(format!("Emin ({lo}) must be less than Emax ({hi})."));
        return;
    }

    let Some(names) = collect_plot_names(target, core, out) else {
        return;
    };

    let series = build_plot_series(names, core, emin, emax, log_scale, cps);
    if series.is_empty() {
        out.line("(no spectrum data in selected range)");
        return;
    }

    let (data_xmin, data_xmax) = series
        .iter()
        .flat_map(|(_, pts, _, _)| pts.iter())
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(x, _)| {
            (lo.min(x), hi.max(x))
        });
    let xmin = emin.map_or(data_xmin, f64_to_f32);
    let mut xmax = emax.map_or(data_xmax, f64_to_f32);
    // INVARIANT: `textplots::Chart` requires a strictly positive X span.
    if (xmax - xmin).abs() < f32::EPSILON {
        xmax = xmin + 1.0_f32;
    }

    let unit = if cps { "cps" } else { "counts" };
    let scale = if log_scale { "log10" } else { "linear" };
    let summary: Vec<String> = series
        .iter()
        .map(|(name, pts, total, color)| {
            format!(
                "\x1B[38;2;{};{};{}m{name}\x1B[0m ({} pts, {total} total)",
                color.r,
                color.g,
                color.b,
                pts.len()
            )
        })
        .collect();
    out.line(format!("[{unit}, {scale}] {}", summary.join(" | ")));

    let mut chart = Chart::new(120, 40, xmin, xmax);
    let shapes: Vec<(Shape<'_>, RGB8)> = series
        .iter()
        .map(|(_, pts, _, color)| (Shape::Lines(pts), *color))
        .collect();
    let chart = shapes.iter().fold(&mut chart, |chart_ref, (shape, color)| {
        chart_ref.linecolorplot(shape, *color)
    });
    chart.axis();
    chart.figures();
    let rendered = chart.to_string();
    out.push_multiline(&rendered);
}

fn handle_roi(action: RoiCmd, out: &mut ScriptOutput) {
    match action {
        RoiCmd::Add { alias, fit, hi, lo } => {
            let (lo, hi) = (lo.min(hi), lo.max(hi));
            let mut spec = NewRoi::new(lo, hi);
            spec.alias = alias;
            if let Some(raw_fit) = fit {
                let parsed = match raw_fit.trim().to_ascii_lowercase().as_str() {
                    "gaussian" | "gauss" => Some(luracs_core::FitType::Gaussian),
                    "skewed" | "skewedgaussian" | "bortel" => {
                        Some(luracs_core::FitType::SkewedGaussian)
                    }
                    "voigt" => Some(luracs_core::FitType::Voigt),
                    "crystalball" | "crystal_ball" | "cb" => {
                        Some(luracs_core::FitType::CrystalBall)
                    }
                    "hypermet" | "hpge" => Some(luracs_core::FitType::Hypermet),
                    "none" => Some(luracs_core::FitType::None),
                    other => {
                        out.line(format!("Unknown ROI fit model '{other}'."));
                        return;
                    }
                };
                if let Some(ft) = parsed {
                    spec.fit_type = ft;
                }
            }
            out.commands.push(AppCommand::AddAndFitRoi(Box::new(spec)));
            out.line(format!("Queued ROI [{lo}, {hi}]."));
        }
        RoiCmd::Remove { tag } => {
            out.commands
                .push(AppCommand::RemoveRoi { tag: tag.clone() });
            out.line(format!("Queued removal of ROI '{tag}'."));
        }
        RoiCmd::Clear => {
            out.commands.push(AppCommand::ClearAllRois);
            out.line("Cleared all ROIs.");
        }
        RoiCmd::Fit { tag } => {
            out.commands.push(AppCommand::FitRoi {
                tag: tag.clone(),
                update_all: true,
            });
            out.line(format!("Queued fit for ROI '{tag}'."));
        }
        RoiCmd::Cps { state } => {
            let enabled = matches!(state, ToggleState::On);
            out.commands.push(AppCommand::SetRoiCps(enabled));
            out.line(if enabled {
                "ROI CPS mode enabled."
            } else {
                "ROI CPS mode disabled."
            });
        }
    }
}

fn handle_spectrogram(action: SpectrogramCmd, out: &mut ScriptOutput) {
    match action {
        SpectrogramCmd::Start {
            channel_truncation,
            db_name,
            device,
            interval_s,
        } => {
            out.commands.push(AppCommand::StartSpectrogram {
                db_name: db_name.clone(),
                device: device.clone(),
                interval: interval_s,
                channel_truncation,
            });
            out.line(format!("Starting spectrogram '{db_name}' for '{device}'…"));
        }
        SpectrogramCmd::Pause { db_name } => {
            out.commands.push(AppCommand::SetSpectrogramPaused {
                name: db_name.clone(),
                paused: true,
            });
            out.line(format!("Paused spectrogram '{db_name}'."));
        }
        SpectrogramCmd::Resume { db_name } => {
            out.commands.push(AppCommand::SetSpectrogramPaused {
                name: db_name.clone(),
                paused: false,
            });
            out.line(format!("Resumed spectrogram '{db_name}'."));
        }
        SpectrogramCmd::Close { db_name } => {
            out.commands.push(AppCommand::CloseSpectrogram {
                name: db_name.clone(),
            });
            out.line(format!("Closed spectrogram '{db_name}'."));
        }
    }
}

fn list_commands(filter: Option<&str>, out: &mut ScriptOutput) {
    let matches: Vec<_> = filter
        .map(str::trim)
        .filter(|val| !val.is_empty())
        .map_or_else(
            || CommandRegistry::all().iter().collect(),
            |query| {
                CommandCategory::parse(query).map_or_else(
                    || {
                        let needle = query.to_ascii_lowercase();
                        CommandRegistry::all()
                            .iter()
                            .filter(|spec| {
                                spec.id.to_ascii_lowercase().contains(&needle)
                                    || spec.label.to_ascii_lowercase().contains(&needle)
                                    || spec.category.label().to_ascii_lowercase().contains(&needle)
                            })
                            .collect()
                    },
                    |cat| CommandRegistry::by_category(cat).collect(),
                )
            },
        );

    if matches.is_empty() {
        let query = filter.unwrap_or_default().trim();
        out.line(format!("(no matching commands for '{query}')"));
        return;
    }

    for spec in matches {
        let shortcut = spec
            .shortcut
            .map_or_else(String::new, |key| format!(" ({key})"));
        out.line(format!(
            "{:<30} [{:<11}] {}{}",
            spec.id,
            spec.category.label(),
            spec.label,
            shortcut
        ));
    }
}

fn list_devices(core: &AppCore, out: &mut ScriptOutput) {
    let devices = core.run_manager().list_devices();
    if devices.is_empty() {
        out.line("(no devices connected)");
    } else {
        out.line(devices.join(", "));
    }
}

fn list_rois(core: &AppCore, out: &mut ScriptOutput) {
    let mut tags: Vec<&String> = core.roi_manager().registry().keys().collect();
    tags.sort();
    if tags.is_empty() {
        out.line("(no ROIs defined)");
    } else {
        out.line(
            tags.into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}

fn list_spectra(core: &AppCore, out: &mut ScriptOutput) {
    let mut names: Vec<&String> = core.spectrum_manager().spectrum_registry.keys().collect();
    names.sort();
    if names.is_empty() {
        out.line("(no spectra loaded)");
    } else {
        out.line(
            names
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
}

fn list_spectrograms(core: &AppCore, out: &mut ScriptOutput) {
    let mut names: Vec<&String> = core
        .spectrogram_manager()
        .spectrogram_registry
        .iter()
        .collect();
    names.sort();
    if names.is_empty() {
        out.line("(no spectrograms open)");
    } else {
        out.line(
            names
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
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

fn resolve_usb_target(
    kind: CliUsbDeviceKind,
    vid: Option<u16>,
    pid: Option<u16>,
    serial: Option<String>,
) -> Option<(DeviceKind, u16, u16, Option<String>)> {
    match kind {
        CliUsbDeviceKind::Auto => {
            if let (Some(vendor_id), Some(product_id)) = (vid, pid) {
                luracs_clients::usb_scan::identify_usb_device(vendor_id, product_id, "")
                    .map(|dev_kind| (dev_kind, vendor_id, product_id, serial))
            } else {
                select_auto_usb_device(
                    luracs_clients::scan_usb_devices(),
                    vid,
                    pid,
                    serial.as_deref(),
                )
                .map(|(dev_kind, vendor_id, product_id, matched_serial)| {
                    (dev_kind, vendor_id, product_id, matched_serial.or(serial))
                })
            }
        }
        CliUsbDeviceKind::Radiacode => Some((
            DeviceKind::Radiacode,
            vid.unwrap_or(luracs_clients::devices::radiacode::VENDOR_ID),
            pid.unwrap_or(luracs_clients::devices::radiacode::PRODUCT_ID),
            serial,
        )),
        CliUsbDeviceKind::DigiBase => Some((
            DeviceKind::DigiBase,
            vid.unwrap_or(luracs_clients::devices::digibase::VENDOR_ID),
            pid.unwrap_or(luracs_clients::devices::digibase::PRODUCT_ID_STD),
            serial,
        )),
        CliUsbDeviceKind::DigiBaseRh => Some((
            DeviceKind::DigiBase,
            vid.unwrap_or(luracs_clients::devices::digibase::VENDOR_ID),
            pid.unwrap_or(luracs_clients::devices::digibase::PRODUCT_ID_RH),
            serial,
        )),
        CliUsbDeviceKind::DigiDart => Some((
            DeviceKind::DigiDart,
            vid.unwrap_or(luracs_clients::devices::digidart::VENDOR_ID),
            pid.unwrap_or(0),
            serial,
        )),
        CliUsbDeviceKind::DetectiveX => Some((
            DeviceKind::DetectiveX,
            vid.unwrap_or(luracs_clients::devices::detective_x::VENDOR_ID),
            pid.unwrap_or(0),
            serial,
        )),
    }
}

fn round_subnormal_f32(sign: u32, sig: u64, exp32: i32) -> f32 {
    let shift = u32::try_from(30_i32.saturating_sub(exp32)).unwrap_or(64);
    if shift >= 54 {
        return f32::from_bits(sign);
    }
    let shifted = sig >> shift;
    let round_bit = (sig >> shift.saturating_sub(1)) & 1_u64;
    let sticky_mask = (1_u64 << shift.saturating_sub(1)).saturating_sub(1);
    let sticky = (sig & sticky_mask) != 0;
    let inc = u64::from(round_bit == 1_u64 && (sticky || (shifted & 1_u64) != 0));
    let rounded = shifted.saturating_add(inc);
    let mant = u32::try_from(rounded).unwrap_or(0);
    f32::from_bits(sign | mant)
}

fn select_auto_usb_device(
    devices: impl IntoIterator<Item = luracs_clients::usb_scan::UsbDeviceInfo>,
    vid: Option<u16>,
    pid: Option<u16>,
    serial: Option<&str>,
) -> Option<(DeviceKind, u16, u16, Option<String>)> {
    let serial_filter = serial.map(str::trim).filter(|val| !val.is_empty());
    devices.into_iter().find_map(|dev| {
        let kind = dev.detected_kind?;
        if vid.is_some_and(|expected_vid| dev.vendor_id != expected_vid) {
            return None;
        }
        if pid.is_some_and(|expected_pid| dev.product_id != expected_pid) {
            return None;
        }
        if let Some(expected) = serial_filter {
            let actual = dev.serial.as_deref()?;
            if !actual.eq_ignore_ascii_case(expected) {
                return None;
            }
        }
        Some((kind, dev.vendor_id, dev.product_id, dev.serial))
    })
}

// NOTE: Follows POSIX shell rules — `#` starts a comment only when unquoted
// and preceded by whitespace (or start of line), preserving `#` inside tokens
// and quoted strings.
fn strip_unquoted_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_whitespace = true;
    let mut escaped = false;

    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            prev_whitespace = false;
            continue;
        }
        match quote {
            Some(delim) => {
                if ch == delim {
                    quote = None;
                } else if ch == '\\' && delim == '"' {
                    escaped = true;
                }
                prev_whitespace = false;
            }
            None => match ch {
                '#' if prev_whitespace => return line.get(..idx).unwrap_or(line),
                '\'' | '"' => {
                    quote = Some(ch);
                    prev_whitespace = false;
                }
                '\\' => {
                    escaped = true;
                    prev_whitespace = false;
                }
                ws if ws.is_whitespace() => prev_whitespace = true,
                _ => prev_whitespace = false,
            },
        }
    }
    line
}

/// Tokenizes a shell-like command line, supporting quotes, escapes, and `#` comments.
///
/// # Errors
///
/// Returns an error string if `line` contains an unclosed quote or a trailing
/// backslash.
///
/// # Examples
///
/// ```
/// use luracs_headless::script_engine::tokenize;
///
/// let tokens = tokenize(r#"roi add 10 20 --alias "Cs 137" # comment"#)?;
/// assert_eq!(tokens, vec!["roi", "add", "10", "20", "--alias", "Cs 137"]);
/// assert!(tokenize("# full comment")?.is_empty());
/// assert!(tokenize("roi add \"unclosed").is_err());
/// # Ok::<(), String>(())
/// ```
pub fn tokenize(line: &str) -> Result<Vec<String>, String> {
    let stripped = strip_unquoted_comment(line);
    shlex::split(stripped).ok_or_else(|| "unclosed quote or trailing backslash".to_owned())
}

#[cfg(test)]
mod tests {
    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(32))]
            #[test]
            fn prop_script_engine_eval_never_panics_on_arbitrary_input(
                line in "[a-zA-Z0-9_ .\"'-/]{0,60}"
            ) {
                let dir = std::env::temp_dir().join(format!("luracs_script_prop_{}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                let mut core = make_test_core_with_spectra(&dir, Vec::new());
                let engine = ScriptEngine::headless();
                drop(engine.eval(&line, &core));
                drop(engine.complete(&line, &core));
                core.shutdown();
            }
        }
    }

    use std::sync::Arc;

    use super::*;
    use luracs_clients::PollConfig;
    use luracs_core::logging::LogBuffer;
    use luracs_core::settings::{PathOverrides, Paths, Settings};
    use luracs_core::theme::ColorScheme;
    use luracs_core::{IoManager, RunManager, SpectrogramManager, SpectrumManager};

    #[test]
    fn commands_lists_canonical_registry_filters_and_completes() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_script_commands_{}",
            std::process::id()
        ));
        let mut core = make_test_core(&dir);
        let headless = ScriptEngine::headless();
        let gui = ScriptEngine::gui_console();

        let all_out = headless.eval("commands", &core);
        assert_eq!(all_out.lines.len(), CommandRegistry::all().len());
        assert!(
            all_out
                .lines
                .iter()
                .any(|line| line.contains("file.import"))
        );
        assert!(
            all_out
                .lines
                .iter()
                .any(|line| line.contains("detector.acquisition.start"))
        );
        assert!(
            all_out
                .lines
                .iter()
                .any(|line| line.contains("panel.calibration.focus"))
        );

        let gui_all = gui.eval("commands", &core);
        assert_eq!(gui_all.lines.len(), CommandRegistry::all().len());

        let det_out = headless.eval("commands detector", &core);
        assert_eq!(
            det_out.lines.len(),
            CommandRegistry::by_category(CommandCategory::Detector).count()
        );
        assert!(
            det_out
                .lines
                .iter()
                .any(|line| line.contains("detector.acquisition.start"))
        );
        assert!(
            !det_out
                .lines
                .iter()
                .any(|line| line.contains("file.import"))
        );

        let sub_out = headless.eval("commands calibration", &core);
        assert!(
            sub_out
                .lines
                .iter()
                .any(|line| line.contains("gamma.calibration.open"))
        );
        assert!(
            sub_out
                .lines
                .iter()
                .any(|line| line.contains("panel.calibration.focus"))
        );

        let empty_out = headless.eval("commands zzz_no_such_cmd", &core);
        assert_eq!(empty_out.lines.len(), 1);
        assert!(
            empty_out
                .lines
                .first()
                .unwrap()
                .contains("no matching commands")
        );

        assert!(
            headless
                .complete("com", &core)
                .contains(&"commands".to_owned())
        );
        let det_completions = headless.complete("commands det", &core);
        assert!(det_completions.contains(&"commands detector".to_owned()));
        assert!(det_completions.contains(&"commands detector.acquisition.start".to_owned()));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn f64_to_f32_handles_special_and_normal_values() {
        assert_eq!(f64_to_f32(0.0_f64).to_bits(), 0.0_f32.to_bits());
        assert_eq!(f64_to_f32(-0.0_f64).to_bits(), (-0.0_f32).to_bits());
        assert!(f64_to_f32(f64::NAN).is_nan());
        assert_eq!(f64_to_f32(f64::INFINITY), f32::INFINITY);
        assert_eq!(f64_to_f32(f64::NEG_INFINITY), f32::NEG_INFINITY);
        assert_eq!(f64_to_f32(1.5_f64).to_bits(), 1.5_f32.to_bits());
        assert_eq!(f64_to_f32(1.0e40_f64), f32::INFINITY);
        assert_eq!(f64_to_f32(1.0e-50_f64).to_bits(), 0.0_f32.to_bits());
        assert_eq!(f64_to_f32(1.0e-40_f64).to_bits(), 1.0e-40_f32.to_bits());
    }

    fn make_test_core(dir: &Path) -> AppCore {
        make_test_core_with_spectra(dir, Vec::new())
    }

    fn make_test_core_with_spectra(
        dir: &Path,
        spectra: Vec<(String, luracs_domain::Spectrum)>,
    ) -> AppCore {
        drop(std::fs::remove_dir_all(dir));
        std::fs::create_dir_all(dir).unwrap();
        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.join("cfg"))
                .appdata(dir.join("app"))
                .last_opened_dir(dir.to_path_buf()),
        )
        .unwrap();
        let settings = Arc::new(std::sync::RwLock::new(
            Settings::builder().paths(paths).build().unwrap(),
        ));
        let mut sm = SpectrumManager::new(
            ColorScheme::default(),
            dir.join("app").join("unique_instrument_library"),
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/nuclide_data"
            )),
        )
        .unwrap();
        for (name, spec) in spectra {
            sm.spectrum_registry.insert(name, spec);
        }
        let io = IoManager::from_settings(&settings.read_settings());
        let rm = RunManager::new(8, PollConfig::default()).unwrap();
        let sg = SpectrogramManager::new();
        AppCore::new(
            settings,
            rm,
            sm,
            luracs_core::RoiManager::new(),
            sg,
            io,
            None,
            Arc::new(LogBuffer::new(32)),
        )
    }

    #[test]
    fn plot_command_headless_and_gui_rejection() {
        use luracs_domain::{Spectrum, SpectrumData};
        use ndarray::Array1;

        let dir = std::env::temp_dir().join("luracs_test_script_plot");

        let mut spec = Spectrum::new(8, "TestSpec");
        let y = Array1::from_vec(vec![
            1.0_f64, 4.0_f64, 12.0_f64, 30.0_f64, 18.0_f64, 7.0_f64, 2.0_f64, 1.0_f64,
        ]);
        spec.foreground = Some(SpectrumData {
            y_axis: y,
            channels: 8,
            total_counts: 75,
            live_time: 10.0_f64,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        });

        let mut spec2 = Spectrum::new(8, "SecondSpec");
        let y2 = Array1::from_vec(vec![
            2.0_f64, 6.0_f64, 10.0_f64, 14.0_f64, 9.0_f64, 4.0_f64, 2.0_f64, 1.0_f64,
        ]);
        spec2.foreground = Some(SpectrumData {
            y_axis: y2,
            channels: 8,
            total_counts: 48,
            live_time: 5.0_f64,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        });
        let mut core = make_test_core_with_spectra(
            &dir,
            vec![("TestSpec".into(), spec), ("SecondSpec".into(), spec2)],
        );

        let headless = ScriptEngine::headless();
        let out = headless.eval("plot TestSpec --Emin 1 --Emax 6 --log --cps", &core);
        assert!(out.lines.len() > 2);
        let first_line = out.lines.first().unwrap();
        assert!(first_line.contains("TestSpec"));
        assert!(first_line.contains("cps, log10"));
        assert!(
            out.lines.iter().skip(1).any(|line| line
                .chars()
                .any(|ch| ('\u{2801}'..='\u{28FF}').contains(&ch))),
            "expected non-empty braille plot points, got:\n{}",
            out.lines.join("\n")
        );

        let all_out = headless.eval("plot all", &core);
        assert!(all_out.lines.len() > 2);
        let all_first = all_out.lines.first().unwrap();
        assert!(all_first.contains("SecondSpec"));
        assert!(all_first.contains("TestSpec"));

        let gui = ScriptEngine::gui_console();
        let gui_out = gui.eval("plot TestSpec", &core);
        assert!(gui_out.lines.first().unwrap().contains("headless only"));

        let completions = headless.complete("plot ", &core);
        assert!(completions.contains(&"plot all".into()));
        assert!(completions.contains(&"plot TestSpec".into()));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn script_context_constructors() {
        let headless = ScriptEngine::headless();
        assert_eq!(headless.context(), ScriptContext::Headless);

        let gui = ScriptEngine::gui_console();
        assert_eq!(gui.context(), ScriptContext::GuiConsole);

        let cmd = ConsoleCmd::Start;
        cmd.check_context(ScriptContext::Headless).unwrap();
        cmd.check_context(ScriptContext::GuiConsole).unwrap();
    }

    #[test]
    fn script_engine_help_and_lifecycle() {
        let dir = std::env::temp_dir().join("luracs_test_script_engine_help");
        let mut core = make_test_core(&dir);
        let engine = ScriptEngine::new();

        let help_out = engine.eval("help", &core);
        assert!(help_out.lines.iter().any(|line| line.contains("Commands:")));
        let roi_help = engine.eval("help roi", &core);
        assert!(roi_help.lines.iter().any(|line| line.contains("roi")));
        assert_ne!(
            engine.eval("unknown_cmd", &core).lines,
            Vec::<String>::new()
        );

        assert!(engine.eval("clear", &core).clear_requested);
        assert!(engine.eval("quit", &core).exit_requested);
        assert!(matches!(
            engine.eval("start", &core).commands.as_slice(),
            [AppCommand::StartAcquisitionAll]
        ));
        assert!(matches!(
            engine.eval("gps mock", &core).commands.as_slice(),
            [AppCommand::ConnectMockGps]
        ));
        assert!(engine.complete("sp", &core).contains(&"spectra".into()));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn script_engine_roi_dispatch() {
        let dir = std::env::temp_dir().join("luracs_test_script_engine_roi");
        let mut core = make_test_core(&dir);
        let engine = ScriptEngine::new();

        let roi_out = engine.eval("roi add 50 100 --alias PeakA", &core);
        assert!(matches!(
            roi_out.commands.as_slice(),
            [AppCommand::AddAndFitRoi(_)]
        ));
        core.step_with_commands(roi_out.commands);
        assert!(
            engine
                .eval("rois", &core)
                .lines
                .first()
                .unwrap()
                .contains("ROI_0")
        );

        // Autocomplete derived from clap Command + runtime core
        assert!(engine.complete("roi ", &core).contains(&"roi add".into()));
        assert_eq!(
            engine.complete("roi fit R", &core),
            vec!["roi fit ROI_0".to_owned()]
        );
        let hypermet_out = engine.eval("roi add 640 685 --fit hypermet", &core);
        assert!(matches!(
            hypermet_out.commands.as_slice(),
            [AppCommand::AddAndFitRoi(spec)] if spec.fit_type == luracs_core::FitType::Hypermet
        ));

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn script_engine_exec_handles_missing_file_and_recursion_limit() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_script_exec_edge_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();

        let mut core = make_test_core_with_spectra(&dir, Vec::new());
        let engine = ScriptEngine::headless();

        let missing = engine.eval("exec does_not_exist.lrc", &core);
        assert!(
            missing
                .lines
                .iter()
                .any(|line| line.contains("file not found"))
        );

        let loop_script = dir.join("loop.lrc");
        std::fs::write(&loop_script, format!("exec {}\n", loop_script.display())).unwrap();
        let looped = engine.eval(&format!("exec {}", loop_script.display()), &core);
        assert!(
            looped
                .lines
                .iter()
                .any(|line| line.contains("max recursion depth")),
            "expected recursion limit message, got: {:?}",
            looped.lines
        );

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn script_engine_ortec_device_connections_and_completions() {
        let dir = std::env::temp_dir().join("luracs_test_script_engine_ortec");
        let mut core = make_test_core(&dir);
        let engine = ScriptEngine::new();

        // New ORTEC transports: USB Detective X, Network digiBase-E, Serial digiDART
        let usb_det = engine.eval(
            "device connect usb detective_x --pid 0x003f --serial DX1",
            &core,
        );
        assert!(matches!(
            usb_det.commands.as_slice(),
            [AppCommand::ConnectDevice {
                address: DeviceAddress::Usb {
                    vendor_id: 0x0A2D,
                    product_id: 0x003F,
                    serial: Some(serial),
                },
                kind: DeviceKind::DetectiveX,
                connection: ConnectionType::Usb,
                use_gps: false,
            }] if serial == "DX1"
        ));

        let net_dbe = engine.eval(
            "device connect network 192.168.1.42:41598 digibase_e --use-gps",
            &core,
        );
        assert!(matches!(
            net_dbe.commands.as_slice(),
            [AppCommand::ConnectDevice {
                address: DeviceAddress::Network { host, port: 41598 },
                kind: DeviceKind::DigiBase,
                connection: ConnectionType::Network,
                use_gps: false,
            }] if host == "192.168.1.42"
        ));

        let ser_dart = engine.eval("device connect serial /dev/ttyUSB0", &core);
        assert!(matches!(
            ser_dart.commands.as_slice(),
            [AppCommand::ConnectDevice {
                address: DeviceAddress::Serial { port, baud_rate: 38_400 },
                kind: DeviceKind::DigiDart,
                connection: ConnectionType::Serial,
                use_gps: false,
            }] if port == "/dev/ttyUSB0"
        ));

        assert!(
            engine
                .complete("device connect network 10.0.0.1 d", &core)
                .contains(&"device connect network 10.0.0.1 digibase_e".into())
        );
        assert!(
            engine
                .complete("device connect usb d", &core)
                .contains(&"device connect usb detective_x".into())
        );
        assert!(
            engine
                .complete("device connect serial /dev/ttyUSB0 d", &core)
                .contains(&"device connect serial /dev/ttyUSB0 digidart".into())
        );

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn script_engine_theme_baseline_and_exec() {
        let dir = std::env::temp_dir().join("luracs_test_script_engine_exec");
        let mut core = make_test_core(&dir);
        let engine = ScriptEngine::new();

        assert!(matches!(
            engine
                .eval("spectrogram start sg0 dev0 2.0 1", &core)
                .commands
                .as_slice(),
            [AppCommand::StartSpectrogram { .. }]
        ));
        let gui_engine = ScriptEngine::gui_console();
        let headless_theme_out = engine.eval("theme catppuccin-mocha", &core);
        assert!(headless_theme_out.commands.is_empty());
        assert!(
            headless_theme_out
                .lines
                .first()
                .unwrap()
                .contains("GUI only")
        );
        assert!(matches!(
            gui_engine
                .eval("theme catppuccin-mocha", &core)
                .commands
                .as_slice(),
            [AppCommand::SetTheme { .. }]
        ));

        let snip_out = engine.eval("baseline SpecA --method arpls", &core);
        assert!(matches!(
            snip_out.commands.as_slice(),
            [AppCommand::EstimateContinuumBackground { target_spectrum, method, .. }]
                if target_spectrum == "SpecA" && *method == luracs_core::ContinuumMethod::Arpls
        ));

        // exec script file
        let script_path = dir.join("test.luracs");
        std::fs::write(
            &script_path,
            "# comment\n\nroi cps on\ntheme light-catppuccin\n",
        )
        .unwrap();
        let exec_out = gui_engine.eval(&format!("exec \"{}\"", script_path.display()), &core);
        assert_eq!(exec_out.commands.len(), 2);
        let headless_exec_out = engine.eval(&format!("exec \"{}\"", script_path.display()), &core);
        assert_eq!(headless_exec_out.commands.len(), 1);
        assert!(
            headless_exec_out
                .lines
                .iter()
                .any(|line| line.contains("GUI only"))
        );

        core.shutdown();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn select_auto_usb_device_filters_by_vid_pid_and_case_insensitive_serial() {
        use luracs_clients::usb_scan::UsbDeviceInfo;

        let devs = vec![
            UsbDeviceInfo {
                vendor_id: 0x1111,
                product_id: 0x2222,
                serial: Some("MOUSE-1".into()),
                product: "Mouse".into(),
                bus_id: "1".into(),
                device_address: 1,
                detected_kind: None,
                is_priority: false,
            },
            UsbDeviceInfo {
                vendor_id: 0x0483,
                product_id: 0xF123,
                serial: Some("RC-102".into()),
                product: "RadiaCode-102".into(),
                bus_id: "1".into(),
                device_address: 2,
                detected_kind: Some(DeviceKind::Radiacode),
                is_priority: true,
            },
            UsbDeviceInfo {
                vendor_id: 0x0A2D,
                product_id: 0x001F,
                serial: None,
                product: "ORTEC digiBASE-RH".into(),
                bus_id: "1".into(),
                device_address: 3,
                detected_kind: Some(DeviceKind::DigiBase),
                is_priority: true,
            },
            UsbDeviceInfo {
                vendor_id: 0x0A2D,
                product_id: 0x003F,
                serial: Some("DX-0042".into()),
                product: "ORTEC Detective X".into(),
                bus_id: "1".into(),
                device_address: 4,
                detected_kind: Some(DeviceKind::DetectiveX),
                is_priority: true,
            },
        ];

        // Unfiltered picks the first recognized detector (skipping Mouse).
        assert_eq!(
            select_auto_usb_device(devs.clone(), None, None, None),
            Some((DeviceKind::Radiacode, 0x0483, 0xF123, Some("RC-102".into())))
        );

        // Filter by VID only picks first ORTEC unit.
        assert_eq!(
            select_auto_usb_device(devs.clone(), Some(0x0A2D), None, None),
            Some((DeviceKind::DigiBase, 0x0A2D, 0x001F, None))
        );

        // Filter by PID only picks Detective X.
        assert_eq!(
            select_auto_usb_device(devs.clone(), None, Some(0x003F), None),
            Some((
                DeviceKind::DetectiveX,
                0x0A2D,
                0x003F,
                Some("DX-0042".into())
            ))
        );

        // Filter by serial matches case-insensitively and skips devices with serial: None.
        assert_eq!(
            select_auto_usb_device(devs.clone(), Some(0x0A2D), None, Some("dx-0042")),
            Some((
                DeviceKind::DetectiveX,
                0x0A2D,
                0x003F,
                Some("DX-0042".into())
            ))
        );

        // Non-matching filter returns None (even if an unrecognized device has that serial).
        assert_eq!(
            select_auto_usb_device(devs.clone(), None, None, Some("MOUSE-1")),
            None
        );
        assert_eq!(
            select_auto_usb_device(devs, Some(0x0A2D), Some(0x001F), Some("DX-0042")),
            None
        );
    }

    #[test]
    fn tokenize_quotes_comments_and_errors() {
        assert_eq!(
            tokenize("roi add 10 20 --alias \"Cs 137\" # comment").unwrap(),
            vec!["roi", "add", "10", "20", "--alias", "Cs 137"]
        );
        assert_eq!(tokenize("# full comment").unwrap(), Vec::<String>::new());
        drop(tokenize("roi add \"unclosed").unwrap_err());
    }
}
