//! Headless terminal frontend and shared typed command/script engine for `LuRaCs`.
//!
//! This crate owns:
//! - [`run_headless`]: the terminal event loop driving [`AppCore`] from stdin
//!   or an interactive REPL until an `exit` command, EOF, or Ctrl+C.
//! - [`ScriptEngine`] (along with [`ScriptContext`], [`ScriptOutput`],
//!   [`CompletionSnapshot`], and [`script_engine::tokenize`]): the declarative
//!   `clap`-based CLI DSL and script-file evaluator shared by headless mode and
//!   the embedded GUI console.
//!
//! # Feature flags
//!
//! - `repl`: Enables interactive line editing, command history, and tab
//!   completion via `rustyline` when standard input is a terminal. Without this
//!   feature (or when stdin is piped), input is read with a plain line-buffered
//!   reader.
//!
//! # Quickstart
//!
//! ```
//! use luracs_headless::script_engine::tokenize;
//! use luracs_headless::{CompletionSnapshot, ScriptEngine};
//!
//! let tokens = tokenize(r#"roi add 50 100 --alias "Cs 137" # peak"#)?;
//! assert_eq!(tokens, vec!["roi", "add", "50", "100", "--alias", "Cs 137"]);
//!
//! let engine = ScriptEngine::headless();
//! let snapshot = CompletionSnapshot {
//!     rois: vec!["ROI_0".into()],
//!     ..Default::default()
//! };
//! assert_eq!(
//!     engine.complete_with("roi fit R", &snapshot),
//!     vec!["roi fit ROI_0"]
//! );
//! # Ok::<(), String>(())
//! ```

#[cfg(feature = "repl")]
mod repl {
    use std::sync::{Arc, RwLock};

    use rustyline::Context;
    use rustyline::Helper;
    use rustyline::completion::{Completer, Pair};
    use rustyline::error::ReadlineError;
    use rustyline::highlight::Highlighter;
    use rustyline::hint::Hinter;
    use rustyline::validate::Validator;

    use super::{CompletionSnapshot, ScriptEngine, StdinInput};

    pub(super) struct ReplHelper {
        pub(super) engine: ScriptEngine,
        pub(super) snapshot: Arc<RwLock<CompletionSnapshot>>,
    }

    impl Completer for ReplHelper {
        type Candidate = Pair;

        fn complete(
            &self,
            line: &str,
            pos: usize,
            _ctx: &Context<'_>,
        ) -> rustyline::Result<(usize, Vec<Pair>)> {
            let prefix = line.get(..pos).unwrap_or(line);
            let matches = {
                let guard = self
                    .snapshot
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.engine.complete_with(prefix, &guard)
            };

            let start = prefix
                .rfind(char::is_whitespace)
                .map_or(0, |idx| idx.saturating_add(1));
            let single = matches.len() == 1;
            let pairs = matches
                .into_iter()
                .map(|full| {
                    let tail = full.get(start..).unwrap_or(&full);
                    let display = tail.to_owned();
                    let replacement = if single {
                        format!("{tail} ")
                    } else {
                        tail.to_owned()
                    };
                    Pair {
                        display,
                        replacement,
                    }
                })
                .collect();
            Ok((start, pairs))
        }
    }

    impl Hinter for ReplHelper {
        type Hint = String;
    }

    impl Highlighter for ReplHelper {}
    impl Validator for ReplHelper {}
    impl Helper for ReplHelper {}

    pub(super) fn spawn_repl_thread(
        stdin_tx: std::sync::mpsc::Sender<StdinInput>,
        ack_rx: std::sync::mpsc::Receiver<()>,
        snapshot: Arc<RwLock<CompletionSnapshot>>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let Ok(mut editor) = rustyline::Editor::new() else {
                tracing::warn!("Failed to initialize rustyline editor");
                drop(stdin_tx.send(StdinInput::Eof));
                return;
            };
            editor.set_helper(Some(ReplHelper {
                engine: ScriptEngine::new(),
                snapshot,
            }));

            run_repl_loop(&mut editor, &stdin_tx, &ack_rx);
        })
    }

    fn run_repl_loop(
        editor: &mut rustyline::Editor<ReplHelper, rustyline::history::DefaultHistory>,
        stdin_tx: &std::sync::mpsc::Sender<StdinInput>,
        ack_rx: &std::sync::mpsc::Receiver<()>,
    ) {
        loop {
            match editor.readline("luracs> ") {
                Ok(line) => {
                    if !line.trim().is_empty() {
                        drop(editor.add_history_entry(&line));
                    }
                    if stdin_tx.send(StdinInput::Line(line)).is_err() || ack_rx.recv().is_err() {
                        break;
                    }
                }
                Err(ReadlineError::Interrupted | ReadlineError::Eof) => {
                    drop(stdin_tx.send(StdinInput::Eof));
                    break;
                }
                Err(err) => {
                    tracing::warn!("Headless REPL error: {err}");
                    drop(stdin_tx.send(StdinInput::Eof));
                    break;
                }
            }
        }
    }
}

