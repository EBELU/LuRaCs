# Shared UI Abstraction for `luracs-egui` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a zero-dependency shared UI abstraction (`gui::layout`, `gui::chrome`, and `gui::widgets` upgrades) in `frontends/luracs-egui` and iteratively migrate the main shell, all 4 screens, all 8 bottom tabs, all 15 secondary viewports, and all in-viewport modals so nothing inside any window is movable and the entire UI scales proportionally with window size and `font_size`.

**Architecture:** Composable pure-egui primitives (`Split`, `UiMetrics`, `Grid2x2`, `Toolbar`, `DataTable`, `FormGrid`) paired with a single viewport/modal gateway (`ViewportShell`, `ModalShell`, `FooterBar`, `StatusStrip`) that eliminates raw `show_viewport_immediate`, `egui::Window`, and draggable `Panel::*::resizable(true)` calls across `luracs-egui`. Migration runs in 4 iterative phases, with an explicit cohesion checkpoint at the end of every phase to re-verify prior work against newly migrated surfaces.

**Tech Stack:** Rust 2024, `eframe 0.38.0` (`egui`, `wgpu`), `rsplot`, `walkers`, `egui_histogram_lut`, `egui_commonmark`, `egui_kittest 0.38.0`.

**Spec:** `docs/superpowers/specs/2026-12-13-egui-shared-ui-abstraction-design.md`

## Global Constraints

- Scope is `frontends/luracs-egui` only; never modify `frontends/luracs-mobile` or `frontends/luracs-headless`.
- Zero new crate dependencies; never modify `Cargo.toml` or `Cargo.lock` (the user has pre-existing local edits in `Cargo.lock` and `frontends/luracs-egui/Cargo.toml` that must remain unstaged and untouched).
- Nothing inside any window is movable: zero `Panel::*::resizable(true)` on internal panels, zero `Window::movable(true)` on modals.
- Single viewport/modal gateway: zero `show_viewport_immediate` or `ViewportBuilder` calls outside `gui::chrome` and `lib.rs` (root window); zero raw `egui::Window` modals outside `gui::chrome`.
- Must pass `cargo test -p luracs-egui` and `cargo clippy -p luracs-egui --all-targets` under workspace strict lints (`complexity`, `correctness`, `nursery`, `perf`, `style`, `suspicious` = `deny`).
- Keep `eframe::NativeOptions::persistence_path` for OS window geometry; `layout::Split` never reads or writes `egui::Memory` splitter state.
- Atomic Conventional Commits after each verified task; never push to remote.

## Review Focus

1. **Viewport shrunk below sum of pane minimums (`800×600` or `400×300` at `font_size = 24.0`):** `Split` must shrink flexibly without panicking, producing `<= 0` or `NaN` rects, or overlapping adjacent panes — pinned in Task 1 and Task 11 tests.
2. **Stale persisted egui panel state on existing user machines:** Old `top_area` / `spectrogram_top_plot` heights in `persistence_file` must have zero effect on the new proportional splits — pinned in Task 4 and Task 5 tests.
3. **Nested `Escape` / `Enter` precedence when a modal is open inside a secondary viewport:** `Escape` dismisses only the topmost modal without closing the parent viewport; `Enter` is disabled on destructive confirmation modals — pinned in Task 2 and Task 10 tests.
4. **Live `font_size` change (`14.0` → `24.0`) while a `WindowPolicy::Fixed` dialog is open:** `ViewportShell` must rescale the fixed viewport via `ViewportCommand::InnerSize`, wrap `FooterBar` if narrow, and keep all buttons inside the visible viewport — pinned in Task 2 and Task 11 tests.
5. **Bottom dock collapse/expand round-trip & SI-mode interaction:** Toggling collapse off/on and toggling SI-mode must preserve the active bottom tab and never trap the dock collapsed or crush the primary workspace — pinned in Task 4 tests.

---

## File Structure

- **Create:**
  - `frontends/luracs-egui/src/gui/layout.rs` — `UiMetrics`, `SizeSpec`, `ScrollMode`, `Split`, `Grid2x2`, `Toolbar`, and pure unit tests for rect allocation.
  - `frontends/luracs-egui/src/gui/chrome.rs` — `WindowPolicy`, `ViewportShell`, `FooterBar`, `StatusLevel`, `StatusStrip`, `ModalShell`, `ModalResponse`, and `egui_kittest` tests.
  - `frontends/luracs-egui/src/gui/widgets/form_grid.rs` — `FormGrid` (2-col / 4-col aligned form helper) and `DataTable` (`ScrollArea::both()` + select-all header + `MISSING_VALUE = "—"`).
  - `frontends/luracs-egui/tests/layout_regression.rs` — Phase 4 multi-resolution (`800×600`, `1280×800`, `1920×1080`) and large-font (`24.0px`) `egui_kittest` regression suite.
