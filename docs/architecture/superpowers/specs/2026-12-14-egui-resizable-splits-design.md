# Resizable Proportional Splits in `luracs-egui`

## Intent & Why

The current `Split` primitive in `frontends/luracs-egui/src/gui/layout.rs` computes fixed, non-movable pane rectangles every frame. While the default ratios are clean starting points, users cannot adjust pane proportions when inspecting plots, tables, or sidebars. Adding opt-in draggable splitters preserves deterministic defaults while letting users resize major panes during a session.

## Goals, Non-Goals, and Anti-Goals

- **Goals:**
  - Add opt-in `.resizable(bool)` (default `false`) to `Split`, and enable dragging on `grid_2x2`.
  - Store user-adjusted pane proportions in `egui` temporary memory (session-only; resets on app restart).
  - Scale user-adjusted splits proportionally when the window or parent container resizes.
  - Enforce pane minimum floors during drags and container shrinks so panes cannot collapse.
  - Reset a split to its default `SizeSpec` layout on double-clicking any of its divider handles.
  - Provide clear affordances: resize cursor (`ResizeHorizontal` / `ResizeVertical`) and a subtle highlight on hover/drag.
- **Non-Goals:**
  - Persisting splitter positions across app restarts or adding settings entries.
  - Making thin chrome strips or the collapsed bottom dock draggable.
- **Anti-Goals:**
  - Altering default (untouched) layout proportions or regressing existing layout tests.
  - Allowing drags or small windows to produce NaN, negative, or zero-sized panes.

## Approaches Considered

1. **Opt-in `.resizable(true)` on `Split` backed by `egui` temp memory (Selected):**
   Stores normalized pane fractions (`Vec<f32>` summing to `1.0`) in `ui.ctx()` temp memory keyed by split ID only after the user drags a divider. Untouched splits use `solve_axis` directly. Works uniformly across 2-pane, 3-pane, and nested (`grid_2x2`) splits with no caller state boilerplate.
2. **Explicit ratio state fields on each screen/tab struct (Rejected):**
   Adds state plumbing to ~10 structs and complicates nested helpers like `grid_2x2` without adding value for session-only state.
3. **Replace `Split` with `egui::SidePanel` / `TopBottomPanel` (Rejected):**
   Native `egui` panels track pixel sizes rather than proportional ratios, handle 3-column and 2×2 grids awkwardly, and discard deterministic `solve_axis` clamping.

## Design Decisions

### Splitter State & Solving (`layout.rs`)
- **Untouched splits:** Render identically to today via `solve_axis`.
- **Active override:** Once a divider between panes `i` and `i + 1` is dragged, `Split` persists normalized fractions (`Vec<f32>`, length = `panes.len()`, sum = `1.0`) in `ui.ctx().data_mut` temp storage keyed by the split's `egui::Id`.
- **Resolving stored ratios:** Multiply each stored fraction by `usable`, clamp against per-pane minimum floors, and if the container is smaller than the sum of minimums, scale proportionally to fit (without mutating the stored ratios).
- **Min-size floors (builder call):**
  - `SizeSpec::Fill { min }` → `min`
  - `SizeSpec::Fraction { min, .. }` → `min` (user drags may exceed initial `max`)
  - `SizeSpec::Fixed(px)` inside a resizable split (e.g., sidebars) → `(px * 0.5).clamp(80.0, px)`
- **Drag & Reset:**
  - Each divider between pane `i` and `i + 1` allocates an interactive handle centered in the gap (default gap floored to `6.0` px when resizable and not explicitly overridden; handle hit thickness `>= 6.0` px).
  - Dragging shifts `delta / usable` between pane `i` and pane `i + 1`, clamped so neither pane drops below its minimum floor.
  - Double-clicking any divider clears the temp override for that split ID, immediately restoring default `SizeSpec` sizing.
  - If `panes.len()` changes or stored ratios are non-finite, discard the override and fall back to `solve_axis`.

### Call-Site Scope
- **Resizable (`.resizable(true)`):**
  - `app.rs`: `main_shell_split` — `.resizable(!self.bottom_dock_collapsed)` (locked when collapsed).
  - `screens/spectrogram/mod.rs`: `spectrogram_main_split` (sidebar + workspace) and a nested `spectrogram_plots_split` (bar plot + waterfall) inside the outer non-resizable `spectrogram_right_split` (keeping `time_sel` and `lut` locked).
  - `screens/measure.rs`: `grid_2x2` (internal splits resizable).
  - `tabs/isotopics.rs`: `isotopics_main_split` (3 columns) and `spectrum_derivatives_split` (3 rows).
  - `tabs/real_time_values.rs`: `realtime_values_split` and `realtime_plots_split`.
  - `tabs/spectrogram_rois.rs`: `spectrogram_rois_split`.
  - `windows/efficiency.rs`: `efficiency_main_split`.
  - `windows/settings.rs`: `settings_two_pane`.
  - `windows/documentation.rs`: `doc_win_split`.
- **Locked (default `.resizable(false)`):**
  - `tabs/console.rs`: `console_tab_split`, `console_input_split`.
  - `tabs/isotopics.rs`: `isotopics_search_bar`.
  - `screens/spectrogram/mod.rs`: outer `spectrogram_right_split`, `spectrogram_lut_strip`.
  - `screens/map/mod.rs`: `map_main_split`, `map_canvas_and_lut`, `map_status_bar`.

### Documentation & Verification
- Update `docs/architecture/luracs-egui.md` (and any related architecture docs) to reflect opt-in resizable `Split` behavior.
- Add unit tests in `layout.rs` covering ratio solving, drag clamping, proportional window resizing, double-click reset, and pane-count invalidation, plus integration coverage in `layout_regression.rs` verifying that untouched layouts remain unchanged and dragging `main_shell_split` adjusts pane rects.
