# Resizable Proportional Splits Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add opt-in, session-only draggable proportional splitters with double-click reset to `Split` in `luracs-egui` and enable them on all major workspace/sidebar dividers.

**Architecture:** Extend `Split` in `frontends/luracs-egui/src/gui/layout.rs` with `.resizable(bool)` (default `false`). Untouched splits continue using `solve_axis` verbatim; once a user drags a divider, `Split` stores normalized pane fractions (`Vec<f32>` summing to `1.0`) in `egui` temp memory (`ui.ctx().data_mut`) so window resizes scale proportionally and app restarts reset the layout.

**Tech Stack:** Rust, `eframe` / `egui`, `egui_kittest`, `cargo test`, `cargo clippy`.

**Spec:** `docs/superpowers/specs/2026-12-14-egui-resizable-splits-design.md`

## Global Constraints

- Default `Split` behavior (`.resizable(false)`) must remain byte-for-byte identical in sizing and gap calculation.
- Drag state must live strictly in `egui` temp memory (session-only; no disk or settings persistence).
- Resizable splits with no explicit `.gap(...)` floor their default gap to `6.0` px; divider hit targets are at least `6.0` px thick and centered in the gap.
- Minimum floors during drag and ratio solving: `Fill { min }` → `min`, `Fraction { min, .. }` → `min` (drags may exceed initial `Fraction::max`), `Fixed(px)` → `(px * 0.5).clamp(80.0, px)`.
- Double-clicking any divider handle clears the temp override for that split ID, immediately restoring default `SizeSpec` sizing.
- All existing `layout_regression.rs` and `luracs-egui` unit tests must continue to pass without weakening untouched layout assertions.

## Review Focus

- **Window shrinks below sum of pane mins after a user drag:** `solve_ratios` must proportionally scale panes to fit inside `avail_rect` without mutating or corrupting the stored ratios so expanding the window later restores the user's proportions.
- **Pane count changes dynamically under the same split ID (or corrupt/non-finite temp data):** `Split::show` must discard mismatched or non-finite stored ratios and fall back cleanly to `solve_axis`.
- **Collapsed bottom dock (`main_shell_split`):** When `bottom_dock_collapsed` is `true`, `.resizable(false)` must prevent dragging the collapsed strip, and uncollapsing must restore normal resizable behavior.
- **Drag beyond neighbor minimum floor:** Dragging aggressively past the edge of a pane must clamp at the neighbor's minimum floor without inverting rects, producing negative sizes, or causing ratio sum drift away from `1.0`.
- **Nested splits (`spectrogram_right_split` -> `spectrogram_plots_split`, `grid_2x2`, `realtime_values_split` -> `realtime_plots_split`):** Inner and outer splits must use distinct `egui::Id`s so dragging or double-clicking one divider never affects an enclosing or sibling split.

---

### Task 1: Resizable `Split` & `grid_2x2` Engine in `layout.rs`

**Files:**
- Modify: `frontends/luracs-egui/src/gui/layout.rs:1-641`

**Interfaces:**
- Produces:
  - `pub fn solve_ratios(available: f32, gap: f32, specs: &[SizeSpec], ratios: &[f32]) -> Vec<f32>`
  - `pub fn apply_drag_delta(ratios: &mut [f32], specs: &[SizeSpec], available: f32, gap: f32, divider_idx: usize, delta_px: f32) -> bool`
  - `Split::resizable(self, resizable: bool) -> Self` (default `false`)
  - `grid_2x2(...)` updated to enable `.resizable(true)` on its internal splits.

- [ ] **Step 1: Write failing unit tests in `frontends/luracs-egui/src/gui/layout.rs`**

Add unit tests inside `mod tests` covering:
1. `solve_ratios_proportional_scaling_and_min_floor_clamping`:
   - Given `specs = [Fill { min: 100.0 }, Fill { min: 100.0 }]`, `ratios = [0.25, 0.75]`, `gap = 6.0`:
     - At `available = 1006.0` (`usable = 1000.0`), returns `[250.0, 750.0]`.
     - At `available = 506.0` (`usable = 500.0`), returns `[125.0, 375.0]` (proportional scaling).
     - At `available = 246.0` (`usable = 240.0`), pane 0's `0.25 * 240 = 60` is clamped up to `100.0` and pane 1 shrinks to `140.0`.
     - At `available = 106.0` (`usable = 100.0`, smaller than sum of mins `200.0`), scales proportionally to `[50.0, 50.0]`.