- **Modify:**
  - `frontends/luracs-egui/src/gui/mod.rs`, `widgets/mod.rs`, `widgets/table_sort.rs`, `widgets/modals.rs`, `widgets/roi_view.rs`, `widgets/spectrum_plot.rs`
  - `frontends/luracs-egui/src/app.rs`
  - `frontends/luracs-egui/src/gui/screens/{plot.rs, measure.rs, map/mod.rs, map/tiles.rs, spectrogram/mod.rs, spectrogram/plots.rs, spectrogram/dialogs.rs}`
  - `frontends/luracs-egui/src/gui/tabs/{isotopics.rs, spectrogram_rois.rs, real_time_values.rs, spectrum_rois.rs, console.rs, system_log.rs, spectrum_info.rs, detectors.rs}`
  - `frontends/luracs-egui/src/gui/windows/{calibration.rs, resolution.rs, efficiency.rs, settings.rs, documentation.rs, deconvolution.rs, peak_features.rs, stubs.rs, data_library/mod.rs, data_library/tabs.rs, data_library/modals.rs, connections/mod.rs, connections/usb.rs, connections/ble.rs, connections/network.rs, connections/serial_gps.rs, connections/driver_library.rs}`

---

## Phase 1: Core Primitives, Main Shell & 4 Main Screens

### Task 1: Build `gui::layout` Proportional Layout Primitives

**Files:**
- Create: `frontends/luracs-egui/src/gui/layout.rs`
- Modify: `frontends/luracs-egui/src/gui/mod.rs`

**Interfaces:**
- Produces:
  - `pub struct UiMetrics { pub em: f32, pub row_h: f32, pub gap: egui::Vec2 }` with `UiMetrics::from_ui(ui: &egui::Ui) -> Self`, `em(&self, n: f32) -> f32`, `clamp_em(&self, n: f32, min_px: f32, max_px: f32) -> f32`
  - `pub enum SizeSpec { Fixed(f32), Fraction { ratio: f32, min: f32, max: Option<f32> }, Fill { min: f32 } }`
  - `pub enum ScrollMode { None, Vertical, Both }`
  - `pub fn solve_axis(available: f32, gap: f32, specs: &[SizeSpec]) -> Vec<f32>`
  - `pub struct Split` with `Split::horizontal(id: impl std::hash::Hash) -> Self`, `Split::vertical(id: impl std::hash::Hash) -> Self`, `gap(self, gap: f32) -> Self`, `pane(self, spec: SizeSpec, scroll: ScrollMode, body: impl FnOnce(&mut egui::Ui) + 'a) -> Self`, `show(self, ui: &mut egui::Ui)`
  - `pub fn grid_2x2(ui: &mut egui::Ui, id: impl std::hash::Hash, cells: [impl FnMut(&mut egui::Ui); 4])` (or 4 closures)
  - `pub fn toolbar(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) -> egui::Response`

- [ ] **Step 1: Write failing unit tests for `solve_axis` in `frontends/luracs-egui/src/gui/layout.rs`**

