# Unified `craft-ui-widgets` Visual Standard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate 100% of raw `egui` interactive controls and bespoke chrome across `frontends/luracs-egui` by migrating every button, toggle, checkbox, radio, single-line/multiline text field, progress bar, event log, document tab strip, empty state, and data table directly onto `craft-ui-widgets` using Craft's default pill button shape — with **zero new adapter/wrapper functions**.

**Architecture:** Every call site invokes `craft_ui_widgets::{buttons::Button, choice::{Checkbox, Radio, RadioGroup}, display::Progress, text::TextField}` directly with `craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _}` and `craft_theme::{Variant, variant::{Emphasis, Tone}}`. High-level views (`SystemLogTab`, `SpectrumScreen` tabs, empty states, and 6 data tables) adopt `craft_ui_widgets::{list::EventLog, tabs::DocumentTabs, notices::Notice, table::Table}` directly. A workspace integration test guards against future raw `egui` control regressions.

**Tech Stack:** Rust 2024, `eframe`/`egui 0.38.1`, `craft-ui-widgets`, `craft-ui-contract`, `craft-theme`, `craft-behavior`, `egui_kittest`.

**Spec:** `docs/superpowers/specs/2026-12-17-egui-craft-ui-unification-design.md`

> **Note on multiline text fields:** `craft_ui_widgets::text::TextField` natively supports multiline via `.lines(n).wraps()` (and `.read_only(true)` via `Props`), eliminating the previously noted Craft gap. All 3 `egui::TextEdit::multiline` sites migrate directly onto `craft_ui_widgets::text::TextField`.

## Global Constraints

- **Direct Craft calls only:** Call `craft_ui_widgets::*` directly at every call site — do **not** add new wrapper/adapter functions in `gui/widgets/craft.rs`.
- Zero raw `egui` interactive controls in non-test `frontends/luracs-egui/src/` (`ui.button`, `egui::Button::new`, `ui.small_button`, `ui.checkbox`, `egui::Checkbox::`, `ui.radio_value`, `ui.radio`, `ui.selectable_label`, `ui.toggle_value`, `TextEdit::singleline`, `TextEdit::multiline`, `egui::Slider::new`, `egui::ProgressBar::new`).
- All buttons use Craft's default pill shape and follow the spec's semantic `Variant` table (`PRIMARY`, `SECONDARY`, `Soft`+`Bad`, `DANGER`, `Soft`+`Accent` / `GHOST`, `IconButton`).
- `luracs-core` remains 100% `egui`-free; domain renderers (`rsplot`, `walkers`, `egui_commonmark`, `egui_histogram_lut`) stay untouched.
- Every task passes `cargo clippy --workspace --lib --bins --no-deps -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`, `cargo test -p luracs-egui --lib`, and `RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression`.
- Atomic Conventional Commits after each verified task; never push to a remote.

## Review Focus

- **Disabled control interactivity:** Disabled `craft_ui_widgets::buttons::Button` / `Checkbox` / `TextField` must use `.disabled(true)` (via `Props`) so they remain visibly muted and ignore clicks, rather than relying on `ui.add_enabled(...)` wrapping an enabled Craft widget (pinned in Task 1).
- **Toolbar vertical height stability:** Replacing raw `egui` buttons/toggles inside `gui/layout.rs::toolbar` must not re-introduce the full-pane vertical expansion regression or clip pill borders at Compact (`24.0`) and Comfortable (`28.0`) densities (pinned in Task 1).
- **Read-only multiline / remarks fields:** Read-only multiline fields (`isotopics.rs`, `spectrogram/mod.rs`) must use `.read_only(true)` so text stays selectable/scrollable without mutating backing state, while editable remarks (`measure.rs`) commit edits on typing/blur (pinned in Task 4).
- **Tri-state select-all checkbox:** `form_grid::select_all_checkbox` must distinguish `0/N` (unchecked), `1..N/N` (mixed/indeterminate), and `N/N` (checked) via `craft_ui_widgets::choice::Checkbox` + `craft_behavior::Mixed` and emit `Some(true)` / `Some(false)` on click (pinned in Task 4).
- **Empty & single-row table / log / tab-strip states:** `EventLog`, `DocumentTabs`, and `table::Table` must render cleanly with 0 rows/tabs, 1 row/tab, and sorted/filtered rows without panicking or losing row selection/close callbacks (pinned in Tasks 5 & 6).

---

