#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]
#![allow(missing_debug_implementations)]

pub mod script_engine;

pub use script_engine::{ScriptEngine, ScriptOutput};

use std::sync::Arc;
use std::time::Duration;

use luracs_core::logging::LogBuffer;
use luracs_core::settings::SharedSettings;
use luracs_core::{
    AppCommand, AppCore, AppEvent, Frontend, IoManager, RunManager, SpectrogramManager,
    SpectrumManager,
};

struct HeadlessUi {
    engine: ScriptEngine,
    stdin_rx: std::sync::mpsc::Receiver<String>,
    pending_commands: Vec<AppCommand>,
    exit_requested: bool,
}

impl HeadlessUi {
    fn new(stdin_rx: std::sync::mpsc::Receiver<String>) -> Self {
        Self {
            engine: ScriptEngine::new(),
            stdin_rx,
            pending_commands: Vec::new(),
            exit_requested: false,
        }
    }

    fn poll_stdin(&mut self, core: &AppCore) {
        while let Ok(line) = self.stdin_rx.try_recv() {
            let out = self.engine.eval(&line, core);
            for l in out.lines {
                println!("{l}");
            }
            self.pending_commands.extend(out.commands);
            if out.exit_requested {
                self.exit_requested = true;
            }
        }
    }
}

impl Frontend for HeadlessUi {
    fn handle_events(&mut self, _core: &AppCore, _events: &[AppEvent]) {}

    fn drain_commands(&mut self) -> Vec<AppCommand> {
        std::mem::take(&mut self.pending_commands)
    }
}

/// Installs a process-wide Ctrl+C handler and runs the headless event loop until it fires.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn run_headless(
    run_manager: RunManager,
    spectrum_manager: SpectrumManager,
    spectrogram_manager: SpectrogramManager,
    io_manager: IoManager,
    shared_settings: SharedSettings,
) -> Result<(), Box<dyn std::error::Error>> {
    tracing::info!("Headless mode active — type 'help' or press Ctrl+C to exit");

    let mut core = AppCore::new(
        shared_settings,
        run_manager,
        spectrum_manager,
        spectrogram_manager,
        io_manager,
        None,
        Arc::new(LogBuffer::new(0)),
    );

    let (stdin_tx, stdin_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if stdin_tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut frontend = HeadlessUi::new(stdin_rx);

    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    core.run_manager.runtime_handle().spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = stop_tx.send(());
        }
    });

    loop {
        frontend.poll_stdin(&core);
        core.tick(&mut frontend);

        if frontend.exit_requested || stop_rx.recv_timeout(Duration::from_millis(50)).is_ok() {
            break;
        }
    }

    tracing::info!("Headless mode stopping");
    frontend.on_shutdown();
    core.shutdown();
    Ok(())
}
