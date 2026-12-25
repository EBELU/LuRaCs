# `luracs-egui` 6-Crate Workspace Split Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Split `frontends/luracs-egui` (52.5k LOC) into a strict acyclic 6-crate workspace DAG (`luracs-egui-kit` → `luracs-egui-screens`, `luracs-egui-tabs`, `luracs-egui-tools`, `luracs-egui-dialogs` → `luracs-egui`) to enable parallel compilation and fast incremental rebuilds.

**Architecture:** Extract the shared foundation (`theme_egui`, `layout`, `chrome`, `widgets`, `events`, `layouts`/`PanelId`/`LayoutStore`/`SelectionContext`, `install_craft_runtime`) into `luracs-egui-kit` first, then extract the 4 independent leaf crates one by one (`screens`, `tabs`, `tools`, `dialogs`), keeping `luracs-egui` as the thin workbench shell + public re-export façade. Each extraction task ends with a green workspace clippy check, passing crate/integration tests, and an atomic commit.

**Tech Stack:** Rust 2024 Cargo workspace, `eframe 0.38`, `craft-libs`, `egui_kittest`, `mold` linker.

**Spec:** `docs/superpowers/specs/2026-12-18-luracs-egui-crate-split-design.md`

## Global Constraints

- All 6 crates live under `frontends/` (`frontends/luracs-egui-{kit,screens,tabs,tools,dialogs}` and `frontends/luracs-egui`) and are registered in root `Cargo.toml` `[workspace.members]` and `[workspace.dependencies]`.
- Every new crate inherits `[lints] workspace = true` and `edition = "2024"`, and includes `extern crate craft_ui_contract as craft_ui;` where Craft widgets/contracts are used.
- `luracs-egui` preserves its public API (`run_gui`, `EguiApp`, `Gui`, `theme_egui`, `gui::{chrome, layout, screens, tabs, widgets, windows, workbench, ...}`) via re-exports so `src/main.rs` and `tests/layout_regression.rs` need minimal or zero changes.
- Zero raw `egui` controls in non-test code across all 6 crates (enforced by `no_raw_egui_controls`).
- `cargo clippy --workspace --all-targets -- -D warnings` must pass after every task.

## Review Focus

- **Public re-export continuity:** `luracs-egui` doctests (e.g. `luracs_egui::theme_egui::apply_appearance`) and `tests/layout_regression.rs` imports must continue compiling without breaking callers.
- **Guard scanner coverage:** `tests/no_raw_egui_controls.rs` must scan every `frontends/luracs-egui*/src/` directory so extracted crates cannot silently regress to raw `egui` controls.
- **Test-only Craft runtime setup:** Moving `install_craft_runtime` into `luracs-egui-kit` must keep all `egui_kittest` harnesses across all 6 crates initializing Craft tokens cleanly.
- **Heavy dependency isolation:** `walkers` and `egui_histogram_lut` must not appear in `luracs-egui-{kit,tabs,tools,dialogs}`; `luracs-headless` must only be in `luracs-egui-tabs` (and root `LuRaCs`); `ndarray-npy` only in `luracs-egui-tools`; `craft-theme-editor`, `serialport`, `egui_commonmark`, `walkdir` only in `luracs-egui-dialogs`.
- **Architecture docs parity:** `docs/architecture.md` and `docs/architecture/luracs-egui.md` must match the new 6-crate DAG with valid relative links and Mermaid syntax.

---

### Task 1: Extract `luracs-egui-kit` (Foundation Crate)