### Task 1: Phase A.1 — Direct Craft Pill Buttons & Toggles in `chrome.rs`, `workbench/`, and `widgets/`

**Files:**
- Modify: `frontends/luracs-egui/src/gui/chrome.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/ribbon.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/inspector.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/connections_hub.rs`
- Modify: `frontends/luracs-egui/src/gui/widgets/spectrum_plot.rs`
- Modify: `frontends/luracs-egui/src/gui/widgets/roi_view.rs`

**Interfaces:**
- Consumes: `craft_ui_widgets::buttons::Button`, `craft_ui_contract::contract::{Props as _, Show as _}`, `craft_theme::{Variant, variant::{Emphasis, Tone}}`.
- Produces: Zero raw button/toggle calls in `chrome.rs`, `workbench/*`, `widgets/{spectrum_plot,roi_view}.rs`.

- [ ] **Step 1: Replace all `ui.button`, `egui::Button::new`, `ui.small_button`, `ui.selectable_label`, and `ui.toggle_value` in the 6 target files with direct `craft_ui_widgets::buttons::Button` calls**

Apply the spec's semantic mapping:
- Primary CTAs (`Start`, `Connect`, `Apply`, `Add`) → `Button::new(label).variant(Variant::PRIMARY).disabled(!enabled).show(ui)`
- Standard actions (`Reset Zoom`, `Unlock y-axis`, `Add ROI`, `Open…`, `Calibration`, `Derivatives`) → `Button::new(label).variant(Variant::SECONDARY).disabled(!enabled).show(ui)`
- Destructive toolbar/panel actions (`Stop`, `Disconnect`, `Delete`, `Clear`) → `Button::new(label).variant(Variant::look(Emphasis::Soft, Tone::Bad)).disabled(!enabled).show(ui)`
- Stateful toggles (`Log`, `CPS`, `Cursor`, filter chips) → `Button::new(label).variant(if active { Variant::look(Emphasis::Soft, Tone::Accent) } else { Variant::GHOST }).show(ui)`

- [ ] **Step 2: Add/verify unit tests for disabled Craft button click-ignoring and toolbar height stability**

Verify with `egui_kittest` (`with_context_setup(crate::app::install_craft_runtime)`) that disabled buttons do not fire clicks and `layout_regression` passes at both Compact and Comfortable densities.

- [ ] **Step 3: Run tests and clippy**

Run:
```bash
cargo test -p luracs-egui --lib
RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression
cargo clippy -p luracs-egui --lib --no-deps -- -D warnings
```
Expected: All unit tests and all 15 `layout_regression` tests PASS (0 warnings).

- [ ] **Step 4: Commit**

```bash
git add frontends/luracs-egui/src/gui/chrome.rs frontends/luracs-egui/src/gui/workbench/ frontends/luracs-egui/src/gui/widgets/spectrum_plot.rs frontends/luracs-egui/src/gui/widgets/roi_view.rs
git commit -m "refactor(egui): migrate chrome, workbench, and plot widgets to direct Craft pill buttons"
```

---

### Task 2: Phase A.2 — Direct Craft Pill Buttons & Toggles in `screens/` and `tabs/`

**Files:**
- Modify: `frontends/luracs-egui/src/gui/screens/plot.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/measure.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/map/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/map/tiles.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/spectrogram/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/console.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/detectors.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/isotopics.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrogram_rois.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrum_info.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrum_rois.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/system_log.rs`

**Interfaces:**
- Consumes: `craft_ui_widgets::buttons::Button`, `craft_ui_contract::contract::{Props as _, Show as _}`, `craft_theme::{Variant, variant::{Emphasis, Tone}}`.
- Produces: Zero raw button/toggle calls across `gui/screens/` and `gui/tabs/`.

- [ ] **Step 1: Replace all `ui.button`, `egui::Button::new`, `ui.small_button`, `ui.selectable_label`, and `ui.toggle_value` in the 12 files directly with `craft_ui_widgets::buttons::Button`**

Ensure destructive toolbar actions (`Clear ROIs`, `Clear`, `Remove`, `Disconnect`) use `Variant::look(Emphasis::Soft, Tone::Bad)`, primary CTAs (`Start`, `Auto Set Emissions`, `Search peaks`, `Save`) use `Variant::PRIMARY`, standard actions (`ROI Info`, `Export to CSV`, `View Derivatives`) use `Variant::SECONDARY`, and stateful toggles (`CPS`, mode chips, row selection toggles) use `Emphasis::Soft` + `Tone::Accent` / `Variant::GHOST`. Use `.disabled(!enabled)` instead of `ui.add_enabled`.