Pin these exact cases:
- `solve_axis_fixed_fraction_fill`: `available = 1000.0`, `gap = 8.0`, `[Fixed(200.0), Fraction { ratio: 0.22, min: 100.0, max: Some(220.0) }, Fill { min: 160.0 }]` -> `[200.0, 216.48, 567.52]` (sum + 16.0 == 1000.0).
- `solve_axis_clamps_fraction_min_and_max`: `available = 2000.0` caps fraction at `max = 220.0`; `available = 400.0` floors fraction at `min = 100.0`.
- `solve_axis_deficit_never_collapses_or_overflows` *(Review Focus #1)*: `available = 300.0`, `gap = 8.0`, `[Fixed(200.0), Fraction { ratio: 0.3, min: 180.0, max: None }, Fill { min: 160.0 }]` -> every pane `> 0.0`, finite, and `sum + 2*gap <= 300.0 + 1e-3`.
- `solve_axis_zero_available_is_safe`: `available = 0.0` -> all panes `0.0`, no NaN/panic.

- [ ] **Step 2: Export `pub mod layout;` in `frontends/luracs-egui/src/gui/mod.rs` and run tests to confirm failure**

Run: `cargo test -p luracs-egui gui::layout`
Expected: FAIL (unimplemented / missing symbols).

- [ ] **Step 3: Implement `UiMetrics`, `SizeSpec`, `ScrollMode`, `solve_axis`, `Split`, `grid_2x2`, and `toolbar` in `frontends/luracs-egui/src/gui/layout.rs`**

Implementation notes:
- `UiMetrics::from_ui` uses `ui.text_style_height(&egui::TextStyle::Body).max(10.0)`.
- `solve_axis` deducts `(n - 1) * gap` (clamped at `0.0`), resolves `Fixed` and clamped `Fraction` first, distributes remainder evenly across `Fill` panes floored at `min`, and when total exceeds usable space shrinks flexible panes (`Fill` then `Fraction` above floor) first before proportionally scaling all panes to fit.
- `Split::show` allocates `ui.available_rect_before_wrap()`, renders each pane in `ui.scope_builder(egui::UiBuilder::new().max_rect(pane_rect), ...)` with `ui.set_clip_rect(pane_rect.intersect(ui.clip_rect()))`, wrapping in `ScrollArea::vertical()` / `ScrollArea::both()` with `auto_shrink([false, false])` per `ScrollMode`. Never uses `egui::Panel::resizable`.
- `toolbar` wraps `ui.horizontal_wrapped(...)` with standard spacing.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-egui gui::layout && cargo clippy -p luracs-egui --all-targets`
Expected: All `gui::layout` tests PASS, zero clippy warnings.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/layout.rs frontends/luracs-egui/src/gui/mod.rs
git commit -m "feat(egui): add non-movable proportional layout primitives in gui::layout"
```

---

### Task 2: Build `gui::chrome` Single Viewport & Modal Gateway

**Files:**
- Create: `frontends/luracs-egui/src/gui/chrome.rs`
- Modify: `frontends/luracs-egui/src/gui/mod.rs`

**Interfaces:**
- Consumes: `crate::gui::layout::UiMetrics`
- Produces:
  - `pub enum WindowPolicy { Resizable { default: [f32; 2], min: [f32; 2] }, Fixed { base_size: [f32; 2] } }`
  - `pub enum StatusLevel { Info, Warning, Error }`
  - `pub struct StatusMessage<'a> { pub level: StatusLevel, pub text: &'a str }`
  - `pub struct FooterButton<'a> { pub label: &'a str, pub enabled: bool, pub id: &'a str }`
  - `pub struct FooterAction { pub clicked_id: Option<String> }` (or typed callback closures `left: impl FnOnce(&mut egui::Ui)`, `right: impl FnOnce(&mut egui::Ui)`)
  - `pub struct ViewportShell<'a>` with `ViewportShell::new(id: &'a str, title: &'a str, policy: WindowPolicy) -> Self`, `.status(Option<StatusMessage<'a>>)`, `.dirty(bool)`, `.modal_open(bool)`, `.show(ui: &egui::Ui, body: impl FnMut(&mut egui::Ui), footer_left: impl FnMut(&mut egui::Ui), footer_right: impl FnMut(&mut egui::Ui)) -> ViewportOutcome` (returning `close_requested: bool`)
  - `pub struct ModalShell<'a>` with `ModalShell::new(id: &'a str, title: &'a str) -> Self`, `.max_width(f32)`, `.destructive(bool)`, `.primary_label(&'a str)`, `.cancel_label(Option<&'a str>)`, `.show(ui: &egui::Ui, body: impl FnOnce(&mut egui::Ui)) -> ModalOutcome` (`None`, `Confirmed`, `Cancelled`)
  - `pub fn render_footer_bar(ui: &mut egui::Ui, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui))`

- [ ] **Step 1: Write failing `egui_kittest` tests in `frontends/luracs-egui/src/gui/chrome.rs`**

Pin these exact behaviors:
- `modal_shell_escape_cancels_and_enter_confirms_non_destructive` *(Review Focus #3)*: Pressing `Escape` returns `ModalOutcome::Cancelled`; pressing `Enter` on a non-destructive modal returns `ModalOutcome::Confirmed`.
- `modal_shell_destructive_ignores_enter` *(Review Focus #3)*: Pressing `Enter` when `.destructive(true)` returns `ModalOutcome::None` (explicit button click still returns `ModalOutcome::Confirmed`).
- `viewport_shell_escape_respects_modal_open_and_dirty` *(Review Focus #3)*: When `modal_open = true`, `Escape` does NOT set `close_requested = true`; when `modal_open = false && !dirty`, `Escape` sets `close_requested = true`.
- `fixed_policy_scales_with_font_size` *(Review Focus #4)*: `WindowPolicy::Fixed { base_size: [400.0, 200.0] }.scaled_size(24.0)` returns `[400.0 * (24.0/14.0), 200.0 * (24.0/14.0)]` clamped to reasonable bounds; at `14.0` returns `[400.0, 200.0]`.
- `footer_bar_wraps_without_clipping_on_narrow_width` *(Review Focus #4)*: Rendering `render_footer_bar` inside a `220px` wide container keeps both left and right buttons inside the container's horizontal bounds.

- [ ] **Step 2: Export `pub mod chrome;` in `frontends/luracs-egui/src/gui/mod.rs` and run tests to confirm failure**

Run: `cargo test -p luracs-egui gui::chrome`
Expected: FAIL.

- [ ] **Step 3: Implement `gui::chrome` in `frontends/luracs-egui/src/gui/chrome.rs`**

Key details:
- `ViewportShell::show` is the single gateway to `ui.ctx().show_viewport_immediate(...)`.
- For `WindowPolicy::Fixed`, track last applied scaled size per `ViewportId` in `egui::Memory` temp data and emit `egui::ViewportCommand::InnerSize(scaled)` when `font_size` changes while open; wrap `CentralPanel` body in `ScrollArea::both().auto_shrink([false, false])`.
- `Panel::bottom` (non-resizable) renders optional `StatusStrip` (wrapping/truncating with hover tooltip + `ui.visuals().error_fg_color` / `warn_fg_color` / `text_color`) above `render_footer_bar` (secondary left, `[Cancel/Close | Primary]` right, wrapping onto two rows if `ui.available_width()` is insufficient).
- `ModalShell::show` paints a dimmed click-blocking `Area` backdrop (`Color32::from_black_alpha(120)`), then a centered `egui::Window` with `.movable(false).resizable(false).collapsible(false)`, clamped to `(viewport_size - 48.0)`, internal `ScrollArea::vertical()`, and `FooterBar`.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-egui gui::chrome && cargo clippy -p luracs-egui --all-targets`
Expected: PASS, zero clippy warnings.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/chrome.rs frontends/luracs-egui/src/gui/mod.rs
git commit -m "feat(egui): add ViewportShell, ModalShell, FooterBar, and StatusStrip in gui::chrome"
```

---

### Task 3: Upgrade Shared `gui::widgets` (`table_sort.rs`, `DataTable`, `FormGrid`)

**Files:**
- Modify: `frontends/luracs-egui/src/gui/widgets/table_sort.rs:69-115`
- Create: `frontends/luracs-egui/src/gui/widgets/form_grid.rs`
- Modify: `frontends/luracs-egui/src/gui/widgets/mod.rs`

**Interfaces:**
- Consumes: `crate::gui::layout::UiMetrics`
- Produces:
  - `pub const MISSING_VALUE: &str = "—";`
  - `SortState::header(...)` with fixed `8×10px` arrow slot reserved even when inactive (zero column jitter)
  - `pub fn data_table(ui: &mut egui::Ui, id: impl std::hash::Hash, max_height: Option<f32>, add_rows: impl FnOnce(&mut egui::Ui))` (`ScrollArea::both().auto_shrink([false, false])` + striped `egui::Grid`)
  - `pub fn select_all_checkbox(ui: &mut egui::Ui, selected_count: usize, total_count: usize) -> Option<bool>`
  - `pub fn form_grid(ui: &mut egui::Ui, id: impl std::hash::Hash, num_columns: usize, add_rows: impl FnOnce(&mut egui::Ui))`

- [ ] **Step 1: Write failing tests in `table_sort.rs` and `form_grid.rs`**

Pin:
- `header_width_is_identical_when_active_or_inactive`: Rendering `SortState::header` for active vs inactive column produces identical allocated width (diff `< 0.5px`).
- `select_all_checkbox_toggles_between_all_and_none`: `0/3` -> `Some(true)`, `3/3` -> `Some(false)`, `1/3` -> `Some(true)`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui widgets::table_sort widgets::form_grid`
Expected: FAIL.

- [ ] **Step 3: Implement fixed arrow slot in `table_sort.rs` and `DataTable`/`FormGrid`/`MISSING_VALUE` in `form_grid.rs`**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-egui widgets:: && cargo clippy -p luracs-egui --all-targets`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/widgets/table_sort.rs frontends/luracs-egui/src/gui/widgets/form_grid.rs frontends/luracs-egui/src/gui/widgets/mod.rs
git commit -m "feat(egui): eliminate sort header jitter and add DataTable/FormGrid helpers"
```

---

### Task 4: Migrate Main Shell (`app.rs`) and Root Modal Stack (`widgets/modals.rs`)

**Files:**
- Modify: `frontends/luracs-egui/src/app.rs`
- Modify: `frontends/luracs-egui/src/gui/widgets/modals.rs`

**Interfaces:**
- Consumes: `gui::layout::{Split, SizeSpec, ScrollMode, UiMetrics, toolbar}`, `gui::chrome::ModalShell`
- Produces:
  - `Gui::bottom_dock_collapsed: bool` (default `false`) with one-click collapse/expand button (`▾`/`▴`) on the bottom tab header bar
  - Root `render_modals_in_stack` delegated to `ModalShell` (destructive `ConfirmAction` variants pass `.destructive(true)`)

- [ ] **Step 1: Write failing `egui_kittest` tests in `app.rs` and `modals.rs`**

Pin:
- `main_shell_proportional_split_ignores_persisted_top_area_height` *(Review Focus #2)*: At `1280×1200`, primary workspace gets `>= 65%` of available height and bottom dock stays capped `<= 340px` even if `egui::Memory` has stale panel data.
- `main_shell_bottom_dock_collapse_and_si_mode_roundtrip` *(Review Focus #5)*: Clicking the dock toggle collapses bottom dock to header-strip height (`<= 44px`), clicking again restores it; toggling `si_mode` on/off preserves active bottom tab and non-zero primary height.
- `root_confirm_modal_is_non_movable_and_blocks_enter`: `ConfirmModal` ignores `Enter` and dismisses on `Escape`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui main_shell_ root_confirm_modal`
Expected: FAIL.

- [ ] **Step 3: Refactor `app.rs` (`Panel::top("top_area")` + `CentralPanel`) to `CentralPanel` hosting `Split::vertical` + dock collapse toggle, and migrate `widgets/modals.rs` to `ModalShell`**

- Exact main shell split (when `!self.si_mode` and `!self.bottom_dock_collapsed`):
  - Top pane: `SizeSpec::Fill { min: 260.0 }`
  - Bottom dock: `SizeSpec::Fraction { ratio: 0.32, min: metrics.em(11.0).max(180.0), max: Some(metrics.em(21.0).max(340.0)) }`
- When `self.bottom_dock_collapsed`:
  - Top pane: `SizeSpec::Fill { min: 260.0 }`
  - Bottom header strip: `SizeSpec::Fixed(metrics.row_h + 12.0)` (tab bar + expand toggle only).
- Wrap menu/screen-tab rows with `toolbar` where narrow windows would clip.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/app.rs frontends/luracs-egui/src/gui/widgets/modals.rs
git commit -m "feat(egui): migrate main shell to proportional Split with dock toggle and ModalShell root modals"
```

---

### Task 5: Migrate the 4 Main Screens + Phase 1 Cohesion Checkpoint

**Files:**
- Modify: `frontends/luracs-egui/src/gui/screens/spectrogram/mod.rs`, `plots.rs`, `dialogs.rs`, `tests.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/plot.rs`, `widgets/spectrum_plot.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/map/mod.rs`, `tiles.rs`, `tests.rs`
- Modify: `frontends/luracs-egui/src/gui/screens/measure.rs`

**Interfaces:**
- Consumes: `gui::layout::{Split, SizeSpec, ScrollMode, UiMetrics, grid_2x2, toolbar}`, `gui::chrome::{ViewportShell, WindowPolicy, ModalShell}`
- Produces: Zero draggable `Panel`s, zero raw `egui::Window`s, and zero raw `show_viewport_immediate` calls across `gui/screens/*`.

- [ ] **Step 1: Write failing `egui_kittest` tests for Spectrogram, Spectrum, Map, and Measure**

Pin:
- `spectrogram_bar_plot_scales_proportionally_and_auto_checkbox_fits` *(Review Focus #2)*: At `900×900` (tall/narrow like user screenshot), bar plot height is in `[100.0, 220.0]`, waterfall height `>= 160.0`, and `Auto` checkbox stays inside LUT rect without hardcoded offset.
- `spectrogram_waterfall_ticks_adapt_to_plot_height`: Short waterfall (`180px`) emits `<= 5` Y-axis ticks (no label overlap).
- `spectrum_empty_state_and_tabs_do_not_clip_at_800x600`: Empty state card fits cleanly; 20 spectrum tabs scroll inside a bounded strip.
- `measure_2x2_grid_fills_pane_without_nested_scroll`: All 4 quadrants have positive equal rects at `800×600` and `1600×900`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui screens::`
Expected: FAIL on new assertions.

- [ ] **Step 3: Migrate all 4 screens**

- **`spectrogram/mod.rs`:** `Split::horizontal` (`Fixed(metrics.clamp_em(16.5, 200.0, 280.0))` scrollable left sidebar + `Fill` right pane) -> right `Split::vertical` (`Fraction { ratio: 0.22, min: 100.0, max: Some(220.0) }` bar plot, `Fill { min: 160.0 }` waterfall, `Fixed(metrics.clamp_em(7.0, 96.0, 130.0))` bottom LUT strip with `Split::horizontal` for LUT + right-aligned `Auto` checkbox).
- **`spectrogram/plots.rs`:** Compute waterfall Y-axis tick count from `(plot_height / (metrics.em * 2.2)).floor().clamp(3.0, 10.0)`.
- **`spectrogram/dialogs.rs`:** Migrate all 5 `egui::Window` dialogs to `ModalShell`.
- **`plot.rs` & `spectrum_plot.rs`:** Use `toolbar` for controls, horizontal `ScrollArea` for spectrum tab strip, remove 120px empty-state height clip, clamp live ROI drag readout inside plot rect.
- **`map/mod.rs` & `map/tiles.rs`:** Replace `Panel::right` with `Split::horizontal` (`Fill` map + `Fixed` vertical LUT), offset GPS overlay from attribution text so they never collide, migrate `Tile Settings` popup to `ViewportShell` (`Fixed`).
- **`measure.rs`:** Replace nested `ScrollArea` + manual 50/50 grid with `grid_2x2`, migrate `Add Plot` dialog to `ViewportShell` (`Fixed`).

- [ ] **Step 4: Phase 1 Cohesion Checkpoint**

Run:
1. `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets`
2. Verify zero `resizable(true)` or raw `egui::Window` / `show_viewport_immediate` in `app.rs` and `gui/screens/*`:
   `rg 'resizable\(true\)|show_viewport_immediate|egui::Window::new' frontends/luracs-egui/src/app.rs frontends/luracs-egui/src/gui/screens`
Expected: Zero matches, all tests and clippy PASS.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/screens/ frontends/luracs-egui/src/gui/widgets/spectrum_plot.rs
git commit -m "feat(egui): migrate Spectrum, Spectrogram, Map, and Measure screens to shared layout and chrome"
```

---

## Phase 2: All 8 Bottom Tabs

### Task 6: Migrate `Isotopics` Tab (Fix `Clear Selected`, 3-Pane Split, Popover, Derivatives)

**Files:**
- Modify: `frontends/luracs-egui/src/gui/tabs/isotopics.rs`

**Interfaces:**
- Consumes: `gui::layout::{Split, SizeSpec, ScrollMode, UiMetrics}`, `gui::chrome::{ViewportShell, WindowPolicy}`

- [ ] **Step 1: Write failing `egui_kittest` tests in `isotopics.rs`**

Pin:
- `isotopics_clear_selected_clears_selection_and_fits_pane`: Clicking `"Clear Selected"` clears selected nuclides (no longer a no-op) and its button rect stays inside the left pane at `800px` total width.
- `isotopics_filter_popover_clamps_to_viewport_height`: Opening the emission filter popover in a `600px`-tall viewport keeps its bottom edge inside the viewport.
- `isotopics_derivatives_splits_three_plots_proportionally`: All 3 derivative plots receive positive equal heights inside `ViewportShell::Resizable`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui tabs::isotopics`
Expected: FAIL.

- [ ] **Step 3: Refactor `isotopics.rs`**

- Replace manual `0.30 / 0.45 / 0.25` split with `Split::horizontal` (`Fraction { ratio: 0.30, min: 180.0, max: None }`, `Fill { min: 220.0 }`, `Fraction { ratio: 0.25, min: 180.0, max: None }`), setting `ScrollMode::Vertical` on the Peak Search pane and responsive width on its Spectrum `ComboBox`.
- Use `Split::horizontal` for the search bar row (`Fill` text edit + `Fixed` filter button + `Fixed` `Clear Selected` button) and wire `Clear Selected` to clear active nuclide selections and emit any required GUI action.
- Clamp filter popover `max_height` to `(viewport_height - popover_top - 16.0).max(120.0)` with `ScrollArea::vertical()`.
- Migrate `Spectrum Derivatives` to `ViewportShell::new(..., WindowPolicy::Resizable { default: [860.0, 620.0], min: [640.0, 460.0] })` using a 3-row `Split::vertical` (`Fill` × 3).

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-egui tabs::isotopics && cargo clippy -p luracs-egui --all-targets`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/tabs/isotopics.rs
git commit -m "fix(egui): migrate Isotopics to Split/ViewportShell and wire Clear Selected"
```

---

### Task 7: Migrate Remaining 7 Bottom Tabs & `roi_view.rs` + Phase 2 Cohesion Checkpoint

**Files:**
- Modify: `frontends/luracs-egui/src/gui/tabs/{spectrogram_rois.rs, real_time_values.rs, spectrum_rois.rs, console.rs, system_log.rs, spectrum_info.rs, detectors.rs}`
- Modify: `frontends/luracs-egui/src/gui/widgets/roi_view.rs`

**Interfaces:**
- Consumes: `gui::layout::{Split, SizeSpec, ScrollMode, UiMetrics, toolbar}`, `gui::chrome::ModalShell`, `gui::widgets::form_grid::{data_table, MISSING_VALUE}`

- [ ] **Step 1: Write failing `egui_kittest` tests for tabs and ROI modals**

Pin:
- `spectrogram_rois_plot_and_stats_fit_without_overflow`: At `800×240` dock size, Calc ROI controls wrap cleanly, stats scroll vertically, and compact plot gets proportional height (`>= 90px` when space allows).
- `edit_roi_modal_escape_cancels_without_mutating`: Editing fields then pressing `Escape` closes `Edit ROI` without committing changes; modal is non-movable.
- `roi_info_viewer_has_copy_and_horizontal_scroll`: `ROI Info Viewer` renders through `ModalShell` with Copy button and `Escape` dismissal.
- `console_input_and_send_button_stay_within_bounds`: No hardcoded `- 70.0` overflow at `400px` or `1200px` width.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui tabs:: widgets::roi_view`
Expected: FAIL.

- [ ] **Step 3: Refactor the 7 tabs and `roi_view.rs`**

- `spectrogram_rois.rs`: `Split::horizontal` (`Fraction(0.72, min: 320.0)` / `Fill(min: 200.0)`), `ScrollMode::Vertical` on stats, `toolbar` on Calc ROI row, proportional plot height.
- `real_time_values.rs`: `Split::horizontal` (`Fraction(0.66, min: 300.0)` / `Fill(min: 200.0)`) + `data_table` on table pane.
- `spectrum_rois.rs` & `roi_view.rs`: Migrate `ROI Info Viewer` (add Copy button + `ScrollArea::both()`) and `Edit ROI` to `ModalShell`; replace `"None"`/`"nan"` with `MISSING_VALUE`.
- `console.rs`: Replace magic `- 70.0` with `Split::horizontal` (`Fill` input + `Fixed` Send button).
- `system_log.rs`: Wrap toolbar via `toolbar`, bound filter width with `metrics.clamp_em(14.0, 140.0, 240.0)`.
- `spectrum_info.rs` & `detectors.rs`: Use `ScrollArea::both().auto_shrink([false, false])` and `MISSING_VALUE`.

- [ ] **Step 4: Phase 2 Cohesion Checkpoint**

Run:
1. `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets`
2. Verify zero `resizable(true)`, `show_viewport_immediate`, or raw `egui::Window::new` across `app.rs`, `gui/screens/*`, `gui/tabs/*`, and `gui/widgets/*` (excluding `gui/chrome.rs`):
   `rg 'resizable\(true\)|show_viewport_immediate|egui::Window::new' frontends/luracs-egui/src/app.rs frontends/luracs-egui/src/gui/screens frontends/luracs-egui/src/gui/tabs frontends/luracs-egui/src/gui/widgets`
Expected: Zero matches, all tests and clippy PASS.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/tabs/ frontends/luracs-egui/src/gui/widgets/roi_view.rs
git commit -m "feat(egui): migrate remaining bottom tabs and ROI modals to shared layout and chrome"
```

---

## Phase 3: All 15 Secondary Viewports & Remaining Modals

### Task 8: Migrate Analytical Windows (`calibration.rs`, `resolution.rs`, `efficiency.rs`)

**Files:**
- Modify: `frontends/luracs-egui/src/gui/windows/{calibration.rs, resolution.rs, efficiency.rs}`

**Interfaces:**
- Consumes: `gui::chrome::{ViewportShell, WindowPolicy, StatusMessage}`, `gui::widgets::form_grid::{data_table, select_all_checkbox, form_grid, MISSING_VALUE}`, `gui::layout::{Split, SizeSpec, ScrollMode, UiMetrics}`

- [ ] **Step 1: Write failing `egui_kittest` tests for active overflow fixes**

Pin:
- `resolution_footer_buttons_visible_at_default_and_min_size`: With populated peaks table + `result_text`, `Assign to Instrument Model`, `Assign to Selected Instrument`, and `Close` are inside the viewport at `[900, 620]` and `[720, 480]`.
- `efficiency_source_form_fits_horizontally_at_default_size`: At `[1120, 760]` (no longer needing `1280×720`), Column 4 (`Measurement End`, `Activity End`, `± sr`) is inside the viewport; `Remove Source` is disabled when `selected_source.is_none()`.
- `calibration_manual_point_can_be_deleted_and_plot_expands`: Manual points have a delete button; plot height expands dynamically with viewport height.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui windows::calibration windows::resolution windows::efficiency`
Expected: FAIL.

- [ ] **Step 3: Refactor `calibration.rs`, `resolution.rs`, and `efficiency.rs`**

- `resolution.rs`: `ViewportShell` (`Resizable { default: [900.0, 620.0], min: [720.0, 480.0] }`), pinned `FooterBar` (`[Close | Assign to Model | Assign to Selected]`), `StatusStrip`, `data_table` with `select_all_checkbox`, dynamic plot height (`ui.available_height().max(180.0)`).
- `calibration.rs`: `ViewportShell` (`Resizable { default: [880.0, 600.0], min: [720.0, 480.0] }`), pinned `FooterBar`, `StatusStrip`, `data_table` with `select_all_checkbox`, delete button on manually added points, dynamic plot height.
- `efficiency.rs`: `ViewportShell` (`Resizable { default: [1120.0, 760.0], min: [860.0, 580.0] }`), pinned `FooterBar` (removed from scroll area), `StatusStrip`, reflow `eff_source_form` from 6 columns to 4 columns via `form_grid`, `data_table` (`ScrollArea::both()`) with `select_all_checkbox` on peaks table, bounded `ScrollArea::vertical().max_height(180.0)` on `Sources:` list, disable `Remove Source` when `selected_source.is_none()`.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-egui windows:: && cargo clippy -p luracs-egui --all-targets`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/windows/calibration.rs frontends/luracs-egui/src/gui/windows/resolution.rs frontends/luracs-egui/src/gui/windows/efficiency.rs
git commit -m "fix(egui): migrate Calibration, Resolution, and Efficiency windows to ViewportShell and fix overflows"
```

---

### Task 9: Migrate Library, Settings & Documentation Windows (`data_library/`, `settings.rs`, `documentation.rs`)

**Files:**
- Modify: `frontends/luracs-egui/src/gui/windows/data_library/{mod.rs, tabs.rs, modals.rs, tests.rs}`
- Modify: `frontends/luracs-egui/src/gui/windows/settings.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/documentation.rs`

**Interfaces:**
- Consumes: `gui::chrome::{ViewportShell, WindowPolicy, ModalShell, StatusMessage}`, `gui::layout::{Split, SizeSpec, ScrollMode, UiMetrics}`, `gui::widgets::form_grid::{data_table, form_grid}`

- [ ] **Step 1: Write failing `egui_kittest` tests**

Pin:
- `data_library_export_disabled_when_empty_and_status_clears_on_tab_change`: Export menu button is disabled with empty selection; switching tabs clears status message; edit modals fit inside `[900, 580]` via `ModalShell`.
- `settings_apply_gated_on_dirty_and_sidebar_non_movable`: `Apply` disabled when `!dirty`; sidebar uses `Split::horizontal` (no `resizable(true)`).
- `documentation_and_bibliography_use_resizable_viewport_shell`: Both `DocumentationWindow` and `BibliographyWindow` render with `ViewportShell::Resizable` and non-movable `Split::horizontal` sidebar.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui windows::data_library windows::settings windows::documentation`
Expected: FAIL.

- [ ] **Step 3: Refactor `data_library/`, `settings.rs`, and `documentation.rs`**

- `data_library/`: `ViewportShell` (`Resizable { default: [900.0, 580.0], min: [720.0, 460.0] }`), `StatusStrip` (theme colors, cleared on tab switch), disable `Export` on empty selection, migrate all 5 `data_library/modals.rs` modals to `ModalShell` (destructive confirmation uses `.destructive(true)`), fix mini-plot Y-axis label overlap, remove `.min_col_width(60.0)` on checkbox columns in `tabs.rs`.
- `settings.rs`: `ViewportShell` (`Resizable { default: [720.0, 560.0], min: [600.0, 460.0] }`), replace `Panel::left("settings_nav_sidebar").resizable(true)` with `Split::horizontal` (`Fixed(metrics.clamp_em(13.0, 150.0, 220.0))` + `Fill`), replace redundant `CollapsingHeader` with heading + separator, align app settings in `form_grid`, add `id_salt` + `auto_shrink([false, false])` on scroll areas, gate `Apply` on `dirty`, and show a subtle note on Detector panes that device settings commit live.
- `documentation.rs`: Migrate both `DocumentationWindow` and `BibliographyWindow` to `ViewportShell` (`Resizable { default: [860.0, 620.0], min: [640.0, 460.0] }`) and replace `Panel::left("doc_win_tree").resizable(true)` with `Split::horizontal` (`Fixed(metrics.clamp_em(15.0, 160.0, 260.0))` + `Fill`).

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-egui windows:: && cargo clippy -p luracs-egui --all-targets`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/windows/data_library/ frontends/luracs-egui/src/gui/windows/settings.rs frontends/luracs-egui/src/gui/windows/documentation.rs
git commit -m "feat(egui): migrate Data Library, Settings, and Documentation windows to ViewportShell and ModalShell"
```

---

### Task 10: Migrate Compact Utility Dialogs (`connections/`, `deconvolution.rs`, `peak_features.rs`, `stubs.rs`) + Phase 3 Cohesion Checkpoint

**Files:**
- Modify: `frontends/luracs-egui/src/gui/windows/connections/{mod.rs, usb.rs, ble.rs, network.rs, serial_gps.rs, driver_library.rs, tests.rs}`
- Modify: `frontends/luracs-egui/src/gui/windows/{deconvolution.rs, peak_features.rs, stubs.rs}`

**Interfaces:**
- Consumes: `gui::chrome::{ViewportShell, WindowPolicy, ModalShell, StatusMessage}`, `gui::widgets::form_grid::form_grid`

- [ ] **Step 1: Write failing `egui_kittest` tests**

Pin:
- `driver_library_delete_requires_destructive_confirmation` *(Review Focus #3)*: Clicking `Delete Selected` opens a destructive `ModalShell` confirmation (file is NOT deleted immediately; pressing `Enter` does NOT delete; clicking Confirm deletes).
- `deconvolution_has_close_button_and_bounded_error_modal`: `Deconvolution` footer contains `Close`; error modal with a 200-char path fits inside viewport without clipping `OK`.
- `connection_dialogs_use_standardized_footer_order`: `Rescan` left, `[Cancel | Connect]` right across USB/BLE/Network/Serial GPS.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-egui windows::connections windows::deconvolution windows::peak_features windows::stubs`
Expected: FAIL.

- [ ] **Step 3: Refactor compact utility dialogs**

- `connections/mod.rs`: Delete `show_connection_viewport` and `render_scan_footer`; migrate `usb.rs`, `ble.rs`, `network.rs`, `serial_gps.rs`, `driver_library.rs` directly to `ViewportShell` (`WindowPolicy::Fixed`) with standardized `FooterBar` (`Rescan` left, `[Cancel | Connect]` right).
- `connections/driver_library.rs`: Add pending delete state + destructive `ModalShell` confirmation before `std::fs::remove_file`.
- `deconvolution.rs`: Migrate to `ViewportShell` (`Fixed`), add `Close` button via `FooterBar`, remove dangling trailing `ui.separator()`, flatten nested `mlem_form` into outer 2-col `form_grid`, migrate error/progress `egui::Window`s to `ModalShell`.
- `peak_features.rs` & `stubs.rs`: Migrate to `ViewportShell` (`Fixed`) with standardized `FooterBar`.

- [ ] **Step 4: Phase 3 Cohesion Checkpoint**

Run:
1. `cargo test -p luracs-egui && cargo clippy -p luracs-egui --all-targets`
2. Verify zero remaining `resizable(true)`, `movable(true)`, `show_viewport_immediate`, or raw `egui::Window::new` anywhere in `frontends/luracs-egui/src/` outside `gui/chrome.rs` and `lib.rs`:
   `rg 'resizable\(true\)|movable\(true\)|show_viewport_immediate|egui::Window::new' frontends/luracs-egui/src`
Expected: Matches ONLY in `gui/chrome.rs` (gateway implementation) and `lib.rs` (root window).

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/windows/connections/ frontends/luracs-egui/src/gui/windows/deconvolution.rs frontends/luracs-egui/src/gui/windows/peak_features.rs frontends/luracs-egui/src/gui/windows/stubs.rs
git commit -m "feat(egui): migrate utility dialogs to ViewportShell::Fixed and add driver delete confirmation"
```

---

## Phase 4: Final Cohesion Sweep & Multi-Resolution Regression Suite

### Task 11: Multi-Resolution / Large-Font Regression Suite & Full Verification

**Files:**
- Create: `frontends/luracs-egui/tests/layout_regression.rs`

**Interfaces:**
- Consumes: `EguiApp` / `Gui` public rendering API + `gui::layout` / `gui::chrome`

- [ ] **Step 1: Write `egui_kittest` regression suite in `frontends/luracs-egui/tests/layout_regression.rs`**

Pin all 4 required test matrices across the main app (all 4 screens + key bottom tabs) and representative secondary windows (`Resolution`, `Efficiency`, `Calibration`, `Settings`, `Deconvolution`, `USB`):
- `800×600` (minimum main window): every pane has positive width & height, zero overlapping sibling rects, footer buttons visible.
- `1280×800` (default) and `1920×1080` (large): Spectrogram bar plot clamped `[100, 220]`, bottom dock clamped `[180, 340]`, primary workspace absorbs growth.
- `font_size = 24.0` *(Review Focus #1 & #4)*: `ViewportShell::Fixed` dialogs scale up and keep footer buttons clickable; `Split` never panics or collapses.

- [ ] **Step 2: Run full test suite, clippy, and static invariant grep**

Run:
1. `cargo test -p luracs-egui`
2. `cargo clippy -p luracs-egui --all-targets`
3. `git status --short` (verify `Cargo.lock` and `frontends/luracs-egui/Cargo.toml` remain untouched)
Expected: All tests PASS, zero clippy warnings, clean invariant grep.

- [ ] **Step 3: Commit**

```bash
git add frontends/luracs-egui/tests/layout_regression.rs
git commit -m "test(egui): add multi-resolution and large-font layout regression suite"
```
