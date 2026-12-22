//! Typed CLI script engine shared by headless mode and the GUI console.
//!
//! Uses `shlex` for shell-like tokenization and `clap` derive subcommands for
//! declarative command, flag, and `help` parsing. Reads state strictly through
//! a shared [`AppCore`] reference and emits imperative [`AppCommand`]s instead
//! of mutating managers directly.

mod cli;
mod completion;
mod device;
mod handlers;
mod plot;
#[cfg(test)]
mod tests;
mod tokenize;

use std::path::Path;

use clap::Parser as _;
use luracs_core::settings::SharedSettingsExt as _;
use luracs_core::{AppCommand, AppCore};

pub use completion::CompletionSnapshot;
pub use tokenize::tokenize;

use cli::{ConsoleCli, ConsoleCmd, ListTarget};
use device::handle_device;
use handlers::{
    dispatch_baseline, handle_gps, handle_roi, handle_spectrogram, list_commands, list_devices,
    list_rois, list_spectra, list_spectrograms,
};
use plot::handle_plot;

// INVARIANT: Caps nested `exec` script recursion to prevent stack overflow
// and infinite self-inclusion loops.
const MAX_EXEC_DEPTH: usize = 8;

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

impl ScriptEngine {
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
        let _ = self;
        completion::complete_with(prefix, snapshot)
    }

    /// Returns the [`ScriptContext`] this engine evaluates under.
    #[must_use]
    pub const fn context(&self) -> ScriptContext {
        self.context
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
            } => dispatch_baseline(&spectrum, &method, window, clear, out),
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
    pub(super) fn line(&mut self, msg: impl Into<String>) {
        self.lines.push(msg.into());
    }

    pub(super) fn push_multiline(&mut self, text: &str) {
        for line in text.trim_end_matches('\n').lines() {
            self.lines.push(line.to_owned());
        }
    }
}