- [ ] **Step 2: Run tests and clippy**

Run:
```bash
cargo test -p luracs-egui --lib
RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression
cargo clippy -p luracs-egui --lib --no-deps -- -D warnings
```
Expected: PASS (0 warnings).

- [ ] **Step 3: Commit**

```bash
git add frontends/luracs-egui/src/gui/screens/ frontends/luracs-egui/src/gui/tabs/
git commit -m "refactor(egui): migrate screens and tabs to direct Craft pill buttons and toggles"
```

---

### Task 3: Phase A.3 — Direct Craft Pill Buttons & Toggles in `windows/`

**Files:**
- Modify: `frontends/luracs-egui/src/gui/windows/calibration.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/connections/ble.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/connections/network.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/connections/serial_gps.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/connections/usb.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/data_library/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/data_library/tabs.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/deconvolution.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/detector_settings.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/documentation.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/efficiency.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/peak_features.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/resolution.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/settings/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/settings/sections.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/settings/shortcuts.rs`

**Interfaces:**
- Consumes: `craft_ui_widgets::buttons::Button`, `craft_ui_contract::contract::{Props as _, Show as _}`, `craft_theme::{Variant, variant::{Emphasis, Tone}}`.
- Produces: Zero raw button/toggle calls across `gui/windows/`.

- [ ] **Step 1: Replace all `ui.button`, `egui::Button::new`, `ui.small_button`, `ui.selectable_label`, and `ui.toggle_value` in all 16 files directly with `craft_ui_widgets::buttons::Button`**

Apply the semantic `Variant` table (`PRIMARY` for `Fit`, `Apply`, `Save`, `Connect`, `Run`; `SECONDARY` for `Cancel`, `Close`, `Export`, `Import`, `Edit`, `Load`, `Scan`, `Reset`; `Soft`+`Bad` for `Delete`, `Clear`, `Disconnect`; `Soft`+`Accent` / `GHOST` for tab/section/row toggles).

- [ ] **Step 2: Run tests and clippy**

Run:
```bash
cargo test -p luracs-egui --lib
RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression
cargo clippy -p luracs-egui --lib --no-deps -- -D warnings
```
Expected: PASS (0 warnings).

- [ ] **Step 3: Commit**

```bash
git add frontends/luracs-egui/src/gui/windows/
git commit -m "refactor(egui): migrate secondary windows to direct Craft pill buttons and toggles"
```

---

### Task 4: Phase B — Direct Craft Checkboxes, Radios, TextFields (Single & Multiline), and Progress Bars

