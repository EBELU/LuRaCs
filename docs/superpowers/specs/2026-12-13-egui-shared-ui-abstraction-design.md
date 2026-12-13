# Shared UI Abstraction for `luracs-egui` — Design Specification

**Date:** 2026-12-13  
**Scope:** `frontends/luracs-egui` only (explicitly excludes `frontends/luracs-mobile` and `frontends/luracs-headless`)  
**Status:** Approved

---

## 1. Intent & Why

A full layout and usability audit of `frontends/luracs-egui` uncovered 46 issues (6 Critical, 17 High, 17 Medium, 6 Low) driven by one root architectural problem: every screen, bottom tab, and secondary window hand-rolls its own `egui::Panel` splits, fixed ratios, `show_viewport_immediate` boilerplate, footers, status messages, and `egui::Window` modals.

This creates severe usability disparities when resizing:
- Persisted draggable `Panel` splitters remember raw pixel heights from an earlier window size (e.g., an 80px Spectrogram bar plot on a tall window, or an inverted `Panel::top` + `CentralPanel` main shell that dumps all extra height into an empty bottom tab dock).
- Fixed non-resizable secondary viewports actively clip content (`resolution.rs`, `efficiency.rs`) and break whenever the user increases `settings.font_size` (`2..=48`).
- Inconsistent chrome across all 15 secondary viewports and all in-viewport modals: no `Escape` dismissal, mixed footer alignments and button orders, unguarded destructive deletes, and hardcoded error colors.

**Core UX Invariants:**
1. **Nothing inside any window is movable.** No user-draggable internal splitters, no draggable in-viewport popup windows, no docking/tiling rearrangement.
2. **The UI scales proportionally with window scale.** Resizing an OS window recomputes internal pane rects from the current viewport bounds every frame (with font-relative control bounds and safe min/max clamps), giving plots and tables more data density when enlarged without ever crushing or starving a neighbor when shrunk.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- Introduce a small, zero-dependency shared abstraction in `frontends/luracs-egui/src/gui/` (`gui::layout`, `gui::chrome`, and upgraded `gui::widgets` helpers) that serves as the **single gateway** for proportional splits, secondary viewports, in-viewport modals, footers, toolbars, forms, and scrollable tables.
- **Eliminate every layout and usability defect cataloged in Section 5.4** (Section 5.4 is the self-contained, exhaustive acceptance checklist for the 4-phase migration across all screens, tabs, 15 secondary viewports, and all in-viewport modals).
- Keep layouts usable across `800×600` (minimum main window), `1280×800`, `1920×1080+`, and elevated `font_size` (e.g., `20–24px`).

### Non-Goals
- **No mobile changes:** `frontends/luracs-mobile` is strictly out of scope.
- **No visual/canvas zoom scaling:** Enlarging the window increases data density (larger plots, more table rows); fonts and widgets stay at the user's configured `font_size` + OS HiDPI scale.
- **No trait-based host rewrite of `App` / `Gui`:** Existing screen/window structs keep their domain state and action enums; they adopt composable primitives rather than a rigid trait framework.

### Anti-Goals (What Would Make This a Failure)
- Any remaining draggable internal splitter (`Panel::*::resizable(true)`) or movable in-viewport modal (`Window::movable(true)`).
- Any screen/window hand-rolling `show_viewport_immediate`, `ViewportBuilder`, or ad-hoc `egui::Window` modals outside `gui::chrome`.
- Any pane collapsing to `0px` or clipping action buttons off-screen at `800×600` or elevated `font_size`.
- Adding third-party layout crates (e.g., `egui_extras`, `egui_tiles`, `egui_dock`) that couple to `eframe 0.38.0`.

---

## 3. Constraints