**Files:**
- Create: `frontends/luracs-egui-kit/Cargo.toml`
- Create: `frontends/luracs-egui-kit/src/lib.rs`
- Move: `frontends/luracs-egui/src/theme_egui.rs` → `frontends/luracs-egui-kit/src/theme_egui.rs`
- Move: `frontends/luracs-egui/src/gui/layout.rs` → `frontends/luracs-egui-kit/src/layout.rs`
- Move: `frontends/luracs-egui/src/gui/chrome.rs` → `frontends/luracs-egui-kit/src/chrome.rs`
- Move: `frontends/luracs-egui/src/gui/events.rs` → `frontends/luracs-egui-kit/src/events.rs`
- Move: `frontends/luracs-egui/src/gui/widgets/` → `frontends/luracs-egui-kit/src/widgets/`
- Move: `frontends/luracs-egui/src/gui/workbench/layouts.rs` → `frontends/luracs-egui-kit/src/layouts.rs`
- Modify: `Cargo.toml` (add member + workspace dep `luracs-egui-kit`)
- Modify: `frontends/luracs-egui/Cargo.toml`, `frontends/luracs-egui/src/lib.rs`, `frontends/luracs-egui/src/gui/mod.rs`, `frontends/luracs-egui/src/gui/workbench/mod.rs`, `frontends/luracs-egui/src/gui/workbench/inspector.rs`, `frontends/luracs-egui/src/app/mod.rs`

**Interfaces:**
- Produces in `luracs_egui_kit`:
  - `pub mod theme_egui`, `pub mod layout`, `pub mod chrome`, `pub mod events`, `pub mod widgets`, `pub mod layouts`
  - `pub enum SelectionContext` (moved from `workbench::inspector`, re-exported at crate root and `workbench`)
  - `pub fn install_craft_runtime(ctx: &egui::Context)` (moved from `app::install_craft_runtime`, re-exported in `luracs_egui::app`)
  - `pub const SETTINGS_VIEWPORT_ID: &str` and `pub const DECONVOLUTION_VIEWPORT_ID: &str` (used by `widgets/modals.rs` tests and their respective windows)

- [ ] **Step 1: Scaffold `frontends/luracs-egui-kit/Cargo.toml` and register in root `Cargo.toml`**

Include only the dependencies needed by the foundation modules (`craft-behavior`, `craft-color-ui`, `craft-dialogs`, `craft-keymap`, `craft-menu`, `craft-theme`, `craft-theme-store`, `craft-ui-contract`, `craft-ui-panels`, `craft-ui-shell`, `craft-ui-widgets`, `eframe`, `iridium`, `jiff`, `luracs-clients`, `luracs-core`, `luracs-domain`, `luracs-io`, `luracs-numerics`, `ndarray`, `rsplot`, `serde`, `serde_json`, `tracing`; dev-deps: `egui_kittest`, `proptest`). Register `"frontends/luracs-egui-kit"` in root `Cargo.toml` `[workspace.members]` and `luracs-egui-kit = { path = "frontends/luracs-egui-kit" }` in `[workspace.dependencies]`.

- [ ] **Step 2: Move foundation files into `frontends/luracs-egui-kit/src/` and write `src/lib.rs`**

Move `theme_egui.rs`, `layout.rs`, `chrome.rs`, `events.rs`, `widgets/`, and `layouts.rs` into `frontends/luracs-egui-kit/src/`. Extract `SelectionContext` from `workbench/inspector.rs` into `events.rs` (or `selection.rs`), move `install_craft_runtime` from `app/mod.rs` into `luracs-egui-kit/src/lib.rs`, and define `SETTINGS_VIEWPORT_ID` / `DECONVOLUTION_VIEWPORT_ID` in `luracs-egui-kit/src/chrome.rs` (updating `widgets/modals.rs` tests and `settings/mod.rs` / `deconvolution.rs` to share them). Fix internal `crate::gui::...` paths inside `luracs-egui-kit` to `crate::...`.

- [ ] **Step 3: Re-export `luracs-egui-kit` modules from `luracs-egui`**

In `frontends/luracs-egui/src/lib.rs`, `gui/mod.rs`, `gui/workbench/mod.rs`, and `app/mod.rs`, re-export `theme_egui`, `chrome`, `layout`, `events`, `widgets`, `layouts`, `SelectionContext`, and `install_craft_runtime` from `luracs_egui_kit` so all remaining modules in `luracs-egui` continue compiling with minimal path changes.