**Files:**
- Modify: `frontends/luracs-egui/src/gui/widgets/form_grid.rs` (`select_all_checkbox` → `craft_ui_widgets::choice::Checkbox` with `craft_behavior::Mixed`)
- Modify: `frontends/luracs-egui/src/gui/widgets/spectrum_plot.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/inspector.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/ribbon.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/map/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/map/tiles.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/measure.rs` (checkboxes, singleline, multiline `self.remark`, `ProgressBar`)
- Modify: `frontends/luracs-egui/src/gui/screens/spectrogram/dialogs.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/spectrogram/mod.rs` (including read-only multiline)
- Modify: `frontends/luracs-egui/src/gui/tabs/console.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/isotopics.rs` (including read-only multiline)
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrum_rois.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/system_log.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/calibration.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/connections/{network,serial_gps}.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/data_library/{mod,tabs}.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/deconvolution.rs` (`ProgressBar`, checkboxes, singleline)
- Modify: `frontends/luracs-egui/src/gui/windows/detector_settings.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/efficiency.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/peak_features.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/resolution.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/settings/{sections,shortcuts}.rs`

**Interfaces:**
- Consumes: `craft_ui_widgets::{choice::{Checkbox, Radio, RadioGroup}, text::TextField, display::Progress}`, `craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _}`, `craft_behavior::Mixed`.
- Produces: Zero raw `ui.checkbox`, `egui::Checkbox::`, `ui.radio_value`, `ui.radio`, `TextEdit::singleline`, `TextEdit::multiline`, `egui::ProgressBar::new` across all non-test files in `frontends/luracs-egui/src/`.

- [ ] **Step 1: Update `form_grid::select_all_checkbox` to use `craft_ui_widgets::choice::Checkbox` with tri-state `Mixed` binding and add/verify unit tests**

Test `0/5` (unchecked), `2/5` (mixed), and `5/5` (checked) under `egui_kittest` with `install_craft_runtime`.

- [ ] **Step 2: Migrate all remaining checkboxes, radios, text fields (single-line & multiline), and progress bars directly onto `craft_ui_widgets`**

- Checkboxes: `Checkbox::new(Bind::bound(&mut flag)).label(text).show(ui)`
- Radios: `RadioGroup::new(group_label, Bind::bound(&mut current)).show(ui, |ui| { Radio::new(val).label(text).show(ui); })`
- Single-line text: `TextField::new(label, Bind::bound(&mut text)).placeholder(...).show(ui)` (and `TextField::search(...)` for filter/search boxes)
- Multiline text: `TextField::new(label, Bind::bound(&mut text)).lines(n).wraps().read_only(true).show(ui)` for read-only detail views (`isotopics.rs`, `spectrogram/mod.rs`) and `.read_only(false)` for `measure.rs` (`self.remark`)
- Progress bars: `Progress::new(fraction).label(text).show(ui)` in `deconvolution.rs` and `measure.rs`

- [ ] **Step 3: Run full `luracs-egui` test suite and clippy**

Run:
```bash
cargo test -p luracs-egui --lib
RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression
cargo clippy -p luracs-egui --lib --no-deps -- -D warnings
```
Expected: PASS (0 warnings).

- [ ] **Step 4: Commit**

```bash
git add frontends/luracs-egui/src/
git commit -m "refactor(egui): migrate checkboxes, radios, text fields, and progress bars directly to craft-ui-widgets"
```

---

### Task 5: Phase C — Upgrade High-Level Craft Views (`EventLog`, `DocumentTabs`, `Notice` Empty States)

**Files:**
- Modify: `frontends/luracs-egui/src/gui/tabs/system_log.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/plot.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/inspector.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrum_rois.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrum_info.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrogram_rois.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/detectors.rs`

**Interfaces:**
- Consumes: `craft_ui_widgets::list::{EventLog, EventList, LogEvent, EventLevel}`, `craft_ui_widgets::tabs::{DocumentTabs, DocumentTab}`, `craft_ui_widgets::notices::{Notice, NoticeLayout, NoticeAction, NoticeIcon}`.
- Produces: Native Craft event log, document tab strip, and centred empty-state notices across the workbench.

- [ ] **Step 1: Upgrade `SystemLogTab` (`gui/tabs/system_log.rs`) onto `craft_ui_widgets::list::{EventLog, EventList}`**

Map `LogBuffer` entries into `LogEvent` (`EventLevel::{Info, Warning, Error}`), keep search/clear actions using direct Craft controls, and verify 0-entry and multi-level rendering in unit tests.

- [ ] **Step 2: Upgrade `SpectrumScreen` tabbed mode (`gui/screens/plot.rs`) onto `craft_ui_widgets::tabs::DocumentTabs`**

Replace the manual `ScrollArea` tab button loop with `DocumentTab<String>` items (`closable(true)`), wiring active-tab selection and close actions back to `SpectrumManager`. Verify 1-tab and multi-tab selection/close in unit tests.

- [ ] **Step 3: Upgrade empty states onto `craft_ui_widgets::notices::Notice` (`NoticeLayout::Centred`)**

Replace manual centered empty-state frames in `plot.rs` (`No spectra loaded` with `Import Spectrum…`, `Open Data Library`, `Connect Detector…` actions), `inspector.rs` (`No selection`), `spectrum_rois.rs` (`No ROIs`), `spectrum_info.rs`, `spectrogram_rois.rs`, and `detectors.rs` with `Notice` using `NoticeLayout::Centred`.

- [ ] **Step 4: Run tests and clippy**

Run:
```bash
cargo test -p luracs-egui --lib
RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression
cargo clippy -p luracs-egui --lib --no-deps -- -D warnings
```
Expected: PASS (0 warnings).

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/tabs/ frontends/luracs-egui/src/gui/screens/plot.rs frontends/luracs-egui/src/gui/workbench/inspector.rs
git commit -m "refactor(egui): adopt Craft EventLog, DocumentTabs, and Centred Notice empty states"
```

---

### Task 6: Phase D — Migrate Data Tables onto `craft_ui_widgets::table::Table`