2. `apply_drag_delta_clamps_to_min_floors_and_preserves_sum`:
   - Given `specs = [Fixed(200.0), Fill { min: 200.0 }]`, `ratios = [0.4, 0.6]`, `available = 1006.0`, `gap = 6.0`:
     - Dragging `divider_idx = 0` by `-500.0` clamps pane 0 at `Fixed(200.0)` floor `(200.0 * 0.5).clamp(80.0, 200.0) = 100.0` (`ratios[0] ≈ 0.10`, `ratios[1] ≈ 0.90`, sum `≈ 1.0`).
     - Dragging `divider_idx = 0` by `+2000.0` clamps pane 1 at `200.0` (`ratios[0] ≈ 0.80`, `ratios[1] ≈ 0.20`, sum `≈ 1.0`).
3. `resizable_split_drag_scales_proportionally_and_double_click_resets`:
   - Run an `egui::Context` with a `Split::horizontal("drag_test").resizable(true)` containing `Fraction { ratio: 0.30, min: 100.0, max: Some(250.0) }` and `Fill { min: 100.0 }` inside an `800x400` central panel (`Frame::NONE`):
     - Frame 1 (untouched): verify pane 0 matches default `solve_axis` width.
     - Simulate pointer press + drag `+120.0` px + release on the divider midpoint: verify pane 0 grows past `250.0` (proving drags can exceed initial `Fraction::max`) and pane 1 shrinks accordingly.
     - Resize `screen_rect` to `1200x400`: verify pane 0 / usable matches the dragged ratio proportionally.
     - Shrink `screen_rect` to `120x400` (cramped) and then back to `1200x400`: verify cramped frame stays within `avail_rect` without inverting, and expanding back to `1200x400` preserves the dragged ratio.
     - Simulate double-click on the divider midpoint: verify next frame restores the default untouched width.
4. `resizable_split_discards_mismatched_or_non_finite_temp_ratios`:
   - Pre-insert `vec![f32::NAN, 0.5]` and `vec![0.5]` into temp data for a 2-pane resizable split ID; verify `Split::show` falls back to `solve_axis` with finite non-inverted rects.

- [ ] **Step 2: Run targeted unit tests to verify they fail**

Run: `cargo test -p luracs-egui gui::layout::tests`
Expected: FAIL to compile (`solve_ratios`, `apply_drag_delta`, `Split::resizable` not defined).

- [ ] **Step 3: Implement resizable `Split` and helpers in `frontends/luracs-egui/src/gui/layout.rs`**

1. Update module and struct doc comments to describe opt-in session-only resizable splits.
2. Add `const MIN_RESIZABLE_GAP: f32 = 6.0;` and `fn min_floor_for_spec(spec: SizeSpec) -> f32`:
   - `SizeSpec::Fill { min }` → `sanitize_non_neg(min)`
   - `SizeSpec::Fraction { min, .. }` → `sanitize_non_neg(min)`
   - `SizeSpec::Fixed(px)` → `let px = sanitize_non_neg(px); (px * 0.5).clamp(80.0_f32.min(px), px)`
3. Implement `pub fn solve_ratios(available: f32, gap: f32, specs: &[SizeSpec], ratios: &[f32]) -> Vec<f32>`:
   - Validate `specs.len() == ratios.len()`, finite non-negative `ratios` with positive sum; otherwise fall back to `solve_axis(available, gap, specs)`.
   - Compute `usable = (available - total_gap).max(0.0)`; normalize ratios to sum `1.0`, compute initial `sizes[i] = (usable * norm[i]).max(min_floor_for_spec(specs[i]))`.
   - If `sum(sizes) > usable`, shrink panes with slack above `min_floor_for_spec` proportionally; if a deficit still remains, proportionally scale all panes by `usable / current_total`.
4. Implement `pub fn apply_drag_delta(ratios: &mut [f32], specs: &[SizeSpec], available: f32, gap: f32, divider_idx: usize, delta_px: f32) -> bool`:
   - Guard bounds (`divider_idx + 1 < ratios.len()`, `ratios.len() == specs.len()`, finite non-zero `delta_px`, `usable > 0.0`).
   - Compute current pixel sizes for pair `(a, b) = (divider_idx, divider_idx + 1)` from `ratios[a] * usable` and `ratios[b] * usable`, with `pair_px = a_px + b_px`.
   - Clamp `new_a_px` to `[min_a, (pair_px - min_b).max(min_a)]` (or proportional split if `pair_px < min_a + min_b`).
   - Write back `ratios[a] = new_a_px / usable`, `ratios[b] = (pair_px - new_a_px) / usable`, re-normalize `ratios` to sum `1.0`, and return `true` if changed.
