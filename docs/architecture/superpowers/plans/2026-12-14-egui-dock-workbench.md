# LuRaCs `egui_dock` Workbench Redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Redesign `luracs-egui` into a modern, user-customizable dockable scientific workbench powered by `egui_dock`, with 100% line-by-line parity across every existing screen, dock tab, analytical/library window, connection dialog, modal, keyboard shortcut, widget, and theme rule, backed by a dedicated `layouts.json` preset store.

**Architecture:** Introduce `frontends/luracs-egui/src/gui/workbench/` wrapping `egui_dock = { version = "0.23", features = ["serde"] }` (matching `eframe 0.38.0`). All 4 screens, 8 dock tabs, `SpectrumDerivatives`, 6 promoted analytical/library windows, and a new `Inspector` become 20 first-class `PanelId` tabs rendered inside `WorkbenchTabViewer`. All mutations continue routing through `AppCommand` / `AppCore` / `GuiActionQueue` with zero DSP or core rewrites. Workspace presets (`Analysis`, `Survey`, `Calibration & QA`, `Measure`, locked `SI Mode` showing `Measure`, plus user-saved presets) persist atomically to a dedicated `layouts.json` sibling of `settings.paths.persistence_file`.

**Tech Stack:** Rust (edition 2024), `eframe 0.38.0` (`wgpu`, multi-viewport), `egui_dock 0.23` (`serde`), `rsplot`, `walkers` (`mvt`, `pmtiles`), `egui_histogram_lut`, `egui_commonmark`, `nucleo-matcher 0.3`, `serde` / `serde_json`, `rfd`, `egui_kittest 0.38.0`.

**Visual Blueprints:** `luracs_workbench_blueprint.html` & `luracs_window_designs.html` (conversation artifacts).

## Global Constraints

- **Docking engine:** `egui_dock = { version = "0.23", features = ["serde"] }` (compatible with `eframe 0.38.0`).
- **Dedicated persistence file:** Save/load layouts exclusively in `layouts.json` placed alongside `settings.paths.persistence_file` (atomic temp-file + rename); do not store dock trees in `core::settings`.
- **100% feature parity:** Every single screen (4), dock tab (8 + `SpectrumDerivatives`), promoted window (6), connection window (5), settings/docs/bibliography window (3), modal (`ModalShell`, 10 `ConfirmAction`s, `InfoModal`, 5 `DataLibrary` modals, 5 `Spectrogram` dialogs, `Edit ROI`, `Deconvolution` error/confirm, `ReportFormDialog`, `LoadOnlineMapDialog`, `DriverLibrary` delete confirm), widget (`spectrum_plot`, `roi_view`, `table_sort`, `form_grid`, `file_dialog`, `plot_lines`, `FooterBar`, `StatusStrip`), keyboard shortcut, OS file drag-and-drop, 33 ms live repaint loop, and all 35 `MenuBarCommand`s must be preserved and verified.
- **SI Mode exact behavior:** `EnterSiMode` / `ExitSiMode` remain confirmation-gated (`ConfirmModal`); `SI Mode` runs as a locked built-in preset showing **`PanelId::Measure`** full-bleed (matching existing `Gui::set_si_mode` behavior) with docking/rail chrome hidden.
- **Theme & font fidelity:** Preserve `theme_egui.rs` (pinning both Dark and Light `egui::Theme` slots, `font_size 2..=48`, and version-driven retheming of all 9 retained `Plot1D` widgets + `egui_dock::Style` synced from `ui.style()`).
- **Internal sub-layouts preserved:** Keep `frontends/luracs-egui/src/gui/layout.rs` (`Split`, `grid_2x2`, `UiMetrics`, `toolbar`) for internal splits inside `Measure`, `Spectrogram`, `Isotopics`, `RealTimeValues`, `SpectrogramRois`, `Efficiency`, `Settings`, `Documentation`, `Console`, and `Map`.
- **Quality gates:** Every task must pass `cargo test -p luracs-egui` and `cargo clippy -p luracs-egui --all-targets -- -D warnings`.

## Review Focus

- **Corrupt, partial, or outdated `layouts.json`:** Loading invalid JSON, unknown `PanelId` variants, or mismatched `schema_version` must log a warning and fall back cleanly to built-in presets without crashing or clobbering the file before a valid save.
- **Dangling `SelectionContext` in Inspector:** Deleting an active spectrum, ROI, spectrogram, or disconnecting a detector while `PanelId::Inspector` is open must render a clean empty state without panicking.
- **Modal, Popover & Keyboard Focus Isolation:** While `ModalShell`, `Edit ROI`, `Isotopics` filter overlay, `ConnectionsHub`, or `Ctrl+K` Command Palette is open, background dock drags and plot shortcuts (`R`, `L`, `Delete`/`Backspace`, `Ctrl+C`/`V`, `Tab`, `Enter`) must be blocked; `Escape` closes only the topmost overlay, and destructive confirms disable `Enter`.
- **Pre-existing `SpectrogramScreen::pending_message` soft-lock:** `spectrogram/dialogs.rs` sets `pending_message = Some(...)` on validation error and `has_open_modal()` checks it, but nothing currently renders/clears it. Task 2 must render/clear it via `ModalShell` (or inline error) so validation errors never lock the UI.
- **Closed panel recovery, duplicate prevention & `800x600` / 24 pt font clamping:** Re-opening a closed `PanelId` must dock it cleanly; opening an already-open `PanelId` must focus its tab without duplicating it; all 4 built-in presets + `SI Mode` + ribbon must remain non-overlapping and clickable at `800x600` and `24 pt` font scale.