pub mod script_engine;

pub use script_engine::{CompletionSnapshot, ScriptContext, ScriptEngine, ScriptOutput};

use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use luracs_core::logging::LogBuffer;
use luracs_core::settings::SharedSettings;
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, IoManager, IoManagerEvent, RunManager,
    RunManagerEvent, SpectrogramManager, SpectrumManager,
};

enum StdinInput {
    #[cfg(any(feature = "repl", test))]
    Eof,
    Line(String),
}

struct HeadlessUi {
    ack_tx: Option<std::sync::mpsc::Sender<()>>,
    engine: ScriptEngine,
    exit_requested: bool,
    pending_commands: Vec<AppCommand>,
    stdin_rx: std::sync::mpsc::Receiver<StdinInput>,
}

impl HeadlessUi {
    const fn new(
        stdin_rx: std::sync::mpsc::Receiver<StdinInput>,
        ack_tx: Option<std::sync::mpsc::Sender<()>>,
    ) -> Self {
        Self {
            ack_tx,
            engine: ScriptEngine::headless(),
            exit_requested: false,
            pending_commands: Vec::new(),
            stdin_rx,
        }
    }

    fn poll_stdin(&mut self, core: &AppCore) -> bool {
        let mut handled_any = false;
        while let Ok(item) = self.stdin_rx.try_recv() {
            match item {
                #[cfg(any(feature = "repl", test))]
                StdinInput::Eof => {
                    self.exit_requested = true;
                    self.ack_tx = None;
                    break;
                }
                StdinInput::Line(line) => {
                    handled_any = true;
                    let out = self.engine.eval(&line, core);
                    write_script_output(&out.lines, out.clear_requested);
                    self.pending_commands.extend(out.commands);
                    if out.exit_requested {
                        self.exit_requested = true;
                        // INVARIANT: Drop `ack_tx` before breaking so the REPL thread observes
                        // channel closure and exits instead of calling `rl.readline` and
                        // re-entering terminal raw mode right as the process shuts down.
                        self.ack_tx = None;
                        break;
                    }
                    if let Some(ack) = &self.ack_tx {
                        let _ack_result = ack.send(());
                    }
                }
            }
        }
        handled_any
    }
}

impl Frontend for HeadlessUi {
    fn drain_commands(&mut self) -> Vec<AppCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    fn handle_events(&mut self, _core: &AppCore, events: &[AppEvent]) {
        for ev in events {
            match ev {
                AppEvent::Io(IoManagerEvent::StatusMessage(msg)) => {
                    drop(writeln!(std::io::stdout(), "{msg}"));
                }
                AppEvent::Io(IoManagerEvent::Error { title, message })
                | AppEvent::Run(RunManagerEvent::GpsError { title, message }) => {
                    drop(writeln!(std::io::stderr(), "{title}: {message}"));
                }
                AppEvent::Run(_)
                | AppEvent::Spectrum(_)
                | AppEvent::Roi(_)
                | AppEvent::Spectrogram(_)
                | AppEvent::FileIndex(_)
                | AppEvent::Theme(_)
                | AppEvent::Instrument(_)
                | AppEvent::Nuclide(_)
                | AppEvent::Settings(_) => {}
            }
        }
    }
}

fn write_script_output(lines: &[String], clear_requested: bool) {
    let mut stdout = std::io::stdout().lock();
    if clear_requested {
        drop(stdout.write_all(b"\x1B[2J\x1B[1;1H"));
        drop(stdout.flush());
    }
    for line in lines {
        drop(writeln!(stdout, "{line}"));
    }
}

fn spawn_plain_stdin_thread(stdin_tx: std::sync::mpsc::Sender<StdinInput>) {
    std::thread::spawn(move || {
        use std::io::BufRead as _;
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if stdin_tx.send(StdinInput::Line(line)).is_err() {
                break;
            }
        }
    });
}

