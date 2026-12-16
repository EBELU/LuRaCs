//! Headless CLI frontend and typed command/script engine for `LuRaCs`.
//!
//! This crate provides:
//! - [`run_headless`]: the non-GUI event loop reading commands from stdin or an
//!   interactive REPL and driving [`AppCore`].
//! - [`ScriptEngine`], [`ScriptContext`], [`ScriptOutput`], and
//!   [`CompletionSnapshot`]: the shared command parser, evaluator, and
//!   tab-completion engine also embedded in the GUI console.
//!
//! # Feature flags
//!
//! - `repl`: enables interactive line editing, command history, and tab
//!   completion via `rustyline` when stdin is a terminal. Without this feature
//!   (or when stdin is piped), input is read line-by-line from standard input.
//!
//! # Examples
//!
//! ```
//! use luracs_headless::{CompletionSnapshot, ScriptEngine};
//!
//! let engine = ScriptEngine::headless();
//! let snapshot = CompletionSnapshot {
//!     rois: vec!["ROI_0".into()],
//!     ..CompletionSnapshot::default()
//! };
//!
//! assert_eq!(engine.complete_with("roi fit R", &snapshot), vec!["roi fit ROI_0"]);
//! ```

#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(missing_debug_implementations)]

pub mod script_engine;

pub use script_engine::{CompletionSnapshot, ScriptContext, ScriptEngine, ScriptOutput};

use std::sync::Arc;
use std::time::Duration;

use luracs_core::logging::LogBuffer;
use luracs_core::settings::SharedSettings;
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, IoManager, IoManagerEvent, RunManager,
    RunManagerEvent, SpectrogramManager, SpectrumManager,
};

enum StdinInput {
    Line(String),
    #[cfg_attr(not(feature = "repl"), allow(dead_code))]
    Eof,
}

struct HeadlessUi {
    engine: ScriptEngine,
    stdin_rx: std::sync::mpsc::Receiver<StdinInput>,
    ack_tx: Option<std::sync::mpsc::Sender<()>>,
    pending_commands: Vec<AppCommand>,
    exit_requested: bool,
}

impl HeadlessUi {
    const fn new(
        stdin_rx: std::sync::mpsc::Receiver<StdinInput>,
        ack_tx: Option<std::sync::mpsc::Sender<()>>,
    ) -> Self {
        Self {
            engine: ScriptEngine::headless(),
            stdin_rx,
            ack_tx,
            pending_commands: Vec::new(),
            exit_requested: false,
        }
    }

    fn poll_stdin(&mut self, core: &AppCore) -> bool {
        let mut handled_any = false;
        while let Ok(item) = self.stdin_rx.try_recv() {
            match item {
                StdinInput::Line(line) => {
                    handled_any = true;
                    let out = self.engine.eval(&line, core);
                    if out.clear_requested {
                        use std::io::Write;
                        print!("\x1B[2J\x1B[1;1H");
                        drop(std::io::stdout().flush());
                    }
                    for l in out.lines {
                        println!("{l}");
                    }
                    self.pending_commands.extend(out.commands);
                    if out.exit_requested {
                        self.exit_requested = true;
                        // INVARIANT: Close `ack_tx` so the REPL thread breaks out of its loop
                        // instead of calling `rl.readline` and re-entering raw terminal mode
                        // during shutdown.
                        self.ack_tx = None;
                        break;
                    }
                    if let Some(ack) = &self.ack_tx {
                        let _ = ack.send(());
                    }
                }
                StdinInput::Eof => {
                    self.exit_requested = true;
                    self.ack_tx = None;
                    break;
                }
            }
        }
        handled_any
    }
}

impl Frontend for HeadlessUi {
    fn handle_events(&mut self, _core: &AppCore, events: &[AppEvent]) {
        for ev in events {
            match ev {
                AppEvent::Io(IoManagerEvent::StatusMessage(msg)) => println!("{msg}"),
                AppEvent::Io(IoManagerEvent::Error { title, message })
                | AppEvent::Run(RunManagerEvent::GpsError { title, message }) => {
                    eprintln!("{title}: {message}");
                }
                _ => {}
            }
        }
    }