- **Workspace & Toolchain:** Rust 2024 edition, `eframe 0.38.0` (`wgpu`), `rsplot`, `walkers`, `egui_histogram_lut`, `egui_commonmark`, `egui_kittest 0.38.0`.
- **Workspace Lints:** Must pass strict `[workspace.lints.clippy]` (`complexity`, `correctness`, `nursery`, `perf`, `style`, `suspicious` = `deny`) and `[workspace.lints.rust]`.
- **Zero New Dependencies:** Pure `eframe::egui` implementation; do not modify `Cargo.toml` or `Cargo.lock` (also note the user's pre-existing local edits in `Cargo.lock` and `frontends/luracs-egui/Cargo.toml` must remain untouched).
- **OS Window Persistence:** Keep `eframe::NativeOptions::persistence_path` so OS window size/position persists across restarts. Because `layout::Split` computes rects directly from `available_rect` without reading `egui` panel memory, stale persisted splitter sizes are automatically ignored.
- **Git Commit Discipline:** Atomic, verified Conventional Commits per phase/logical unit; never push to remote.

---

## 4. Approaches Considered

| Approach | Summary | Trade-offs | Verdict |
|---|---|---|---|
| **A+ (Chosen): Composable Primitives + Single Viewport/Modal Gateway** | Pure-egui `gui::layout` (proportional rect splits, wrapping toolbars) + `gui::chrome` (single `ViewportShell` and `ModalShell` gateway) + `gui::widgets` (`DataTable`, `FormGrid`). | Idiomatic egui, zero new deps, incremental screen-by-screen migration, preserves `egui_kittest` ergonomics, and the single gateway prevents raw `ViewportBuilder`/`Window` drift. | **Selected** |
| **A (Pure Composable Primitives)** | Optional helper functions without a single viewport/modal gateway. | Lowest friction, but new windows could easily slip back into hand-rolling `ViewportBuilder` or footers. | Rejected |
| **B (Trait-Driven Host Framework)** | Formal `Screen` / `DockTab` / `ToolWindow` traits owned by a `WorkspaceHost`. | Strongest compile-time enforcement, but requires rewriting all 14 windows' heterogeneous signatures (`&mut AppCore` vs action enums vs `PendingFileSlot`) and gets rigid for bespoke screens (`MapScreen`, `EfficiencyWindow`). | Rejected |
| **C (`egui_extras::StripBuilder` + Custom Chrome)** | External crate for strip math + custom chrome module. | Adds a crate coupled to `eframe 0.38.0`, still requires building `gui::chrome` anyway, and nested closures are noisier than a tailored ~120-line solver. | Rejected |

---

## 5. Detailed Design

### 5.1 `gui::layout` — Non-Movable Proportional Layout Primitives

Location: `frontends/luracs-egui/src/gui/layout.rs` (or `src/gui/layout/mod.rs`).

#### Font-Relative Metrics (`UiMetrics`)
- Derived per frame from `ui`: `em = ui.text_style_height(&egui::TextStyle::Body)` (with a sensible floor, e.g., `em.max(10.0)`), `row_h = ui.spacing().interact_size.y`, `gap = ui.spacing().item_spacing`.
- Helper methods (`metrics.em(n)`, `metrics.clamp_em(min_em, max_em)`) allow sidebars, footers, combo boxes, and minimum pane floors to scale naturally when `settings.font_size` changes.

#### Proportional Split Solver (`Split` & `SizeSpec`)
- **Axis:** `Split::horizontal(id)` (left-to-right columns) and `Split::vertical(id)` (top-to-bottom rows).
- **Pane sizing specs (`SizeSpec`):**
  - `Fixed(f32)` — exact size (typically expressed via `metrics.em(...)`, e.g., compact sidebar or LUT strip).
  - `Fraction { ratio: f32, min: f32, max: Option<f32> }` — `clamp(available * ratio, min, max)`.
  - `Fill { min: f32 }` — takes remaining space (split proportionally if multiple `Fill` panes exist), floored at `min`.
- **Deterministic Allocation Contract:**
  1. Reads `avail = ui.available_rect_before_wrap()` and subtracts `(n - 1) * gap`.
  2. Resolves `Fixed` and clamped `Fraction` panes first, then distributes remaining space to `Fill` panes.
  3. **Deficit handling (anti-collapse guarantee):** If total allocated size exceeds `avail` (e.g., extreme small window or huge `font_size`), shrinks flexible panes (`Fill`, then `Fraction` above floor) first, and if still over budget, scales all panes proportionally to fit `avail` with a non-negative floor (never `<= 0` or NaN).
  4. Renders each pane inside `ui.scope_builder(UiBuilder::new().max_rect(pane_rect), ...)` with `ui.set_clip_rect(pane_rect.intersect(ui.clip_rect()))` so no pane can bleed over its neighbor.
  5. Optional `.scrollable(ScrollMode)` per pane (none / vertical / both) with `auto_shrink([false, false])` so tight panes scroll cleanly instead of clipping controls.
  6. **Zero persistence:** Never uses `egui::Panel::resizable(true)` or reads/writes `egui::Memory` splitter state.

#### Composed Layout Helpers
- **`Grid2x2`:** Built directly on `Split::vertical` (two `Fill` rows) + `Split::horizontal` (two `Fill` columns) for `MeasureScreen` — removes the nested `ScrollArea` around the 2×2 grid.
- **`Toolbar`:** Wraps `ui.horizontal_wrapped(...)` with consistent item spacing so button rows (`Spectrum`, `System Log`, `menu_bar` / screen tabs, `Spectrogram ROIs` Calc ROI row) wrap cleanly on narrow viewports instead of overflowing off the right edge.

---

### 5.2 `gui::chrome` — Single Viewport & Modal Gateway

Location: `frontends/luracs-egui/src/gui/chrome.rs` (or `src/gui/chrome/mod.rs`).

#### Secondary Viewport Gateway (`ViewportShell`)
Every secondary OS window in `frontends/luracs-egui/src/gui/windows/` (and `isotopics.rs` Derivatives, `measure.rs` Add Plot, `map/tiles.rs` Tile Settings) renders exclusively through `ViewportShell`. Direct calls to `show_viewport_immediate` / `ViewportBuilder` outside `gui::chrome` and `lib.rs` (root window) are eliminated.

- **Two-Tier `WindowPolicy`:**
  - `WindowPolicy::Resizable { default: [f32; 2], min: [f32; 2] }`:
    - Used by the **7 analytical & library viewports**: `Calibration`, `Resolution`, `Efficiency`, `Data Library`, `Documentation`, `Bibliography` (`documentation.rs`), and `Settings` (plus `Spectrum Derivatives` debug viewport).
    - Sets `.with_inner_size(default)`, `.with_min_inner_size(min)`, `.with_resizable(true)`.
  - `WindowPolicy::Fixed { base_size: [f32; 2] }`:
    - Used by the **8 compact utility dialogs**: `USB`, `BLE`, `Network`, `Serial GPS`, `Driver Library`, `Peak Features`, `Deconvolution`, `Stubs` (plus `Add Plot` / `Tile Settings` popups).
    - *(Builder-check call)* Scales the viewport's inner size proportionally when `settings.font_size` exceeds the default baseline (`scale = (font_size / 14.0).max(1.0)`, capped to a reasonable screen fraction, issuing `ViewportCommand::InnerSize` if `font_size` changes while open), sets `.with_resizable(false)`, and wraps the body in `ScrollArea::both()` fallback so elevated `font_size` (e.g. `24px`) never clips controls horizontally or vertically.
- **Standard Viewport Structure:**
  1. `Panel::bottom` (non-resizable) pinned at the bottom:
     - Optional **`StatusStrip`**: dedicated wrapping/truncating status line (with full-text hover tooltip if truncated) using theme-aware colors (`ui.visuals().error_fg_color` for errors, `ui.visuals().warn_fg_color` for warnings, `ui.visuals().text_color()` for info). Replaces all hardcoded `Color32::from_rgb(220, 60, 60)` and inline overflowing labels.
     - **`FooterBar`**: secondary / destructive actions on the **left**; **`[Cancel/Close | Primary]`** on the **right** (right-aligned). Automatically wraps onto a second row if available width is too narrow for a single row so buttons never clip.
  2. `CentralPanel` for the window body (consuming all remaining height dynamically — e.g., plots in `Calibration` and `Resolution` size to `ui.available_height().max(min_plot_h)`).
  3. **Keyboard & Close Handling:**
     - Handles `ui.input(|i| i.viewport().close_requested())`.
     - Handles `Key::Escape`: if an in-viewport modal is open, the modal consumes `Escape` first; otherwise `Escape` triggers the window's cancel/close path (respecting dirty-state guards where applicable, e.g., `Settings` / unsaved edits).
  4. Renders any viewport-scoped modals last on top of the viewport.

#### Unified Modal Gateway (`ModalShell`)
Every in-viewport modal (`widgets/modals.rs` root stack, `screens/spectrogram/dialogs.rs` 5 dialogs, `data_library/modals.rs` 5 modals, `deconvolution.rs` error/progress, `roi_view.rs` Edit ROI, `spectrum_rois.rs` ROI Info Viewer, `driver_library.rs` delete confirmation) renders through `ModalShell`:
- Always centered (`Align2::CENTER_CENTER`), `movable(false)`, `resizable(false)`, `collapsible(false)`.
- Draws a semi-transparent dimmed backdrop over the parent viewport that blocks pointer interaction with underlying widgets.
- Clamps `max_width` and `max_height` to a safe margin inside the parent viewport (e.g., `(viewport_size - 48.0).min(requested_max)`) and wraps the body in `ScrollArea::vertical()` when needed so content and buttons never clip.
- Standardized `FooterBar` at the bottom (`[Cancel/Close | Primary]`).
- `Key::Escape` dismisses (triggers Cancel/Close). *(Builder-check call)* `Key::Enter` triggers Primary on non-destructive modals (when focus is not inside a multiline text edit), and is **disabled on destructive confirmation modals** (`destructive: true` — e.g. deleting drivers/records, resetting spectra, clearing ROIs) so an accidental Enter cannot trigger data loss.

---

### 5.3 Shared `gui::widgets` Upgrades

- **`DataTable` / `table_sort.rs`:**
  - Standard wrapper combining `ScrollArea::both().auto_shrink([false, false])` with sortable headers.
  - Reserves a fixed width slot for the sort arrow (`▲`/`▼`) in every sortable header cell so clicking a header never causes 12px horizontal column jitter.
  - Standardizes missing-value display to `"—"` (replacing mixed `"None"`, `"nan"`, and `"—"`).
  - Supports an optional select-all checkbox in the header row (bringing `Calibration`, `Resolution`, and `Efficiency` tables in line with `Data Library`), with compact checkbox column width (removing `.min_col_width(60.0)` bloat).
- **`FormGrid`:**
  - Standardized 2-column (label + control) and 4-column (two label+control pairs) `egui::Grid` helper with right/left consistent alignment and font-relative input widths (`metrics.em(...)`).
  - Replaces misaligned `DragValue::prefix` / `ComboBox::from_label` in `settings.rs`, overflowing 6-column `eff_source_form` in `efficiency.rs`, and nested `mlem_form` in `deconvolution.rs`.

---

### 5.4 Screen-by-Screen & Phase-by-Phase Migration Plan

#### Phase 1: Core Primitives, Main Shell & 4 Main Screens
1. Build `gui::layout` (`UiMetrics`, `Split`, `SizeSpec`, `Grid2x2`, `Toolbar`) with unit tests covering proportional allocation, clamping, deficit shrinking, and zero-collapse invariants.
2. Build `gui::chrome` (`ViewportShell`, `WindowPolicy`, `FooterBar`, `StatusStrip`, `ModalShell`) with `egui_kittest` tests for Escape, backdrop, footer alignment, and scroll fallback.
3. **Main Shell (`app.rs`):**
   - Replace inverted `Panel::top("top_area")` + `CentralPanel` with `Split::vertical`:
     - When bottom dock is expanded (default): primary workspace `Fill { min: 260.0 }`, bottom dock `Fraction { ratio: 0.32, min: metrics.em(11.0).max(180.0), max: Some(metrics.em(21.0).max(340.0)) }`.
     - Add a compact one-click **collapse/expand toggle** (`▾`/`▴`) on the bottom tab bar so users can collapse the dock to just its tab header strip (~1 row) and reclaim ~100% height for plots without any draggable splitter.
   - Wrap top screen-tab bar and menu strip cleanly where needed.
4. **4 Main Screens:**
   - **`SpectrogramScreen`:** `Split::horizontal` with compact bounded left sidebar (`Fixed(metrics.em(16.5).clamp(200.0, 280.0))`, scrollable) + right `Split::vertical`:
     - Top bar plot: `Fraction { ratio: 0.22, min: 100.0, max: Some(220.0) }`
     - Waterfall plot: `Fill { min: 160.0 }` (with adaptive Y-axis tick count based on plot height so ticks never overlap)
     - Bottom LUT strip: `Fixed(metrics.em(7.0).clamp(96.0, 130.0))` with a proper `Split::horizontal` for the LUT widget + right-aligned `Auto` checkbox (eliminating hardcoded `avail_w - 62.0`).
     - Migrate all 5 `egui::Window` dialogs in `screens/spectrogram/dialogs.rs` to `ModalShell`.
   - **`SpectrumScreen`:** Wrapping `Toolbar`, bounded scrollable spectrum tab strip (replacing unbounded tab growth), safe empty-state card height so it never clips at 120px, and responsive live ROI drag readout placement.
   - **`MapScreen`:** Non-movable `Split::horizontal` (`Fill` map + `Fixed` right-side vertical LUT strip), fix GPS/attribution overlay collision.
   - **`MeasureScreen`:** `Grid2x2` directly inside the pane (no outer nested `ScrollArea`), migrate `Add Plot` popup to `ViewportShell` (`Fixed`).

#### Phase 2: All 8 Bottom Tabs & Shared Widgets
- **`Isotopics`:**
  - Migrate 3-pane layout to `Split::horizontal` (`Fraction(0.30, min: 180)`, `Fill(min: 220)`, `Fraction(0.25, min: 180)`), with vertical scroll on the Peak Search pane and responsive ComboBox width.
  - **Fix broken & overflowing `Clear Selected` button:** subtract its measured/reserved width from the search box and wire its click handler to clear selected nuclides.
  - Clamp the filter popover to viewport height with internal `ScrollArea::vertical()`.
  - Migrate `Spectrum Derivatives` debug viewport to `ViewportShell` (`Resizable`) with a 3-row `Split::vertical` (`Fill` × 3).
- **`Spectrogram ROIs`:** `Split::horizontal` (`Fraction(0.72)` / `Fraction(0.28)` with safe floors), scrollable stats panel, wrapping `Toolbar` for Calc ROI row, proportional plot height (replacing cramped 70px plot).
- **`Real Time Values`:** `Split::horizontal` (`Fraction(0.66)` / `Fraction(0.34)` with safe floors) + `DataTable` scroll on the table pane.
- **`Spectrum ROIs` & `roi_view.rs`:** Migrate `ROI Info Viewer` and `Edit ROI` to `ModalShell` (non-movable, scrollable, `Escape` to cancel without mutating state, add Copy button to Info Viewer).
- **`Console` & `System Log`:** Remove magic `- 70.0` width in `Console` (use `Split::horizontal` with `Fill` + `Fixed` button); wrap `System Log` toolbar and use bounded filter width.
- **`Spectrum Info` & `Detectors`:** Standardize scroll areas (`auto_shrink([false, false])`) and missing-value `"—"` placeholders.

#### Phase 3: All 15 Secondary Viewports & Remaining In-Viewport Modals
- Migrate every window in `frontends/luracs-egui/src/gui/windows/` to `ViewportShell` + `FooterBar` + `StatusStrip`:
  - **Analytical & Library (`Resizable`):**
    - `resolution.rs`: default `[900, 620]`, min `[720, 480]`, pinned footer, dynamic plot height (`ui.available_height().max(180.0)`), `DataTable` with select-all.
    - `efficiency.rs`: default `[1120, 760]`, min `[860, 580]`, pinned footer, reflow `eff_source_form` from 6 columns to 4 columns (`FormGrid`), `ScrollArea::both()` on peaks table, bounded vertical scroll on `Sources:` list, disable `Remove Source` when nothing selected.
    - `calibration.rs`: default `[880, 600]`, min `[720, 480]`, pinned footer, dynamic plot height, `DataTable` with select-all, add delete button for manually added calibration points.
    - `data_library/`: default `[900, 580]`, min `[720, 460]`, migrate all 5 modals in `data_library/modals.rs` to `ModalShell`, fix mini-plot Y-axis label overlap, clear status on tab switch, disable `Export` when selection is empty, remove `.min_col_width(60.0)` on checkbox column.
    - `settings.rs`: default `[720, 560]`, min `[600, 460]`, replace draggable left sidebar with `Split::horizontal` (`Fixed(metrics.em(13.0))` + `Fill`), replace redundant `CollapsingHeader` with heading + separator, align controls in `FormGrid`, gate `Apply` on `dirty`, clarify App vs live Detector commit scope.
    - `documentation.rs` (`DocumentationWindow` and `BibliographyWindow`): default `[860, 620]`, min `[640, 460]`, replace draggable left tree panel with `Split::horizontal` (`Fixed(metrics.em(15.0))` + `Fill`).
  - **Compact Utility Dialogs (`Fixed`):**
    - `connections/` (`usb.rs`, `ble.rs`, `network.rs`, `serial_gps.rs`, `driver_library.rs`): remove ad-hoc `show_connection_viewport`/`render_scan_footer` in favor of `ViewportShell` + `FooterBar`; add `ModalShell` confirmation before `std::fs::remove_file` in `driver_library.rs`.
    - `deconvolution.rs`: add `Close` button via `FooterBar`, remove dangling trailing separator, flatten nested `mlem_form` into outer 2-col `FormGrid`, migrate error/progress modals to `ModalShell`.
    - `peak_features.rs`, `stubs.rs`, `map/tiles.rs`: migrate to `ViewportShell` (`Fixed`).

#### Phase 4: Polish & Automated Verification
- Upgrade `widgets/modals.rs` root modal stack to render through `ModalShell`.
- Verify zero remaining `resizable(true)` on internal `Panel`s, zero `movable(true)` on modals, and zero raw `show_viewport_immediate` outside `gui::chrome`.
- Add `egui_kittest` layout regression tests asserting non-overlapping rects, positive non-zero sizes, and visible footer buttons at `800×600`, `1280×800`, `1920×1080`, and `font_size = 24.0`.
- Run `cargo test -p luracs-egui` and `cargo clippy -p luracs-egui --all-targets`.

---

## 6. What's Left to the Builder

- Exact Rust module file layout (`layout.rs` vs `layout/mod.rs`, `chrome.rs` vs `chrome/mod.rs`) and builder method ergonomics.
- Exact `em` multiplier constants within the specified ranges (e.g., `16.0em` vs `17.0em` for sidebars) tuned visually / via `egui_kittest`.
- Internal refactoring of per-window action structs where needed to pass cleanly through `ViewportShell` closures.
- Exact `egui_kittest` harness setup for multi-resolution and large-font regression tests.
