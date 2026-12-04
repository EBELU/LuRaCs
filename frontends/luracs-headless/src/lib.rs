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
                        print!("\x1B[2J\x1B[1;1H");
                    }
                    for l in out.lines {
                        println!("{l}");
                    }
                    self.pending_commands.extend(out.commands);
                    if out.exit_requested {
                        self.exit_requested = true;
                    }
                    if let Some(ack) = &self.ack_tx {
                        let _ = ack.send(());
                    }
                }
                StdinInput::Eof => {
                    self.exit_requested = true;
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
    ) {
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
        });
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

/// Installs a process-wide Ctrl+C handler and runs the headless event loop until it fires.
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
    let completion_snapshot = Arc::new(std::sync::RwLock::new(CompletionSnapshot::from_core(&core)));

    #[cfg(feature = "repl")]
    let ack_tx = {
        use std::io::IsTerminal;
        if std::io::stdin().is_terminal() {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            repl::spawn_repl_thread(stdin_tx, rx, Arc::clone(&completion_snapshot));
            Some(tx)
        } else {
            spawn_plain_stdin_thread(stdin_tx);
            None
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
        if _had_input
            && let Ok(mut guard) = completion_snapshot.write()
        {
            *guard = CompletionSnapshot::from_core(&core);
        }

        if frontend.exit_requested || stop_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
            break;
        }
    }

    tracing::info!("Headless mode stopping");
    frontend.on_shutdown();
    core.shutdown();
    Ok(())
}

#[cfg(all(test, feature = "repl"))]
mod tests {
    use std::sync::{Arc, RwLock};

    use rustyline::completion::Completer;
    use rustyline::history::DefaultHistory;

    use super::repl::ReplHelper;
    use super::{CompletionSnapshot, ScriptEngine};

    #[test]
    fn test_repl_helper_completes_commands_and_dynamic_args() {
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
}