- [ ] **Step 4: Verify clippy and tests**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo test -p luracs-egui-kit --lib && cargo test -p luracs-egui --lib --doc`
Expected: Exit 0, 0 warnings, all unit tests and doctests pass.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock frontends/luracs-egui-kit frontends/luracs-egui
git commit -m "refactor(egui): extract luracs-egui-kit foundation crate"
```

---

### Task 2: Extract `luracs-egui-screens`

**Files:**
- Create: `frontends/luracs-egui-screens/Cargo.toml`
- Create: `frontends/luracs-egui-screens/src/lib.rs`
- Move: `frontends/luracs-egui/src/gui/screens/` → `frontends/luracs-egui-screens/src/`
- Modify: `Cargo.toml`, `frontends/luracs-egui/Cargo.toml`, `frontends/luracs-egui/src/gui/mod.rs`

**Interfaces:**
- Consumes: `luracs-egui-kit`, `walkers` (`mvt`, `pmtiles`), `egui_histogram_lut`, `rsplot`, `luracs-core`, `luracs-domain`, `luracs-io`, `luracs-numerics`, `luracs-clients`, `eframe`, `craft-ui-{contract,widgets}`, `jiff`, `ndarray`, `serde`, `serde_json`, `tokio`, `tracing`.
- Produces: `pub use` of `MapScreen`, `MeasureScreen`, `PlotMode`, `SpectrogramCommand`, `SpectrogramScreen`, `SpectrumScreen`, and submodules (`map`, `measure`, `plot`, `spectrogram`).

- [ ] **Step 1: Scaffold `frontends/luracs-egui-screens` and register in root `Cargo.toml`**

Add `"frontends/luracs-egui-screens"` to `[workspace.members]` and `[workspace.dependencies]`. Remove `egui_histogram_lut` from `frontends/luracs-egui/Cargo.toml` (keep `walkers` in `luracs-egui` only if `lib.rs` directly initializes it; otherwise isolate `walkers` init helper in `luracs-egui-screens` too!).

- [ ] **Step 2: Move `gui/screens/*` into `frontends/luracs-egui-screens/src/` and update imports**

Replace `crate::theme_egui`, `crate::gui::{chrome, layout, widgets, ...}`, `crate::app::install_craft_runtime` with `luracs_egui_kit::...`. Re-export `pub use luracs_egui_screens as screens;` (and `pub use screens::*;`) in `frontends/luracs-egui/src/gui/mod.rs`.

- [ ] **Step 3: Verify clippy and tests**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo test -p luracs-egui-screens --lib`
Expected: Exit 0, 0 warnings, all screen tests pass.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml Cargo.lock frontends/luracs-egui-screens frontends/luracs-egui
git commit -m "refactor(egui): extract luracs-egui-screens crate"
```

---

### Task 3: Extract `luracs-egui-tabs`

**Files:**
- Create: `frontends/luracs-egui-tabs/Cargo.toml`
- Create: `frontends/luracs-egui-tabs/src/lib.rs`
- Move: `frontends/luracs-egui/src/gui/tabs/` → `frontends/luracs-egui-tabs/src/`
- Modify: `Cargo.toml`, `frontends/luracs-egui/Cargo.toml`, `frontends/luracs-egui/src/gui/mod.rs`

**Interfaces:**
- Consumes: `luracs-egui-kit`, `luracs-headless`, `nucleo-matcher`, `craft-behavior`, `craft-color-ui`, `craft-ui-{contract,widgets}`, `eframe`, `iridium`, `jiff`, `luracs-clients`, `luracs-core`, `luracs-domain`, `luracs-io`, `luracs-numerics`, `ndarray`, `rsplot`, `serde`, `tracing`.
- Produces: `pub use` of all 8 dock tab types (`ConsoleTab`, `DetectorsTab`, `IsotopicsTab`, `RealTimeValuesTab`, `SpectrogramRoisTab`, `SpectrumInfoTab`, `SpectrumRoisTab`, `SystemLogTab`) and their submodules.

- [ ] **Step 1: Scaffold `frontends/luracs-egui-tabs` and register in root `Cargo.toml`**

