# Root Binary (`src/main.rs`) & `luracs-headless` — Subsystem Architecture

CLI bootstrap entrypoint and interactive/batch headless frontend (`rustyline` REPL + shared `ScriptEngine` also reused by `luracs-egui`'s Console tab).

```mermaid
flowchart TD
    subgraph CLI["Root Binary (src/main.rs)"]
        ARGS["clap Cli Parser (--headless · --debug · --roi · --bluetooth · --usb · --network · --serial_gps · --map_url · --map_file · --import_spectrum)"]
        BOOT["Bootstrap: init_logging (LogBuffer) · SharedSettings · RunManager · SpectrumManager · RoiManager · SpectrogramManager · IoManager"]
        IDX["Startup Indexing: file_index.run_index_all() -> load_indexed_instruments()"]
        DISP["dispatch_cli_args (queues initial connect/import commands)"]
    end

    subgraph HEAD["Headless Frontend (frontends/luracs-headless/src/)"]
        RUNH["lib.rs (run_headless · 50 ms tick loop · Ctrl+C signal · core.shutdown)"]
        STDIN["Input Reader: rustyline ReplHelper + CompletionSnapshot (repl feature) OR plain stdin thread"]
        HUI["HeadlessUi (implements Frontend · prints IoManagerEvent & RunManagerEvent)"]
        ENG["script_engine.rs (ScriptEngine: Headless | GuiConsole · shlex tokenizer · clap ConsoleCmd · device connect usb/network/serial & device scan usb/serial · commands via CommandRegistry · MAX_EXEC_DEPTH=8)"]
    end

    EGUI_CON["frontends/luracs-egui (Console Tab reuses ScriptEngine::GuiConsole)"]
    CORE["crates/luracs-core (AppCore::tick & EventDispatcher)"]

    ARGS --> BOOT --> IDX --> DISP
    DISP -- "--headless" --> RUNH
    DISP -- "default (GUI)" --> EGUI_GUI["luracs_egui::run_gui"]

    RUNH --> STDIN --> HUI --> ENG
    ENG -- "reads &AppCore -> emits ScriptOutput (lines + AppCommands)" --> HUI
    HUI <--> CORE
    EGUI_CON --> ENG
```
