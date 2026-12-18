# `luracs-egui` 6-Crate Workspace Split — Design

## Intent & Why

`frontends/luracs-egui` is currently a single 52.5k LOC crate (81 files). Any edit to a single screen, tab, or window forces `rustc` and LLVM to re-monomorphize and re-codegen the entire crate, making incremental dev/test builds slow. Splitting `luracs-egui` into a clean, acyclic 6-crate DAG lets the 4 leaf UI crates (~29.3k LOC combined) compile in parallel and isolates heavy dependencies (`walkers`, `luracs-headless`, `ndarray-npy`, `craft-theme-editor`, `serialport`, `egui_commonmark`) to the single crate that uses them.

*(Note: This split targets compile-time parallelism and incremental rebuild latency. Release binary `.text` size is dominated by `craft_ui_contract` monomorphizations and will be addressed separately in `craft-libs`.)*

## Goals, Non-Goals, Anti-Goals

- **Goals:**
  - Split `frontends/luracs-egui` into 6 workspace crates under `frontends/` with a strict acyclic DAG.
  - Keep `luracs-egui` as the single entrypoint consumed by `src/main.rs` (`LuRaCs` binary), preserving public re-exports used by integration tests.
  - Isolate heavy external dependencies to the leaf crate that requires them.
  - Keep `cargo clippy --workspace --all-targets -- -D warnings` and all unit/integration tests green after every extraction step.
  - Extend `no_raw_egui_controls` to scan all `frontends/luracs-egui*/src/` directories.
  - Keep `docs/architecture.md` and `docs/architecture/luracs-egui.md` in sync.
- **Non-Goals:**
  - Changing UI behavior, visual styling, keyboard shortcuts, or layout persistence format.
  - Refactoring `craft-libs` internals (tracked separately).
- **Anti-Goals:**
  - Circular crate dependencies or re-export cycles.
  - Breaking `no_raw_egui_controls` coverage on extracted crates.

## Approaches Considered

1. **5-crate layered split** (`kit` → `screens` / `tabs` / `windows` → `luracs-egui`): Good parallelism, but `windows` remains a 15.5k LOC straggler mixing analytical panels with app dialogs and device connections.
2. **3-crate coarse split** (`kit` → `panels` → `luracs-egui`): Minimal `Cargo.toml` boilerplate, but leaves a 29k LOC serial bottleneck in `panels`.
3. **6-crate layered split (Selected)**: Splits `windows` cleanly (zero cross-imports) into `luracs-egui-tools` (9.5k LOC analytical/library panels) and `luracs-egui-dialogs` (6.0k LOC settings/connections/documentation dialogs), balancing all 4 leaf crates at 6.0k–9.5k LOC and maximizing dependency isolation.

## Crate Graph & Ownership

```mermaid
flowchart TD
    KIT["luracs-egui-kit (~12.8k LOC)\ntheme_egui · layout · chrome · widgets · events\nlayouts (PanelId/LayoutStore) · SelectionContext · install_craft_runtime"]
    SCR["luracs-egui-screens (~7.4k LOC)\nSpectrum · Spectrogram · Map · Measure\n(+walkers, egui_histogram_lut)"]
    TAB["luracs-egui-tabs (~6.4k LOC)\n8 dock tabs\n(+luracs-headless, nucleo-matcher)"]
    TLS["luracs-egui-tools (~9.5k LOC)\nCalibration · Resolution · Efficiency\nDeconvolution · DataLibrary · PeakFeatures\n(+ndarray-npy)"]
    DLG["luracs-egui-dialogs (~6.0k LOC)\nSettings · DetectorSettings · Connections · Documentation\n(+craft-theme-editor, serialport, egui_commonmark, walkdir)"]
    APP["luracs-egui (~10.2k LOC)\nworkbench (viewer · ribbon · rail · palette · inspector · connections_hub)\napp · lib · integration tests"]

    SCR --> KIT
    TAB --> KIT
    TLS --> KIT
    DLG --> KIT
    APP --> KIT
    APP --> SCR
    APP --> TAB
    APP --> TLS
    APP --> DLG
```

## Decoupling Details

1. **Move shared types into `luracs-egui-kit`**:
   - `theme_egui`, `gui::layout`, `gui::chrome`, `gui::widgets`, `gui::events`
   - `PanelId`, `WorkspacePreset`, `LayoutStore`, `workspace_panels`, `workspace_remove_panel`, `SelectionContext` (from `gui::workbench`)
   - `install_craft_runtime` (from `app`) so `#[cfg(test)]` `egui_kittest` harnesses in every leaf crate work without depending on `luracs-egui`.
   - `SETTINGS_VIEWPORT_ID` and `DECONVOLUTION_VIEWPORT_ID` constants (used by `widgets/modals.rs` tests and their respective windows).
2. **Decouple `PeakFeaturesWindow` from `SpectrumScreen`**:
   - Drop `PeakFeaturesWindow::{apply, clear_lines, render_contents}` wrappers that take `&mut SpectrumScreen`; call the existing `render_contents_with` / `apply_with` / `clear_lines_with` callbacks from `workbench/viewer.rs`.
3. **Migration Order (each step verified with clippy + tests + atomic commit)**:
   1. Extract `frontends/luracs-egui-kit`
   2. Extract `frontends/luracs-egui-screens`
   3. Extract `frontends/luracs-egui-tabs`
   4. Extract `frontends/luracs-egui-tools`
   5. Extract `frontends/luracs-egui-dialogs`
   6. Extend `no_raw_egui_controls` to scan all `frontends/luracs-egui*/src/`, update `docs/architecture.md` and `docs/architecture/luracs-egui.md`, and run full workspace verification.