Add `"frontends/luracs-egui-tabs"` to `[workspace.members]` and `[workspace.dependencies]`. Remove `luracs-headless` and `nucleo-matcher` from `frontends/luracs-egui/Cargo.toml` once unused there.

- [ ] **Step 2: Move `gui/tabs/*` into `frontends/luracs-egui-tabs/src/` and update imports**

Replace `crate::...` references with `luracs_egui_kit::...` (`PanelId`, `SelectionContext`, `theme_egui`, `chrome`, `layout`, `widgets`, `install_craft_runtime`). Re-export `pub use luracs_egui_tabs as tabs;` (and `pub use tabs::*;`) in `frontends/luracs-egui/src/gui/mod.rs`.

- [ ] **Step 3: Verify clippy and tests**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo test -p luracs-egui-tabs --lib`
Expected: Exit 0, 0 warnings, all tab tests pass.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml Cargo.lock frontends/luracs-egui-tabs frontends/luracs-egui
git commit -m "refactor(egui): extract luracs-egui-tabs crate"
```

---

### Task 4: Extract `luracs-egui-tools` (Analytical & Library Panels)

**Files:**
- Create: `frontends/luracs-egui-tools/Cargo.toml`
- Create: `frontends/luracs-egui-tools/src/lib.rs`
- Move: `frontends/luracs-egui/src/gui/windows/{calibration.rs, resolution.rs, efficiency.rs, deconvolution.rs, peak_features.rs, data_library/}` → `frontends/luracs-egui-tools/src/`
- Modify: `Cargo.toml`, `frontends/luracs-egui/Cargo.toml`, `frontends/luracs-egui/src/gui/windows/mod.rs`, `frontends/luracs-egui/src/gui/workbench/viewer.rs`

**Interfaces:**
- Consumes: `luracs-egui-kit`, `ndarray-npy`, `craft-behavior`, `craft-color-ui`, `craft-keymap`, `craft-ui-{contract,widgets}`, `eframe`, `iridium`, `jiff`, `luracs-core`, `luracs-domain`, `luracs-io`, `luracs-numerics`, `ndarray`, `rsplot`, `serde`, `serde_json`, `tracing`.
- Produces: `CalibrationWindow`, `ResolutionWindow`, `EfficiencyWindow`, `DeconvolutionWindow`, `DataLibraryWindow`, `PeakFeaturesWindow` (decoupled from `SpectrumScreen` via `render_contents_with` / `apply_with` / `clear_lines_with`), and their submodules.

- [ ] **Step 1: Decouple `PeakFeaturesWindow` from `SpectrumScreen`**

Remove `PeakFeaturesWindow::{apply, clear_lines, render_contents}` wrappers (which only forwarded to `apply_with` / `clear_lines_with` / `render_contents_with`), and update `workbench/viewer.rs` (and any unit test) to call `render_contents_with`.

- [ ] **Step 2: Scaffold `frontends/luracs-egui-tools` and move analytical/library modules**

Register `"frontends/luracs-egui-tools"` in root `Cargo.toml`. Move `calibration.rs`, `resolution.rs`, `efficiency.rs`, `deconvolution.rs`, `peak_features.rs`, and `data_library/` into `frontends/luracs-egui-tools/src/`. Remove `ndarray-npy` from `frontends/luracs-egui/Cargo.toml`. Re-export the moved modules from `frontends/luracs-egui/src/gui/windows/mod.rs`.

- [ ] **Step 3: Verify clippy and tests**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo test -p luracs-egui-tools --lib`
Expected: Exit 0, 0 warnings, all analytical/library tool tests pass.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml Cargo.lock frontends/luracs-egui-tools frontends/luracs-egui
git commit -m "refactor(egui): extract luracs-egui-tools analytical panels crate"
```

---

### Task 5: Extract `luracs-egui-dialogs` (Settings, Connections, Documentation)

**Files:**
- Create: `frontends/luracs-egui-dialogs/Cargo.toml`
- Create: `frontends/luracs-egui-dialogs/src/lib.rs`
- Move: `frontends/luracs-egui/src/gui/windows/{settings/, detector_settings.rs, connections/, documentation.rs}` → `frontends/luracs-egui-dialogs/src/`
- Modify: `Cargo.toml`, `frontends/luracs-egui/Cargo.toml`, `frontends/luracs-egui/src/gui/windows/mod.rs` (or `gui/mod.rs`)