/// Runs the headless `LuRaCs` event loop until an exit command, EOF, or Ctrl+C.
///
/// Spawns either an interactive `rustyline` REPL (when the `repl` feature is
/// enabled and stdin is a terminal) or a plain line-buffered stdin reader,
/// installs a Ctrl+C signal listener on the [`RunManager`] Tokio runtime, ticks
/// [`AppCore`] at up to 50 ms intervals, and performs orderly shutdown on exit.
///
/// # Errors
///
/// Currently infallible; returns [`Result`] to match the frontend entry-point
/// signature.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn run_headless(
    run_manager: RunManager,
    spectrum_manager: SpectrumManager,
    roi_manager: luracs_core::RoiManager,
    spectrogram_manager: SpectrogramManager,
    io_manager: IoManager,
    shared_settings: SharedSettings,
) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!("Headless mode active — type 'help' or press Ctrl+C to exit");

    let mut core = AppCore::new(
        shared_settings,
        run_manager,
        spectrum_manager,
        roi_manager,
        spectrogram_manager,
        io_manager,
        None,
        Arc::new(LogBuffer::new(0)),
    );

    let (stdin_tx, stdin_rx) = std::sync::mpsc::channel::<StdinInput>();

    #[cfg(feature = "repl")]
    let completion_snapshot =
        Arc::new(std::sync::RwLock::new(CompletionSnapshot::from_core(&core)));

    #[cfg(feature = "repl")]
    let (ack_tx, repl_handle) = {
        use std::io::IsTerminal as _;
        if std::io::stdin().is_terminal() {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let handle = repl::spawn_repl_thread(stdin_tx, rx, Arc::clone(&completion_snapshot));
            (Some(tx), Some(handle))
        } else {
            spawn_plain_stdin_thread(stdin_tx);
            (None, None)
        }
    };

    #[cfg(not(feature = "repl"))]
    let ack_tx = {
        spawn_plain_stdin_thread(stdin_tx);
        None
    };

    let mut frontend = HeadlessUi::new(stdin_rx, ack_tx);

    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    core.run_manager().runtime_handle().spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            tracing::info!("Received Ctrl+C signal");
            let _stop_result = stop_tx.send(());
        }
    });

    loop {
        #[cfg(feature = "repl")]
        let had_input = frontend.poll_stdin(&core);
        #[cfg(not(feature = "repl"))]
        frontend.poll_stdin(&core);

        core.tick(&mut frontend);

        #[cfg(feature = "repl")]
        if had_input && let Ok(mut guard) = completion_snapshot.write() {
            *guard = CompletionSnapshot::from_core(&core);
        }

        if frontend.exit_requested || stop_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
            break;
        }
    }

    #[cfg(feature = "repl")]
    let exit_from_repl = frontend.exit_requested;
    tracing::info!("Headless mode stopping");
    frontend.on_shutdown();
    // INVARIANT: Drop `frontend` (closing `stdin_rx` and `ack_tx`) before
    // joining the REPL thread so it unblocks and restores terminal mode before
    // `core.shutdown()` runs. Only join when the REPL itself requested exit; on
    // Ctrl+C the thread may still be blocked inside `rl.readline`.
    drop(frontend);
    #[cfg(feature = "repl")]
    if exit_from_repl && let Some(handle) = repl_handle {
        drop(handle.join());
    }
    core.shutdown();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};

    use luracs_core::{AppEvent, Frontend as _, IoManagerEvent, RunManagerEvent};

    #[cfg(feature = "repl")]
    #[test]
    fn repl_helper_completes_commands_and_dynamic_args() {
        use rustyline::completion::Completer as _;
        use rustyline::history::DefaultHistory;

        use super::repl::ReplHelper;
        use super::{CompletionSnapshot, ScriptEngine};

        let snapshot = Arc::new(RwLock::new(CompletionSnapshot {
            devices: vec!["MockDet".into()],
            spectra: vec![],
            rois: vec!["ROI_0".into()],
            spectrograms: vec![],
            themes: vec!["catppuccin-mocha".into()],
        }));
        let helper = ReplHelper {
            engine: ScriptEngine::new(),
            snapshot,
        };
        let history = DefaultHistory::new();
        let ctx = rustyline::Context::new(&history);

        let (start, pairs) = helper.complete("sto", 3, &ctx).unwrap();
        assert_eq!(start, 0);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs.first().unwrap().replacement, "stop ");

        let (roi_start, roi_pairs) = helper.complete("roi fit R", 9, &ctx).unwrap();
        assert_eq!(roi_start, 8);
        assert_eq!(roi_pairs.len(), 1);
        assert_eq!(roi_pairs.first().unwrap().replacement, "ROI_0 ");
    }

    #[test]
    fn poll_stdin_closes_ack_channel_on_exit_so_repl_does_not_reenter_raw_mode() {
        let dir = std::env::temp_dir().join(format!(
            "luracs_test_headless_exit_ack_{}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        let paths = luracs_core::settings::PathOverrides::new()
            .base(dir.clone())
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.clone());
        let settings = luracs_core::settings::Settings::builder()
            .paths(luracs_core::settings::Paths::with_overrides(paths).unwrap())
            .build()
            .unwrap();
        let shared_settings = Arc::new(RwLock::new(settings));
        let nuclide_dir = std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        ));
        let core = luracs_core::AppCore::new(
            Arc::clone(&shared_settings),
            luracs_core::RunManager::new(16, luracs_clients::PollConfig::default()).unwrap(),
            luracs_core::SpectrumManager::new(
                luracs_core::theme::ColorScheme::default(),
                dir.clone(),
                nuclide_dir,
            )
            .unwrap(),
            luracs_core::RoiManager::new(),
            luracs_core::SpectrogramManager::new(),
            luracs_core::IoManager::new(
                &dir,
                dir.clone(),
                false,
                Box::new(|_| Err("noop".into())),
                Box::new(|_| Err("noop".into())),
                Box::new(|_| Err("noop".into())),
                Box::new(|_| Err("noop".into())),
            ),
            None,
            Arc::new(luracs_core::logging::LogBuffer::new(0)),
        );

        let (stdin_tx, stdin_rx) = std::sync::mpsc::channel();
        let (ack_tx, ack_rx) = std::sync::mpsc::channel();
        let mut ui = super::HeadlessUi::new(stdin_rx, Some(ack_tx));

        // Normal command acknowledges so the REPL prompts for the next line.
        stdin_tx
            .send(super::StdinInput::Line("help".into()))
            .unwrap();
        assert!(ui.poll_stdin(&core));
        assert!(!ui.exit_requested);
        ack_rx.try_recv().unwrap();

        // `clear` and Frontend::handle_events / drain_commands
        stdin_tx
            .send(super::StdinInput::Line("clear".into()))
            .unwrap();
        assert!(ui.poll_stdin(&core));
        ack_rx.try_recv().unwrap();
        ui.handle_events(
            &core,
            &[
                AppEvent::Io(IoManagerEvent::StatusMessage("ok".into())),
                AppEvent::Io(IoManagerEvent::Error {
                    title: "Err".into(),
                    message: "bad".into(),
                }),
                AppEvent::Run(RunManagerEvent::GpsError {
                    title: "GPS".into(),
                    message: "lost".into(),
                }),
            ],
        );
        assert_eq!(ui.drain_commands().len(), 0);

        // `exit` must drop `ack_tx` (closing the channel) instead of sending an ack,
        // so the REPL thread exits cleanly before calling `rl.readline` again.
        stdin_tx
            .send(super::StdinInput::Line("exit".into()))
            .unwrap();
        assert!(ui.poll_stdin(&core));
        assert!(ui.exit_requested);
        assert!(matches!(
            ack_rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));

        // EOF also sets exit_requested cleanly.
        let (eof_tx, eof_rx) = std::sync::mpsc::channel();
        let mut eof_ui = super::HeadlessUi::new(eof_rx, None);
        eof_tx.send(super::StdinInput::Eof).unwrap();
        assert!(!eof_ui.poll_stdin(&core));
        assert!(eof_ui.exit_requested);

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn run_headless_entrypoint_signature_matches_contract() {
        type Entry = fn(
            luracs_core::RunManager,
            luracs_core::SpectrumManager,
            luracs_core::RoiManager,
            luracs_core::SpectrogramManager,
            luracs_core::IoManager,
            luracs_core::settings::SharedSettings,
        ) -> Result<(), Box<dyn std::error::Error>>;
        let entrypoint: Entry = super::run_headless;
        assert_eq!(size_of_val(&entrypoint), size_of::<usize>());
    }
}