5. Add `resizable: bool` field (default `false`) and `#[must_use] pub const fn resizable(mut self, resizable: bool) -> Self` to `Split`.
6. In `Split::show`:
   - Compute `split_id = ui.id().with(("luracs_split", self.id_hash))`.
   - When `self.resizable && self.panes.len() >= 2`:
     - Default gap uses `default_gap.max(MIN_RESIZABLE_GAP)` when `self.gap` is `None`.
     - Read `stored_ratios: Option<Vec<f32>>` from `ui.ctx().data(|d| d.get_temp::<Vec<f32>>(split_id))`; discard if invalid length or non-finite/non-positive sum.
     - Compute `sizes` via `solve_ratios` if `stored_ratios` is `Some`, else `solve_axis`.
     - Track divider boundary positions between consecutive panes while rendering each pane.
     - After rendering panes, for each divider `idx`, construct a centered `handle_rect` of thickness `effective_gap.max(MIN_RESIZABLE_GAP)` clamped inside `avail_rect`, call `ui.interact(handle_rect, split_id.with(("divider", idx)), egui::Sense::click_and_drag())`:
       - Set cursor icon (`ResizeHorizontal` / `ResizeVertical`) when `hovered() || dragged()`.
       - Paint a subtle 2 px centered line in the gap (`visuals.widgets.active.bg_stroke` when dragged, `visuals.widgets.hovered.bg_stroke` when hovered).
       - If `double_clicked()`, mark reset; else if `dragged()`, capture `(idx, axis_delta)`.
     - Apply reset (`d.remove_temp::<Vec<f32>>(split_id)`) or drag (`apply_drag_delta` on existing ratios or newly normalized `sizes`, then `d.insert_temp(split_id, next_ratios)`) and `ui.ctx().request_repaint()`.
7. Update `grid_2x2` to call `.resizable(true)` on its vertical and both horizontal `Split` instances.

- [ ] **Step 4: Run `layout` tests and verify they pass**