**Files:**
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrum_rois.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrogram_rois.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrum_info.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/detectors.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/data_library/tabs.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/peak_features.rs`
- Modify: `frontends/luracs-egui/src/gui/widgets/table_sort.rs`

**Interfaces:**
- Consumes: `craft_ui_widgets::table::{Table, sort_rows}`, `craft_behavior::ColumnSpec`.
- Produces: All 6 tabular views rendered via `craft_ui_widgets::table::Table` with Craft headers, sorting, hover/selection chrome, and zero raw `egui` header buttons in `table_sort.rs`.

- [ ] **Step 1: Migrate `spectrum_rois.rs`, `spectrogram_rois.rs`, `spectrum_info.rs`, and `detectors.rs` onto `craft_ui_widgets::table::Table`**

Define `ColumnSpec` per table, bind sort state via `sort_rows`, and wire row click/selection and inline action buttons (direct Craft `Button`/`IconButton`).

- [ ] **Step 2: Migrate `data_library/tabs.rs` and `peak_features.rs` onto `craft_ui_widgets::table::Table` and prune superseded header button chrome in `table_sort.rs`**

Remove the raw `ui.button` header helper from `table_sort.rs` once all callers use `table::Table`.

- [ ] **Step 3: Verify empty, single-row, and sorted table tests + `layout_regression`**

Run:
```bash
cargo test -p luracs-egui --lib
RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression
cargo clippy -p luracs-egui --lib --no-deps -- -D warnings
```
Expected: PASS (0 warnings).

- [ ] **Step 4: Commit**

```bash
git add frontends/luracs-egui/src/gui/tabs/ frontends/luracs-egui/src/gui/windows/data_library/tabs.rs frontends/luracs-egui/src/gui/windows/peak_features.rs frontends/luracs-egui/src/gui/widgets/table_sort.rs
git commit -m "refactor(egui): migrate data tables to craft_ui_widgets::table::Table"
```

---

### Task 7: Phase E — Regression Guard Test, Spec/Architecture Docs Sync, and Full Gate

**Files:**
- Create: `frontends/luracs-egui/tests/no_raw_egui_controls.rs`
- Modify: `docs/superpowers/specs/2026-12-17-egui-craft-ui-unification-design.md` (note multiline resolved via `TextField::lines().wraps()`)
- Modify: `docs/architecture/luracs-egui.md` (sync unified Craft widget & view architecture)

**Interfaces:**
- Consumes: All non-test `.rs` files in `frontends/luracs-egui/src/`.
- Produces: Automated CI-enforced guard test `no_raw_egui_controls` and updated architecture documentation.

- [ ] **Step 1: Write `frontends/luracs-egui/tests/no_raw_egui_controls.rs`**

Scan every `.rs` file under `frontends/luracs-egui/src/` (excluding `tests.rs`, `tests/`, and `#[cfg(test)] mod tests { ... }` blocks using brace-depth tracking) and assert zero occurrences of:
- `ui.button(`, `egui::Button::new(`, `ui.small_button(`
- `ui.selectable_label(`, `ui.toggle_value(`
- `ui.checkbox(`, `egui::Checkbox::`
- `ui.radio_value(`, `ui.radio(`
- `TextEdit::singleline(`, `TextEdit::multiline(`
- `egui::Slider::new(`, `egui::ProgressBar::new(`

- [ ] **Step 2: Run the regression guard test**

Run: `cargo test -p luracs-egui --test no_raw_egui_controls`
Expected: PASS (0 violations).

- [ ] **Step 3: Sync `docs/superpowers/specs/2026-12-17-egui-craft-ui-unification-design.md` and `docs/architecture/luracs-egui.md`**

Validate all relative Markdown links and Mermaid syntax per workspace rules.

- [ ] **Step 4: Run full workspace verification gate**

Run:
```bash
cargo clippy --workspace --lib --bins --no-deps -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo test --doc --workspace
cargo test -p luracs-egui --lib
RUST_MIN_STACK=8388608 cargo test -p luracs-egui --test layout_regression
cargo test -p luracs-egui --test no_raw_egui_controls
```
Expected: All commands PASS with 0 warnings and 0 failures.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/tests/no_raw_egui_controls.rs docs/superpowers/specs/2026-12-17-egui-craft-ui-unification-design.md docs/architecture/luracs-egui.md
git commit -m "test(egui): add no_raw_egui_controls guard and sync architecture docs"
```