---

## Complete 100% Source-File Coverage Matrix

Every file in `frontends/luracs-egui/src/` is explicitly accounted for:

| Existing Module | Workbench Destination | Key Controls, Modals & Behaviors Preserved |
|---|---|---|
| `lib.rs` | Unchanged entry (`run_gui`, `wgpu`, `walkers`, `persistence_path`, CLI `map_url`/`map_file`) | Derives `layouts.json` sibling of `persistence_file` |
| `app.rs` | `EguiApp` / `Gui` hosting `WorkbenchState` + `DockArea` | `core.tick`, 9-widget theme sync, OS file drag-and-drop (`dropped_files`), modal input blocking, `GuiActionQueue`, `render_modals_in_stack`, `Toasts` (max 3, 3500 ms, `RIGHT_BOTTOM`), 33 ms repaint, immediate command flush |
| `theme_egui.rs` | Unchanged core + `dock_style_from_theme(ui)` helper | `build_visuals` (Dark/Light pinned), `apply_plot_colors`, `font_size 2..=48` |
| `gui/chrome.rs` | Retained for `ModalShell`, `ViewportShell` (Help/Modals), `FooterBar`, `StatusStrip`, `WindowPolicy` | Two-row responsive `FooterBar`, dimmed `ModalShell`, destructive `Enter` guard |
| `gui/layout.rs` | Retained for internal splits inside panels | `Split` (opt-in `.resizable`), `grid_2x2`, `UiMetrics`, `toolbar` |
| `gui/events.rs` | Extended with workbench panel/preset actions | All `GuiAction` & `SpectrogramCommand` variants |
| `gui/widgets/menu_bar.rs` | Compact `≡` App Menu inside Top Ribbon + `Ctrl+K` Command Palette | All 35 `MenuBarCommand`s & 8 menus (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`, `Tools`, `Options`, `Help`) |
| `gui/widgets/modals.rs` | Unchanged `ModalShell` stack | All 10 `ConfirmAction`s (6 destructive, 4 non-destructive) + `InfoModal` |
| `gui/widgets/spectrum_plot.rs` | Rendered inside `PanelId::Spectrum` | `Reset Zoom`, `Unlock/Lock y-axis`, `Log`, `CPS`, `Cursor`, `Add ROI`, `BkgDisplayMode` (`None`/`Overlay`/`Subtract`) + `Bkg ×` + `1×`, cursor readout, `StepMid`, live drag HUD, double-click peak snap, shortcuts (`R`, `L`, `Del`/`Bksp`, `Esc`, `Ctrl+C`/`V` ROI paste) |
| `gui/widgets/roi_view.rs` | Rendered inside `PanelId::Spectrum` + synced to `PanelId::Inspector` | Edge/interior drag, `Shift+drag` create, right-click `Edit ROI` modal (`Alias`, bounds, `FitType`, `BkgType`, `Bkg channels`, filterable `Nuclide`/`Emission`, `Weighting`, `Merge overlapping ROIs`, `Movable`, `Delete`/`Cancel`/`Apply`) |
| `gui/widgets/{file_dialog, form_grid, plot_lines, table_sort}.rs` | Shared unchanged across all panels | `PendingFileSlot`, `data_table`, `select_all_checkbox`, `form_grid`, `VLine`, `SortState` |
| `gui/screens/plot.rs` | `PanelId::Spectrum` | Empty-state card (Import / Data Library / Connect Detector), `Tabbed` vs `Combined` mode, `feature_lines` |
| `gui/screens/measure.rs` | `PanelId::Measure` (and locked `SI Mode` preset!) | Detector combo + Battery/Status/Connection, Timer (`H`/`M`/`S` + `Confirm Time` + `ProgressBar`), `Foreground`/`Background` radios, Start/Stop/Clear/`Make Report`, `grid_2x2` (Summary, Spectrum, Count Rate, Dose Rate), `ReportFormDialog` (10 fields → N42 XML) |
| `gui/screens/map/*` | `PanelId::Map` | `Map Options` (PMTiles, Online Map → `LoadOnlineMapDialog`, Import Track `.geojson/.rctrk/.csv/.tsv`, Export `.geojson`), Lon/Lat/Loaded Map readout, Track & Data Kind combos (Count Rate, Dose Rate, dynamic SG ROIs), vertical `HistogramLutWidget` + Colormap/Max/Min/Auto, GPS + attribution status bar, `Track Current Location` / Move to Current/Start/End |
| `gui/screens/spectrogram/*` | `PanelId::Spectrogram` | Left controls (`Start New`, `Unload`, `Load`, selector, `Stop`/`Resume`, `…` menu) + Info pane, Bar + Waterfall (`x_sync`, square pixels, wall-clock Y ticks, red break lines), Time Selector (`DragValue`s + cyan handles), horizontal `HistogramLutWidget` + `Auto`, ROI drag/`Shift+drag`/right-click/`Del`/`Esc`, all 5 `ModalShell` dialogs (`Start`, `Export`, `AddRoi`, `EditRoi`, `ClearRois`) + fix `pending_message` modal |
| `gui/tabs/console.rs` | `PanelId::Console` | `ScriptEngine` REPL, `ArrowUp`/`ArrowDown` history (200), `Tab` autocomplete, `Enter` submit, `exit_requested` |
| `gui/tabs/detectors.rs` | `PanelId::Detectors` | 9-col sortable table + `...` menu (`Settings…`, `Disconnect`, `Reset Spectrum`, `Start`/`Stop Acquisition`) |
| `gui/tabs/isotopics.rs` | `PanelId::Isotopics` + `PanelId::SpectrumDerivatives` | Search bar, `+`/`×` floating filter overlay (`Dataset`, `Radiation`, `Min Half-Life`, isomers, chains, hide-no-emissions, count, Reset/Apply/Close, `Esc`), `Clear Selected`, per-nuclide color/checkbox/`ⓘ`, decay chain `🔗`, info pane, `Auto Set Emissions`, `Search peaks`, `Spectrum` combo, `Sensitivity (σ)`, `Advanced` (`Split blended peaks`, `Manual search window`, odd `Channels` 5..=1001), `View Derivatives` → focuses/opens `PanelId::SpectrumDerivatives` (3 synced plots w/ adaptive/derivative labels + peak markers) |
| `gui/tabs/real_time_values.rs` | `PanelId::RealTimeValues` | CPS & Dose Rate strip charts (inverted time X, `Mark Average` hline) + 3-col table |
| `gui/tabs/spectrogram_rois.rs` | `PanelId::SpectrogramRois` | Per-ROI plots + `CalcRoi` toolbar (`Remove`, label, `sg1`, `r1`, `+`/`-`/`/`, `sg2`, `r2`) + stats pane + `Compact View` |
| `gui/tabs/spectrum_info.rs` | `PanelId::SpectrumInfo` | 8-col sortable table (fg/bg color picker + `...` menu: `Hide`/`Show`, `Save to Library`, `Disconnect & Remove`, `Remove Spectrum`, `Remove Background`) |
| `gui/tabs/spectrum_rois.rs` | `PanelId::SpectrumRois` | `Clear ROIs` (confirm), `ROI Info` (with `Copy` + also surfaced in `Inspector`), `CPS` checkbox, `Export to CSV`, 13 sortable cols |
| `gui/tabs/system_log.rs` | `PanelId::SystemLog` | `Filter:` + `×`, `Auto-scroll`, `Clear` |
| `gui/windows/data_library/*` | `PanelId::DataLibrary` | All 5 tabs (`Spectrum`, `Spectrogram`, `ROI`, `Instruments`, `Generic Instruments`), double-click quick-load, `Load Instrument`/`Load ROIs`/`Export Spectrum Data` checkboxes, `Delete`/`Edit`/`Export` (`XML`/`CSV`/`XLSX`/`.db`)/`Load`/`New`, all 5 `ModalShell` sub-modals (`ConfirmDeletion`, `EditSpectrum`, `EditSpectrogram`, `EditRoi`, `EditInstrument` w/ 2 mini calibration curve plots) |
| `gui/windows/calibration.rs` | `PanelId::Calibration` | Spectrum combo, `Add New Point`, sortable table (manual row `Delete`), `Degree 0..=3`, `a0..a3`, `Get calibration from instrument`, `Calculate`, `Plot1D` w/ confidence band, `Assign to spectrum` / `Assign to instrument` |
| `gui/windows/resolution.rs` | `PanelId::Resolution` | Sortable `Peaks` table, `Instrument` combo, `Calculate`, 3 plot modes (`FWHM / E`, `R / E`, `R / (1 / √(E))`), `Result fn:`, `Plot1D`, `Assign to Instrument Model` / `Assign to Selected Instrument` |
| `gui/windows/efficiency.rs` | `PanelId::Efficiency` | Sortable `Peaks` table w/ per-row source combo, `Add`/`Remove Source`, `From`/`To JSON`, 4-col `eff_source_form` (13 fields), `Instrument`, `Detector area ± err`, `Weighted Fit`, `Calculate`, `Plot1D`, `Assign to Instrument Model` / `Assign to Selected Instrument` |
| `gui/windows/deconvolution.rs` | `PanelId::Deconvolution` | `Generalized Richardson-Lucy` (`Iterations`, `Use Resolution`, `Use Efficiency`) & `ML-EM` (`Iterations`, `.npz` Response Matrix `Browse…`), `Instrument`, `Spectrum`, `Subtract Background`, `ProgressBar`, `deconv_error_modal`, `deconv_confirm_modal` (`> 5000 ch`) |
| `gui/windows/peak_features.rs` | `PanelId::PeakFeatures` | `Input Energy` DragValue, 5 rows (`Backscatter`, `Compton Edge`, `Photopeak`, `1st Escape`, `2nd Escape`) w/ checkbox + energy + `color_edit_button_srgba`, `Remove Lines`, `Cancel`/`Apply`/`OK` |
| `gui/windows/connections/*` | `ConnectionsHub` (unified 5-tab overlay) | `USB` (kind combo, list, Rescan/Connect), `BLE` (kind combo, 5s scan, recent retry, Rescan/Connect), `Network` (IP, kind, `Use for GPS`), `Serial GPS` (port, baud, detected list, Rescan/`Mock GPS`/`Disconnect`/Connect), `Driver Library` (list, `Import Drivers`, `Delete Selected` + confirm modal) |
| `gui/windows/{settings, detector_settings}.rs` | `SettingsDialog` (`ViewportShell` modal) | All 9 App sections (`Theme`, `Plotting`, `Importing`, `Scanning`, `GPS & map`, `Optimizer`, `Real-time values`, `Spectrogram`, `Logging`) + new `Layouts` section (`layouts.json` path, reset/export/import) + live-commit `Connected Detectors` schema (`Bool`/`Float`/`Int`/`Choice`/`CalibrationPoly`) + `DiscardSettingsChanges` confirm + `Restart required` info modal |
| `gui/windows/documentation.rs` | `DocumentationWindow` & `BibliographyWindow` (Help viewports) | `CommonMarkViewer`, `WalkDir` TOC sidebar, Bibliography tab/viewport |
| `gui/windows/stubs.rs` | **Remove dead code** | Verified zero live callers outside its own unit test (`Stub`, `StubWindow`) |

---

## File Structure

- **Create:**
  - `frontends/luracs-egui/src/gui/workbench/mod.rs` — `WorkbenchState`, `SelectionContext`, panel focus/open/close, SI Mode transitions, dirty save coordination.
  - `frontends/luracs-egui/src/gui/workbench/layouts.rs` — `PanelId` (20 variants), `WorkspacePreset`, `LayoutStore` (schema v1, 4 built-in presets + locked `SI Mode` with `Measure`, atomic `layouts.json` load/save/reset).
  - `frontends/luracs-egui/src/gui/workbench/viewer.rs` — `WorkbenchTabViewer` (`egui_dock::TabViewer<Tab = PanelId>`).
  - `frontends/luracs-egui/src/gui/workbench/ribbon.rs` — 40 px top instrument ribbon (compact `≡` App Menu with all 35 `MenuBarCommand`s, preset pills + `+ Save As…`/`Reset`, `Ctrl+K` trigger, live telemetry pills).
  - `frontends/luracs-egui/src/gui/workbench/rail.rs` — 42 px left activity rail (hidden in SI Mode).
  - `frontends/luracs-egui/src/gui/workbench/command_palette.rs` — `Ctrl+K` fuzzy command palette (`nucleo-matcher`).
  - `frontends/luracs-egui/src/gui/workbench/connections_hub.rs` — Unified 5-tab Connections Hub (`USB`, `BLE`, `Network`, `Serial GPS`, `Drivers`).
  - `frontends/luracs-egui/src/gui/workbench/inspector.rs` — Contextual Inspector panel (`ROI`, `Spectrum`, `Spectrogram`, `Map`, `Detector`).
- **Modify:**
  - `Cargo.toml`, `frontends/luracs-egui/Cargo.toml` — add `egui_dock = { version = "0.23", features = ["serde"] }`.
  - `frontends/luracs-egui/src/gui/mod.rs`, `frontends/luracs-egui/src/theme_egui.rs` — export `workbench`, add `dock_style_from_theme`.
  - `frontends/luracs-egui/src/app.rs` — replace fixed top/bottom `Split` with `WorkbenchState` + `DockArea`; route SI Mode, menu commands, and panel opens through workbench; preserve OS drag-and-drop, 9-widget theme sync, `ModalShell`, toasts, and 33 ms repaint.
  - `frontends/luracs-egui/src/gui/screens/spectrogram/mod.rs` — render/clear `pending_message` via `ModalShell` (fixes soft-lock bug).
  - `frontends/luracs-egui/src/gui/tabs/isotopics.rs` — route `"View Derivatives"` button to open/focus `PanelId::SpectrumDerivatives` (retaining `DebugViewState::render_contents`).
  - `frontends/luracs-egui/src/gui/windows/{data_library/mod.rs, calibration.rs, resolution.rs, efficiency.rs, deconvolution.rs, peak_features.rs}` — extract embeddable `render_contents(...)` methods (existing `show(...)` delegates to `render_contents`).
  - `frontends/luracs-egui/src/gui/windows/settings.rs` — add `AppSettingsSection::Layouts` (`layouts.json` path, reset/export/import presets).
  - `frontends/luracs-egui/src/gui/windows/mod.rs` & delete `frontends/luracs-egui/src/gui/windows/stubs.rs`.
  - `frontends/luracs-egui/tests/layout_regression.rs` — expand regression suite across all presets, SI Mode, `layouts.json`, ribbon, and `24 pt` font scale.
  - `docs/architecture/{luracs-egui.md, flows/spectrogram-and-map.md}` & `docs/architecture.md`.

---

### Task 1: Add `egui_dock` Dependency & `LayoutStore` (`layouts.json`)

**Files:**
- Modify: `Cargo.toml`, `frontends/luracs-egui/Cargo.toml`, `frontends/luracs-egui/src/gui/mod.rs`
- Create: `frontends/luracs-egui/src/gui/workbench/mod.rs`, `frontends/luracs-egui/src/gui/workbench/layouts.rs`

**Interfaces:**
- Produces:
  - `pub enum PanelId` (20 variants: `Spectrum`, `Spectrogram`, `Map`, `Measure`, `Isotopics`, `SpectrumDerivatives`, `SpectrumRois`, `SpectrogramRois`, `SpectrumInfo`, `DataLibrary`, `Calibration`, `Resolution`, `Efficiency`, `Deconvolution`, `PeakFeatures`, `RealTimeValues`, `Detectors`, `Console`, `SystemLog`, `Inspector`) with `pub const fn title(self) -> &'static str` and `pub const fn closable(self) -> bool`.
  - `pub struct WorkspacePreset { pub id: String, pub name: String, pub built_in: bool, pub locked: bool, pub dock_state: egui_dock::DockState<PanelId> }`.
  - `pub struct LayoutStore` with `layouts_path_from_persistence`, `load_or_default`, `save` (atomic temp-file + rename), `active_preset`, `active_preset_mut`, `select_preset`, `save_current_as`, `rename_user_preset`, `delete_user_preset`, `reset_built_in`, `reset_all_built_ins`.
  - 5 built-in presets: `analysis`, `survey`, `calibration`, `measure`, and `si_mode` (`locked: true`, single `PanelId::Measure` tab).

- [ ] **Step 1: Add `egui_dock` to workspace and `luracs-egui`**
  - Add `egui_dock = { version = "0.23", features = ["serde"] }` to `[workspace.dependencies]` in `Cargo.toml` and `egui_dock = { workspace = true }` to `frontends/luracs-egui/Cargo.toml`.

- [ ] **Step 2: Write failing unit tests in `frontends/luracs-egui/src/gui/workbench/layouts.rs`**
  - `built_in_presets_contain_expected_panels_and_si_mode_uses_measure`: asserts all 5 built-in presets exist, `si_mode.locked == true` and contains only `PanelId::Measure`, and no preset contains duplicate `PanelId`s.
  - `layout_store_round_trip_json_and_user_presets`: creates a user preset via `save_current_as("Dual Lab")`, saves atomically to temp `layouts.json`, reloads with `load_or_default`, and asserts active preset ID, user preset name, and tab membership match.
  - `layout_store_handles_corrupt_json_unknown_panel_and_schema_mismatch`: verifies invalid JSON, unknown `PanelId`, and future `schema_version` fall back cleanly to built-in defaults without panicking.
  - `reset_built_in_restores_factory_dock_state_and_protects_built_ins_from_delete`: verifies `delete_user_preset("analysis")` returns `false` and `reset_built_in("analysis")` restores default tabs after mutation.

- [ ] **Step 3: Run tests to verify RED**
  - Run: `cargo test -p luracs-egui gui::workbench::layouts::tests`
  - Expected: FAIL to compile.

- [ ] **Step 4: Implement `PanelId`, `WorkspacePreset`, 5 built-in presets, and atomic `LayoutStore`**
  - Implement `CURRENT_SCHEMA_VERSION: u32 = 1` and atomic save (`layouts.json.tmp` → `rename`).
  - Export `pub mod workbench;` in `frontends/luracs-egui/src/gui/mod.rs`.

- [ ] **Step 5: Run tests & Clippy, then commit**
  - Run: `cargo test -p luracs-egui gui::workbench::layouts::tests && cargo clippy -p luracs-egui --all-targets -- -D warnings`
  - Commit: `feat(egui): add egui_dock dependency and layouts.json preset store`

---

### Task 2: `WorkbenchTabViewer`, Core Dock Shell & `Spectrogram` Modal Bugfix

**Files:**
- Create: `frontends/luracs-egui/src/gui/workbench/viewer.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/mod.rs`, `frontends/luracs-egui/src/theme_egui.rs`, `frontends/luracs-egui/src/app.rs`, `frontends/luracs-egui/src/gui/screens/spectrogram/mod.rs`, `frontends/luracs-egui/src/gui/tabs/isotopics.rs`

**Interfaces:**
- Consumes: `PanelId`, `LayoutStore` from Task 1.
- Produces:
  - `pub struct WorkbenchState` (`store`, `layouts_path`, `pre_si_preset_id`, `dirty`, `focus_or_open`, `toggle_panel`, `enter_si_mode`, `exit_si_mode`, `save_if_dirty`).
  - `pub fn dock_style_from_theme(ui: &egui::Ui) -> egui_dock::Style` in `theme_egui.rs`.
  - `WorkbenchTabViewer` implementing `egui_dock::TabViewer<Tab = PanelId>` for all 4 screens, 8 dock tabs, and `SpectrumDerivatives`.

- [ ] **Step 1: Write failing unit tests**
  - In `workbench/mod.rs`: `focus_or_open_reuses_existing_tab_without_duplicates`, `si_mode_roundtrip_restores_previous_preset`, and `dock_shell_renders_all_presets_without_panic`.
  - In `screens/spectrogram/tests.rs`: `pending_message_renders_modal_and_clears_on_ok` (proves validation errors no longer soft-lock `has_open_modal()`).

- [ ] **Step 2: Run tests to verify RED**
  - Run: `cargo test -p luracs-egui gui::workbench::tests`
  - Expected: FAIL to compile.

- [ ] **Step 3: Implement `WorkbenchTabViewer`, `dock_style_from_theme`, `app.rs` integration, and `Spectrogram` `pending_message` fix**
  - Wire all 4 screens (`Spectrum`, `Spectrogram`, `Map`, `Measure`), all 8 dock tabs (`Isotopics`, `SpectrumRois`, `SpectrogramRois`, `SpectrumInfo`, `RealTimeValues`, `Detectors`, `Console`, `SystemLog`), and `SpectrumDerivatives` (routing `IsotopicsTab`'s `"View Derivatives"` button to `workbench.focus_or_open(PanelId::SpectrumDerivatives)`).
  - Preserve `app.rs` frame contract: `core.tick`, 9-widget theme sync, OS file drag-and-drop (`dropped_files`), modal input blocking (disabling dock interaction while `ModalShell` is open), `GuiActionQueue`, `render_modals_in_stack`, `Toasts` (max 3, 3500 ms), 33 ms repaint, and immediate command flush.
  - Disable `draggable_tabs`, `show_close_buttons`, and `show_leaf_collapse_buttons` when `active_preset.locked` (`si_mode`).
  - Render and clear `SpectrogramScreen::pending_message` via `ModalShell::new("sg_pending_message_modal", "Spectrogram").primary_label("OK").cancel_label(None)`.
  - Save `layouts.json` on preset switch, dirty layout mutations, and `eframe::App::on_exit`.

- [ ] **Step 4: Run full `luracs-egui` tests & Clippy, then commit**
  - Run: `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets -- -D warnings`
  - Commit: `feat(egui): replace fixed shell split with egui_dock WorkbenchTabViewer`

---

### Task 3: Promote 6 Analytical & Data Library Windows to Dockable Panels

**Files:**
- Modify: `frontends/luracs-egui/src/gui/windows/data_library/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/{calibration.rs, resolution.rs, efficiency.rs, deconvolution.rs, peak_features.rs}`
- Modify: `frontends/luracs-egui/src/gui/workbench/viewer.rs`, `frontends/luracs-egui/src/app.rs`

**Interfaces:**
- Consumes: `WorkbenchState::focus_or_open(PanelId)` from Task 2.
- Produces: `pub fn render_contents(&mut self, ui: &mut egui::Ui, ...)` on all 6 window structs (`DataLibraryWindow`, `CalibrationWindow`, `ResolutionWindow`, `EfficiencyWindow`, `DeconvolutionWindow`, `PeakFeaturesWindow`), keeping all internal tables, forms, plots, file dialogs, and sub-modals (`DataLibrary`'s 5 tabs + 5 `ModalShell`s + 2 mini calibration plots; `Deconvolution`'s `RL`/`ML-EM` + `ProgressBar` + error/confirm modals; `PeakFeatures`'s 5 color-picker rows; `Resolution`'s 3 plot modes; `Efficiency`'s 13-field source form + JSON import/export; `Calibration`'s degree `0..=3` + manual points).

- [ ] **Step 1: Write failing headless tests in `frontends/luracs-egui/src/gui/workbench/viewer.rs`**
  - `promoted_analytical_and_library_panels_render_docked`: opens all 6 promoted `PanelId`s via `focus_or_open`, renders inside `DockArea` at `1280x800` and `800x600`, and asserts positive rects and no panics.

- [ ] **Step 2: Run test to verify RED**
  - Run: `cargo test -p luracs-egui promoted_analytical_and_library_panels_render_docked`
  - Expected: FAIL.

- [ ] **Step 3: Extract `render_contents` on all 6 windows and wire into `WorkbenchTabViewer` & `app.rs`**
  - Existing `ViewportShell`-based `show(...)` methods delegate to `render_contents(...)` so existing window unit tests stay green without duplication.
  - Route `MenuBarCommand::{OpenDataLibrary, OpenCalibration, OpenResolution, OpenEfficiency, OpenDeconvolution, OpenPeakFeatures}` and `GuiAction::OpenDataLibrary(tab)` to `self.workbench.focus_or_open(PanelId::...)`.
  - Keep `ModalShell` sub-dialogs (`DataLibrary`'s 5 modals, `Deconvolution`'s 2 modals) anchored on the current viewport so they work identically whether docked or torn off.

- [ ] **Step 4: Run full `luracs-egui` tests & Clippy, then commit**
  - Run: `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets -- -D warnings`
  - Commit: `feat(egui): promote analytical and data library windows to dockable panels`

---

### Task 4: Unified Top Instrument Ribbon, Left Activity Rail & Status Strip

**Files:**
- Create: `frontends/luracs-egui/src/gui/workbench/ribbon.rs`, `frontends/luracs-egui/src/gui/workbench/rail.rs`
- Modify: `frontends/luracs-egui/src/app.rs`, `frontends/luracs-egui/src/gui/workbench/mod.rs`, `frontends/luracs-egui/src/gui/windows/settings.rs`

**Interfaces:**
- Consumes: `WorkbenchState`, `MenuBarCommand`, `MenuBarViewState` from Tasks 1–2.
- Produces:
  - `pub enum RibbonAction` (`Menu(MenuBarCommand)`, `SelectPreset(String)`, `SavePresetAs(String)`, `ResetActivePreset`, `DeleteUserPreset(String)`, `OpenCommandPalette`, `ToggleConnectionsHub`, `ToggleAcquisition`).
  - `pub fn render_ribbon(ui: &mut egui::Ui, ...) -> Vec<RibbonAction>`
  - `pub fn render_activity_rail(ui: &mut egui::Ui, ...) -> Vec<RailAction>`
  - `AppSettingsSection::Layouts` in `settings.rs` (displays `layouts.json` path, Reset Built-in Presets, Export/Import `layouts.json`).

- [ ] **Step 1: Write failing tests for ribbon, rail, and Settings `Layouts` section**
  - `ribbon_preserves_all_menu_commands_switches_presets_and_shows_telemetry`: renders ribbon at `1280x800` and `800x600`, switches preset pills, verifies telemetry pill (connected device, CPS/μSv/h, GPS dot) fits without clipping.
  - `activity_rail_hidden_in_si_mode_and_toggles_panels`: verifies rail buttons toggle `DataLibrary`, `Detectors`, `Documentation`, `SI Mode`, and `Settings`, and rail is hidden when `active_preset.locked`.

- [ ] **Step 2: Run tests to verify RED**
  - Run: `cargo test -p luracs-egui gui::workbench::ribbon::tests`
  - Expected: FAIL to compile.

- [ ] **Step 3: Implement `ribbon.rs`, `rail.rs`, bottom status strip, and `AppSettingsSection::Layouts`**
  - Mount all 35 `MenuBarCommand`s inside the ribbon's compact `≡` App Menu (`File`, `View`, `Detector`, `Devices`, `Gamma Tools`, `Tools`, `Options`, `Help`) so zero menu entries are lost.
  - Add preset pills + `+` menu (`Save Current Layout As…`, `Reset Active Preset`, user preset delete/rename).
  - Add bottom 26 px `StatusStrip` showing active spectrum summary, calibration state, and active layout name.
  - Add `AppSettingsSection::Layouts` to `settings.rs` alongside the 9 existing app sections + live-commit `Connected Detectors` section.

- [ ] **Step 4: Run full `luracs-egui` tests & Clippy, then commit**
  - Run: `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets -- -D warnings`
  - Commit: `feat(egui): add instrument telemetry ribbon, activity rail, and Layouts settings`

---

### Task 5: Command Palette (`Ctrl+K`) & Unified Connections Hub

**Files:**
- Create: `frontends/luracs-egui/src/gui/workbench/command_palette.rs`, `frontends/luracs-egui/src/gui/workbench/connections_hub.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/mod.rs`, `frontends/luracs-egui/src/app.rs`

**Interfaces:**
- Consumes: `nucleo_matcher`, `MenuBarCommand` (all 35), `PanelId` (all 20), `WorkspacePreset`s, recent files, and existing `windows::connections::{usb, ble, network, serial_gps, driver_library}` views.
- Produces:
  - `pub struct CommandPaletteState` (`open`, `toggle`, `is_open`, `show -> Option<PaletteCommand>`).
  - `pub struct ConnectionsHubState` (`toggle`, `open_tab(ConnectionTab)`, `is_open`, `show`).

- [ ] **Step 1: Write failing unit tests**
  - `command_palette_fuzzy_matches_and_selects_with_keyboard`: queries `"cal"`, asserts `Panel: Calibration` and `Preset: Calibration & QA` rank at top, verifies `ArrowDown` + `Enter` dispatches and `Escape` closes without executing.
  - `connections_hub_renders_all_five_tabs_and_preserves_controls`: renders `Usb`, `Ble` (with 5 s scan + recent retry), `Network` (with `Use for GPS`), `SerialGps` (with `Mock GPS` + `Disconnect`), and `Drivers` (with `Import Drivers` + `Delete Selected` confirm modal).

- [ ] **Step 2: Run tests to verify RED**
  - Run: `cargo test -p luracs-egui gui::workbench::command_palette::tests`
  - Expected: FAIL to compile.

- [ ] **Step 3: Implement `command_palette.rs` and `connections_hub.rs` and wire into `app.rs`**
  - Bind `Ctrl+K` / `Cmd+K` globally (blocked when `ModalShell` is open) to toggle `CommandPaletteState`.
  - Route `MenuBarCommand::{OpenUsb, OpenBluetooth, OpenNetwork, OpenSerialGps, OpenDrivers}` and top-bar detector pill clicks to `ConnectionsHubState::open_tab(...)`.

- [ ] **Step 4: Run full `luracs-egui` tests & Clippy, then commit**
  - Run: `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets -- -D warnings`
  - Commit: `feat(egui): add Ctrl+K command palette and unified 5-tab Connections Hub`

---

### Task 6: Contextual Inspector Panel & `SelectionContext`

**Files:**
- Create: `frontends/luracs-egui/src/gui/workbench/inspector.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/{mod.rs, viewer.rs}`, `frontends/luracs-egui/src/app.rs`

**Interfaces:**
- Produces:
  - `pub enum SelectionContext { None, Spectrum(String), Roi { spectrum: String, roi_tag: String }, Spectrogram(String), Map, Detector(String) }`
  - `pub fn render_inspector(ui: &mut egui::Ui, selection: &SelectionContext, ...)`

- [ ] **Step 1: Write failing unit tests in `frontends/luracs-egui/src/gui/workbench/inspector.rs`**
  - `inspector_renders_all_selection_variants_and_handles_deleted_entities`: renders `Inspector` for every variant including deleted/missing spectrum, ROI, spectrogram, and detector IDs, asserting graceful empty-state rendering and zero panics.

- [ ] **Step 2: Run test to verify RED**
  - Run: `cargo test -p luracs-egui gui::workbench::inspector::tests`
  - Expected: FAIL to compile.

- [ ] **Step 3: Implement `inspector.rs` and wire selection updates**
  - Update `SelectionContext` when selecting an ROI (`RoiEvent::Selected` or clicking a row in `SpectrumRois`), focusing `Spectrum`/`Spectrogram`/`Map`, or selecting a device in `Detectors`.
  - Render contextual controls (ROI fit metrics + `Copy` + `Refit`/`Edit`/`Delete`, Spectrum display toggles + quick jump to Calibration/Derivatives, Spectrogram LUT & controls, Map layer/track options, Detector live telemetry + quick actions + link to Detector Settings) inside `PanelId::Inspector`.

- [ ] **Step 4: Run full `luracs-egui` tests & Clippy, then commit**
  - Run: `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets -- -D warnings`
  - Commit: `feat(egui): add contextual Inspector panel driven by SelectionContext`

---

### Task 7: Dead-Code Cleanup, Full Regression Suite & Architecture Docs

**Files:**
- Delete: `frontends/luracs-egui/src/gui/windows/stubs.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/mod.rs`
- Modify: `frontends/luracs-egui/tests/layout_regression.rs`
- Modify: `docs/architecture/luracs-egui.md`, `docs/architecture.md`, `docs/architecture/flows/spectrogram-and-map.md`

- [ ] **Step 1: Remove unused `windows/stubs.rs`**
  - Delete `frontends/luracs-egui/src/gui/windows/stubs.rs` and remove its `mod stubs;` / `pub use stubs::*;` from `frontends/luracs-egui/src/gui/windows/mod.rs`.

- [ ] **Step 2: Expand `frontends/luracs-egui/tests/layout_regression.rs`**
  - Test all 4 built-in presets (`analysis`, `survey`, `calibration`, `measure`) + locked `si_mode` (`Measure` full-bleed) at `800x600`, `1280x800`, and `1920x1080` (positive non-overlapping rects, no panics).
  - Test `24 pt` large font scale across presets and top ribbon.
  - Test user preset save, `layouts.json` disk round-trip, corrupt `layouts.json` recovery, and factory reset.
  - Test `Ctrl+K` Command Palette, Connections Hub 5 tabs, and modal input-blocking isolation.

- [ ] **Step 3: Update architecture documentation**
  - Update `docs/architecture/luracs-egui.md`, `docs/architecture.md`, and `docs/architecture/flows/spectrogram-and-map.md` to reflect the `egui_dock` workbench, `layouts.json`, 20 dockable panels, ribbon, rail, Command Palette, Connections Hub, and Inspector.
  - Validate all relative Markdown links, balanced code fences, and Mermaid syntax (no raw `<T>` tags, no `;` in `sequenceDiagram`/`stateDiagram-v2`, quoted special-character labels).

- [ ] **Step 4: Run full workspace verification and commit**
  - Run: `cargo test --workspace && cargo clippy -p luracs-egui --all-targets -- -D warnings`
  - Expected: All tests pass, 0 warnings.
  - Commit: `test(egui): add workbench regression suite, remove dead stubs, and update architecture docs`