Run: `cargo test -p luracs-egui gui::layout::tests`
Expected: PASS (all existing and new tests green).

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/gui/layout.rs
git commit -m "feat(egui): add opt-in session-only resizable proportional Split"
```

---

### Task 2: Enable `.resizable(true)` Across Major `luracs-egui` Views & Add Integration Tests

**Files:**
- Modify: `frontends/luracs-egui/src/app.rs:488-505`
- Modify: `frontends/luracs-egui/src/gui/screens/spectrogram/mod.rs:458-525`
- Modify: `frontends/luracs-egui/src/gui/tabs/isotopics.rs:209-240,595-635`
- Modify: `frontends/luracs-egui/src/gui/tabs/real_time_values.rs:161-202`
- Modify: `frontends/luracs-egui/src/gui/tabs/spectrogram_rois.rs:191-205`
- Modify: `frontends/luracs-egui/src/gui/windows/efficiency.rs:647-675`
- Modify: `frontends/luracs-egui/src/gui/windows/settings.rs:432-480`
- Modify: `frontends/luracs-egui/src/gui/windows/documentation.rs:75-95`
- Test: `frontends/luracs-egui/tests/layout_regression.rs`

**Interfaces:**
- Consumes: `Split::resizable(bool)` from Task 1.

- [ ] **Step 1: Write failing integration test in `frontends/luracs-egui/tests/layout_regression.rs`**

Add `main_shell_split_drag_resize_reset_and_collapsed_lock`:
- Boot a headless `Harness` at `1280x800` with `Gui`.
- Record initial `top_h_0 = last_top_pane_rect.height()` and `bottom_h_0 = last_bottom_pane_rect.height()`.
- Compute the divider midpoint `y = (last_top_pane_rect.max.y + last_bottom_pane_rect.min.y) * 0.5`, `x = last_central_rect.center().x`.
- Drag the divider upward by `80.0` px via `egui::Event::PointerMoved` / `PointerButton` events and step frames:
  - Assert `last_bottom_pane_rect.height() > bottom_h_0 + 40.0` and `last_top_pane_rect.height() < top_h_0 - 40.0`.
- Double-click the new divider midpoint and step frames:
  - Assert `last_bottom_pane_rect.height()` returns within `2.0` px of `bottom_h_0`.
- Set `gui.bottom_dock_collapsed = true`, run frames, record `collapsed_h = last_bottom_pane_rect.height()`, attempt to drag the collapsed boundary upward by `80.0` px, and assert `last_bottom_pane_rect.height()` stays within `1.0` px of `collapsed_h`.

- [ ] **Step 2: Run the new integration test to verify it fails**

Run: `cargo test -p luracs-egui --test layout_regression main_shell_split_drag_resize_reset_and_collapsed_lock`
Expected: FAIL (`last_bottom_pane_rect.height()` did not grow because `main_shell_split` is not resizable yet).

- [ ] **Step 3: Enable `.resizable(true)` at all approved call sites**

1. `frontends/luracs-egui/src/app.rs`: `Split::vertical("main_shell_split").resizable(!self.bottom_dock_collapsed)`.
2. `frontends/luracs-egui/src/gui/screens/spectrogram/mod.rs`:
   - `Split::horizontal("spectrogram_main_split").resizable(true)`.
   - Nest `bar_plot` (`SizeSpec::Fraction { ratio: 0.25, min: 100.0, max: Some(220.0) }`) and `waterfall` (`SizeSpec::Fill { min: 160.0 }`) inside `Split::vertical("spectrogram_plots_split").resizable(true)` as the first `SizeSpec::Fill { min: 260.0 }` pane of the non-resizable `Split::vertical("spectrogram_right_split")` (keeping `time_sel` and `lut` locked as `Fixed` panes).
3. `frontends/luracs-egui/src/gui/tabs/isotopics.rs`:
   - `Split::vertical("spectrum_derivatives_split").resizable(true)`.
   - `Split::horizontal("isotopics_main_split").resizable(true)`.
   - Leave `isotopics_search_bar` locked.
4. `frontends/luracs-egui/src/gui/tabs/real_time_values.rs`:
   - `Split::horizontal("realtime_values_split").resizable(true)`.
   - `Split::horizontal("realtime_plots_split").resizable(true)`.
5. `frontends/luracs-egui/src/gui/tabs/spectrogram_rois.rs`:
   - `Split::horizontal("spectrogram_rois_split").resizable(true)`.
6. `frontends/luracs-egui/src/gui/windows/efficiency.rs`:
   - `Split::vertical("efficiency_main_split").resizable(true)`.
7. `frontends/luracs-egui/src/gui/windows/settings.rs`:
   - `Split::horizontal("settings_two_pane").resizable(true)`.
8. `frontends/luracs-egui/src/gui/windows/documentation.rs`:
   - `Split::horizontal("doc_win_split").resizable(true)`.
9. Keep `console.rs` (`console_tab_split`, `console_input_split`), `spectrogram_lut_strip`, and `map/mod.rs` (`map_main_split`, `map_canvas_and_lut`, `map_status_bar`) untouched (non-resizable).

- [ ] **Step 4: Run full `luracs-egui` test suite and Clippy**

Run:
- `cargo test -p luracs-egui`
- `cargo clippy -p luracs-egui --all-targets -- -D warnings`
Expected: PASS with zero warnings.

- [ ] **Step 5: Commit**

```bash
git add frontends/luracs-egui/src/ frontends/luracs-egui/tests/layout_regression.rs
git commit -m "feat(egui): enable resizable splitters on major workspaces and sidebars"
```

---

### Task 3: Update Architecture Documentation

**Files:**
- Modify: `docs/architecture/luracs-egui.md`
- Check & modify if needed: `docs/architecture.md`, `docs/architecture/flows/spectrogram-and-map.md`

- [ ] **Step 1: Update architecture docs for opt-in resizable `Split`**

Update descriptions in `docs/architecture/luracs-egui.md` (and any matching references in `docs/architecture.md` or `docs/architecture/flows/spectrogram-and-map.md`) so they describe proportional layouts with opt-in session-only draggable splitters rather than strictly non-movable splits.

- [ ] **Step 2: Validate Markdown links, code fences, and Mermaid syntax**

Verify all relative links resolve, code fences are balanced, and Mermaid labels contain no raw `<T>` HTML-like tags or unquoted special characters.

- [ ] **Step 3: Commit**

```bash
git add docs/architecture/
git commit -m "docs(architecture): document opt-in resizable Split layouts in luracs-egui"
```