    fn drain_commands(&mut self) -> Vec<AppCommand> {
        std::mem::take(&mut self.pending_commands)
    }
}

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

    pub struct ReplHelper {
        pub engine: ScriptEngine,
        pub snapshot: Arc<RwLock<CompletionSnapshot>>,
    }

    impl Completer for ReplHelper {
        type Candidate = Pair;

        fn complete(
            &self,
            line: &str,
            pos: usize,
            _ctx: &Context<'_>,
        ) -> rustyline::Result<(usize, Vec<Pair>)> {
            let prefix = &line[..pos];
            let matches = {
                let guard = self
                    .snapshot
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                self.engine.complete_with(prefix, &guard)
            };

            let start = prefix.rfind(char::is_whitespace).map_or(0, |i| i + 1);
            let single = matches.len() == 1;
            let pairs = matches
                .into_iter()
                .map(|full| {
                    let tail = full.get(start..).unwrap_or(&full);
                    let display = tail.to_string();
                    let replacement = if single {
                        format!("{tail} ")
                    } else {
                        tail.to_string()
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

    pub fn spawn_repl_thread(
        stdin_tx: std::sync::mpsc::Sender<StdinInput>,
        ack_rx: std::sync::mpsc::Receiver<()>,
        snapshot: Arc<RwLock<CompletionSnapshot>>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut rl = match rustyline::Editor::new() {
                Ok(ed) => ed,
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to initialize rustyline editor");
                    drop(stdin_tx.send(StdinInput::Eof));
                    return;
                }
            };
            rl.set_helper(Some(ReplHelper {
                engine: ScriptEngine::new(),
                snapshot,
            }));

            loop {
                match rl.readline("luracs> ") {
                    Ok(line) => {
                        if !line.trim().is_empty() {
                            drop(rl.add_history_entry(&line));
                        }
                        if stdin_tx.send(StdinInput::Line(line)).is_err() {
                            break;
                        }
                        // NOTE: Wait for the main loop to finish printing output before
                        // re-entering raw mode for the next prompt.
                        if ack_rx.recv().is_err() {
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
        })
    }
}

fn spawn_plain_stdin_thread(stdin_tx: std::sync::mpsc::Sender<StdinInput>) {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if stdin_tx.send(StdinInput::Line(line)).is_err() {
                break;
            }
        }
    });
}

/// Runs the headless event loop until an `exit` command, stdin EOF, or Ctrl+C.
///
/// When built with the `repl` feature and attached to a terminal, starts an
/// interactive `rustyline` prompt with tab completion; otherwise reads plain
/// newline-delimited commands from stdin.
///
/// # Errors
///
/// Currently always returns `Ok(())` after orderly shutdown; the `Result`
/// signature matches the frontend entry-point contract shared with the GUI.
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
        use std::io::IsTerminal;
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
            let _ = stop_tx.send(());
        }
    });

    loop {
        let _had_input = frontend.poll_stdin(&core);
        core.tick(&mut frontend);

        #[cfg(feature = "repl")]
        if _had_input && let Ok(mut guard) = completion_snapshot.write() {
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
    // INVARIANT: Drop `frontend` (closing `ack_tx`) before joining the REPL thread so it
    // exits cleanly; skip join on Ctrl+C because `rl.readline` remains blocked on stdin.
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

    use luracs_core::{AppEvent, Frontend, IoManagerEvent, RunManagerEvent};

    #[cfg(feature = "repl")]
    #[test]
    fn test_repl_helper_completes_commands_and_dynamic_args() {
        use rustyline::completion::Completer;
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
        assert_eq!(pairs[0].replacement, "stop ");

        let (start, pairs) = helper.complete("roi fit R", 9, &ctx).unwrap();
        assert_eq!(start, 8);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].replacement, "ROI_0 ");
    }

    #[test]
    fn test_poll_stdin_closes_ack_channel_on_exit_so_repl_does_not_reenter_raw_mode() {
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
            luracs_core::RunManager::new(16, Default::default()).unwrap(),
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
        stdin_tx.send(super::StdinInput::Line("help".into())).unwrap();
        assert!(ui.poll_stdin(&core));
        assert!(!ui.exit_requested);
        assert!(ack_rx.try_recv().is_ok());

        // `clear` and Frontend::handle_events / drain_commands
        stdin_tx.send(super::StdinInput::Line("clear".into())).unwrap();
        assert!(ui.poll_stdin(&core));
        assert!(ack_rx.try_recv().is_ok());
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
        assert!(ui.drain_commands().is_empty());

        // `exit` must drop `ack_tx` (closing the channel) instead of sending an ack,
        // so the REPL thread exits cleanly before calling `rl.readline` again.
        stdin_tx.send(super::StdinInput::Line("exit".into())).unwrap();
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
}