**Interfaces:**
- Consumes: `luracs-egui-kit`, `craft-theme-editor`, `craft-theme-store`, `craft-keymap`, `craft-ui-{contract,widgets}`, `eframe`, `egui_commonmark`, `luracs-clients`, `luracs-core`, `luracs-domain`, `luracs-io`, `serialport`, `tokio`, `tracing`, `walkdir`.
- Produces: `SettingsDialog`, `DocumentationWindow`, `BibliographyWindow`, `ConnectionCommand`, `BluetoothWindow`, `DriverLibraryDialog`, `NetworkWindow`, `SerialGpsWindow`, `UsbWindow`, and their submodules (`settings`, `detector_settings`, `connections`, `documentation`).

- [ ] **Step 1: Scaffold `frontends/luracs-egui-dialogs` and move dialog/connection modules**

Register `"frontends/luracs-egui-dialogs"` in root `Cargo.toml`. Move `settings/`, `detector_settings.rs`, `connections/`, and `documentation.rs` into `frontends/luracs-egui-dialogs/src/`. Remove `craft-theme-editor`, `egui_commonmark`, `serialport`, and `walkdir` from `frontends/luracs-egui/Cargo.toml`. Re-export both `luracs_egui_tools::*` and `luracs_egui_dialogs::*` from `frontends/luracs-egui/src/gui/windows.rs` (replacing the now-empty `gui/windows/` directory).

- [ ] **Step 2: Verify clippy and tests**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo test -p luracs-egui-dialogs --lib`
Expected: Exit 0, 0 warnings, all settings/connections/docs tests pass.

- [ ] **Step 3: Commit**

```bash
git add Cargo.toml Cargo.lock frontends/luracs-egui-dialogs frontends/luracs-egui
git commit -m "refactor(egui): extract luracs-egui-dialogs crate"
```

---

### Task 6: Extend Guard Scanner, Sync Architecture Docs & Full Verification

**Files:**
- Modify: `frontends/luracs-egui/tests/no_raw_egui_controls.rs`
- Modify: `docs/architecture.md`
- Modify: `docs/architecture/luracs-egui.md`

**Interfaces:**
- `no_raw_egui_controls_in_src` scans all 6 `frontends/luracs-egui*/src/` directories (failing if fewer than 6 crate roots are found).

- [ ] **Step 1: Update `no_raw_egui_controls.rs` to scan all 6 `frontends/luracs-egui*/src/` crates**

Update `no_raw_egui_controls_in_src` to resolve the workspace `frontends/` directory, collect every `luracs-egui*/src` directory, assert all 6 crates (`luracs-egui`, `luracs-egui-kit`, `luracs-egui-screens`, `luracs-egui-tabs`, `luracs-egui-tools`, `luracs-egui-dialogs`) are scanned, and verify 0 violations across all of them.

- [ ] **Step 2: Update `docs/architecture.md` and `docs/architecture/luracs-egui.md`**

Update the workspace crate index and `luracs-egui` subsystem Mermaid diagrams to reflect the 6-crate DAG and dependency isolation. Validate all relative Markdown links, code fences, and Mermaid syntax.

- [ ] **Step 3: Run full verification across all 6 crates and workspace**

Run:
```bash
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p luracs-egui-kit -p luracs-egui-screens -p luracs-egui-tabs -p luracs-egui-tools -p luracs-egui-dialogs
RUST_MIN_STACK=8388608 cargo test -p luracs-egui
```
Expected: Exit 0, 0 warnings, all unit, doc, and integration tests pass.

- [ ] **Step 4: Commit**

```bash
git add frontends/luracs-egui/tests/no_raw_egui_controls.rs docs/architecture.md docs/architecture/luracs-egui.md
git commit -m "docs(architecture): update egui 6-crate DAG and extend raw-control guard"
```
