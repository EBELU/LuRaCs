# Background Modes, SNIP Gamma Tool, Uncertainty Band, and ROI Normalization Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Slim Spectrum background modes to measured-only (`None`/`Overlay`/`Subtract`), add ROI peak-height normalization (`Norm to <ROI>`), add `View → Spectrum → Show Uncertainty Band` (shaded Poisson band), and move SNIP/Adaptive SNIP into a live-preview `Gamma Tools → SNIP` window.

**Architecture:** Extend `luracs-core` (`TempSettings` + `AppCommand::EstimateContinuumBackground`) to carry the uncertainty-band toggle and full `ContinuumBaselineConfig`. Refactor `luracs-egui-kit` (`BkgDisplayMode`, `SpectrumPlotState`, `spectrum_bkg_options.rs`, `menu_bar.rs`, `layouts.rs`) so background mode, ROI normalization, and shaded Poisson bands compose cleanly. Build `SnipWindow` in `luracs-egui-tools`, then wire commands, panels, Inspector, and architecture docs in `luracs-egui`.

**Tech Stack:** Rust, `eframe`/`egui`, `craft-ui-widgets`, `rsplot::Plot1D` (`Baseline::PerPoint` filled curves), `luracs-numerics` (`estimate_continuum_baseline`, `estimate_adaptive_snip_with_fwhm`).

**Spec:** `docs/superpowers/specs/2026-12-21-background-snip-uncertainty-norm-design.md`

## Global Constraints

- Keep `luracs-numerics` (`baseline.rs`, `significance.rs`) and `luracs-headless` CLI `baseline` command working without breaking existing APIs or tests.
- Never expose `arPLS` in the `SNIP` Gamma Tool UI (only `SNIP` and `Adaptive SNIP`).
- Keep `Measured Overlay` and `Measured Subtract` options (`Live Time`, `Manual α`, `Anchor Window`, `Peak Lock`, gain alignment, signed subtract, `Create Net Spectrum`) intact.
- Use Craft UI widgets (`CraftSelect`, `NumberField`, `Checkbox`, `Button`, `render_footer_bar`) — never raw `egui` controls (`no_raw_egui_controls` test must pass).
- Verify `cargo test`, `ui_crowding_audit`, `layout_regression`, and `cargo clippy --workspace --all-targets -- -D warnings` pass before committing; keep `Cargo.lock` unstaged and never push.

## Review Focus

1. **Log Y mode + Poisson uncertainty band:** When `y - k·σ <= 0` in Log Y mode, clamping `lower` to a small positive floor (e.g. `1e-12` or `0.5 * min_positive_y`) prevents NaN/dropped fill polygons in `rsplot`.
2. **ROI deleted while selected for normalization:** Deleting the ROI stored in `SpectrumPlotState::norm_roi` must reset `norm_roi` to `None` cleanly without panicking or leaving stale Y-axis labels.
3. **ROI peak height is zero or empty:** When a visible spectrum has all-zero counts (or no channels) inside the selected ROI `[e_lo, e_hi]`, normalization must skip dividing by zero and leave that spectrum unscaled.
4. **Adaptive SNIP with uncalibrated or uninstrumented spectrum:** In `SnipWindow` and `EstimateContinuumBackground`, if the target spectrum has no resolution curve, fall back cleanly to `estimate_continuum_baseline` (which auto-estimates FWHM) instead of failing.
5. **Measured Subtract + Uncertainty Band + ROI Normalization combined:** When all three are active simultaneously, uncertainty propagation uses `sqrt(N_fg/t_fg² + α²·N_bg/t_bg²)` and both the subtracted curve and its `±k·σ` band divide by the same ROI peak height `H_ROI`.

---

### Task 1: Core settings and `EstimateContinuumBackground` config support

**Files:**
- Modify: `crates/luracs-core/src/settings.rs:445-465,1530-1550`
- Modify: `crates/luracs-core/src/core/events.rs:450-460`
- Modify: `crates/luracs-core/src/core/dispatcher.rs:870-935`
- Modify: `frontends/luracs-headless/src/script_engine.rs:1098-1115`
- Modify: `frontends/luracs-mobile/src-tauri/src/commands/spectra.rs:200-215` (if compiled in workspace or keep in sync)

**Interfaces:**
- Produces:
  - `TempSettings::spectrum_view_show_uncertainty_band: bool` (default `false`)
  - `AppCommand::EstimateContinuumBackground { target_spectrum: String, method: ContinuumMethod, config: ContinuumBaselineConfig }`

- [ ] **Step 1: Add unit test in `crates/luracs-core` for `EstimateContinuumBackground` with `AdaptiveSnip` and custom `ContinuumBaselineConfig`**
  Assert that dispatching `EstimateContinuumBackground` with `ContinuumMethod::Snip` and `ContinuumMethod::AdaptiveSnip` (custom `snip_lls_transform`, `snip_decreasing`, `adaptive_snip_fwhm_mult`, `max_half_window`) attaches a background spectrum to `target_spectrum` with matching channel count and finite non-negative baseline values, including when the spectrum has no instrument resolution curve.
- [ ] **Step 2: Run test to verify it fails**
  Run: `cargo test -p luracs-core estimate_continuum`
  Expected: FAIL (field `config` does not exist on `AppCommand::EstimateContinuumBackground`).
- [ ] **Step 3: Update `TempSettings`, `AppCommand::EstimateContinuumBackground`, dispatcher, and callers**
  - Add `pub spectrum_view_show_uncertainty_band: bool` (default `false`) to `TempSettings` in `crates/luracs-core/src/settings.rs`.
  - Replace `max_half_window: Option<usize>` with `config: ContinuumBaselineConfig` on `AppCommand::EstimateContinuumBackground` in `events.rs`.
  - In `dispatcher.rs`, pass `&config` to `estimate_continuum_baseline` (and when `method == ContinuumMethod::AdaptiveSnip`, compute per-channel FWHM from the spectrum's instrument resolution + energy calibration if available and call `estimate_adaptive_snip_with_fwhm`, falling back to `estimate_continuum_baseline` otherwise).
  - Update `script_engine.rs` and `frontends/luracs-mobile/src-tauri/src/commands/spectra.rs` to construct `ContinuumBaselineConfig { max_half_window, ..Default::default() }`.
- [ ] **Step 4: Run tests to verify they pass**
  Run: `cargo test -p luracs-core -p luracs-headless`
  Expected: PASS.
- [ ] **Step 5: Commit**
  `git commit -m "feat(core): add uncertainty band setting and full SNIP config to EstimateContinuumBackground"`

---

### Task 2: Slim `BkgDisplayMode`, add ROI peak-height normalization, and render Poisson uncertainty band in `luracs-egui-kit`

**Files:**
- Modify: `frontends/luracs-egui-kit/src/widgets/spectrum_plot.rs`
- Modify: `frontends/luracs-egui-kit/src/widgets/spectrum_bkg_options.rs`
- Modify: `frontends/luracs-egui-kit/src/widgets/menu_bar.rs`
- Modify: `frontends/luracs-egui-kit/src/layouts.rs`

**Interfaces:**
- Consumes: `TempSettings::spectrum_view_show_uncertainty_band`
- Produces:
  - `BkgDisplayMode` with 3 variants: `None` ("No Background"), `Overlay` ("Measured Overlay"), `Subtract` ("Measured Subtract")
  - `SpectrumPlotState::norm_roi: Option<String>` (ROI tag)
  - `SpectrumPlotState::show_uncertainty_band: bool` and `SpectrumPlotState::uncertainty_sigma: f64` (default `1.0`)
  - Pure helper functions tested directly:
    - `compute_roi_peak_height(x: &[f64], y: &[f64], e_region: (f64, f64)) -> Option<f64>`
    - `compute_poisson_uncertainty_band(y: &[f64], raw_fg: &[f64], fg_live_time: f64, cps: bool, sub_bg: Option<(&[f64], f64, f64)>, norm_scale: f64, k_sigma: f64, log_y: bool) -> (Vec<f64>, Vec<f64>)`
  - `MenuBarViewState::show_uncertainty_band: bool` and `View → Spectrum → Show Uncertainty Band` (`"view.spectrum.uncertainty_band"`)
  - `Gamma Tools → SNIP...` (`"gamma.snip.open"`) and `PanelId::Snip`

- [ ] **Step 1: Write failing unit tests in `spectrum_plot.rs`**
  Add tests for:
  1. `BkgDisplayMode::ALL` contains only `[None, Overlay, Subtract]`.
  2. `compute_roi_peak_height` returns `Some(max_y)` inside `[e_lo, e_hi]` and `None` when empty or all-zero.
  3. `compute_poisson_uncertainty_band` computes exact `y ± k·√N` (Counts), `y ± k·√N/t` (CPS), error-propagated `Measured Subtract` with scale `α`, combined ROI normalization scaling `1/H_ROI`, and positive clamping of `lower` when `log_y == true`.
  4. Deleted `norm_roi` tag automatically resets `state.norm_roi` to `None` during render/sync.
- [ ] **Step 2: Run test to verify it fails**
  Run: `cargo test -p luracs-egui-kit spectrum_plot`
  Expected: FAIL (helpers/fields do not exist yet).
- [ ] **Step 3: Implement `BkgDisplayMode` slimming, ROI normalization, Poisson band rendering, Options popover cleanup, `MenuBarViewState`, and `PanelId::Snip`**
  - Slim `BkgDisplayMode` to `{ None, Overlay, Subtract }` and clean up `spectrum_bkg_options.rs` (remove continuum/hybrid/Z-score/Mariscotti UI & evaluation branches; add compact `Uncertainty Band` sigma selector `1σ / 2σ / 3σ` in the `Options` popover).
  - Add `norm_roi: Option<String>`, `show_uncertainty_band: bool`, `uncertainty_sigma: f64` to `SpectrumPlotState`.
  - In Spectrum toolbar (`spectrum_plot.rs`), add a compact `CraftSelect` right next to the background mode dropdown: `No Norm` + `Norm to <alias>` for each ROI in `roi_mgr.roi_registry`. Auto-clear `norm_roi` if the tag no longer exists.
  - Apply `1.0 / peak_h` scaling to the foreground curve, measured overlay curve, and uncertainty band when `norm_roi` is active, and update the Y-axis label to `"Normalized (<alias>)"`.
  - When `show_uncertainty_band` is `true`, add a translucent filled `CurveData` band (`fill = true`, `baseline = Baseline::PerPoint(lower)`, `line_style = LineStyle::None`, alpha ~55) before the primary spectrum curve.
  - Add `show_uncertainty_band: bool` + `"view.spectrum.uncertainty_band"` in `menu_bar.rs` (`View → Spectrum`), `"gamma.snip.open"` in `Gamma Tools`, and `PanelId::Snip` in `layouts.rs`.
- [ ] **Step 4: Run tests to verify they pass**
  Run: `cargo test -p luracs-egui-kit`
  Expected: PASS.
- [ ] **Step 5: Commit**
  `git commit -m "feat(egui-kit): slim background modes, add ROI peak normalization and Poisson uncertainty band"`

---

### Task 3: Build `SnipWindow` Gamma Tool in `luracs-egui-tools`

**Files:**
- Create: `frontends/luracs-egui-tools/src/snip.rs`
- Modify: `frontends/luracs-egui-tools/src/lib.rs`

**Interfaces:**
- Consumes: `AppCommand::EstimateContinuumBackground`, `luracs_numerics::{ContinuumBaselineConfig, ContinuumMethod, estimate_continuum_baseline, estimate_adaptive_snip_with_fwhm}`
- Produces:
  - `pub struct SnipWindow` exported from `luracs-egui-tools` with `new(render_state: Option<&RenderState>) -> Self`, `retheme(&mut self, colors: &ResolvedPlotColors)`, `render(&mut self, ui: &mut egui::Ui, spectrum_mgr: &SpectrumManager, settings: &Settings) -> bool` (returns `true` if Close clicked), and `pub gui_actions: GuiActionQueue`.

- [ ] **Step 1: Write failing tests in `frontends/luracs-egui-tools/src/snip.rs`**
  - `test_snip_window_preview_computes_snip_and_adaptive_snip_without_resolution_curve`: verifies both `SNIP` and `Adaptive SNIP` produce finite non-negative continuum arrays and net arrays on a synthetic spectrum (with and without resolution curve).
  - `test_snip_window_kittest_apply_queues_estimate_continuum_background`: verifies selecting a spectrum, toggling `Adaptive SNIP` / `LLS Transform` / `Decreasing Window` / custom half-window, and clicking `Apply as Background` queues `AppCommand::EstimateContinuumBackground` with the exact `ContinuumBaselineConfig`.
  - `test_snip_window_empty_disables_apply`: verifies `Apply as Background` is disabled when no spectra are loaded.
- [ ] **Step 2: Run test to verify it fails**
  Run: `cargo test -p luracs-egui-tools snip`
  Expected: FAIL (`snip` module does not exist yet).
- [ ] **Step 3: Implement `SnipWindow` in `frontends/luracs-egui-tools/src/snip.rs` and export from `lib.rs`**
  - Left/top compact controls using Craft widgets (`CraftSelect` for Spectrum and Method `[SNIP, Adaptive SNIP]`, `Checkbox` for Auto Half-Window, `NumberField` for Max Half-Window, `Checkbox` for LLS Transform and Decreasing Window, `NumberField` for FWHM Multiplier when Adaptive SNIP is active, `Checkbox` for Show Net Preview and Log Y).
  - Live `rsplot::Plot1D` preview showing Foreground, estimated Continuum (dashed), and optional Net preview, cached by parameter + spectrum data signature.
  - Footer bar via `render_footer_bar` with `Apply as Background` (primary) and `Close`.
- [ ] **Step 4: Run tests to verify they pass**
  Run: `cargo test -p luracs-egui-tools`
  Expected: PASS.
- [ ] **Step 5: Commit**
  `git commit -m "feat(egui-tools): add live-preview SNIP Gamma Tool window"`

---

### Task 4: Wire `SnipWindow`, `Show Uncertainty Band`, and ROI Normalization into `luracs-egui` and update tests/docs

**Files:**
- Modify: `frontends/luracs-egui/src/app/commands.rs`
- Modify: `frontends/luracs-egui/src/app/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/mod.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/viewer.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/inspector.rs`
- Modify: `frontends/luracs-egui/src/gui/workbench/ribbon.rs`
- Modify: `frontends/luracs-egui-screens/src/spectrum.rs` (propagate `show_uncertainty_band` from `settings.temp`)
- Modify: `frontends/luracs-egui/src/app/tests.rs`
- Modify: `frontends/luracs-egui/tests/ui_crowding_audit.rs`
- Modify: `frontends/luracs-egui/tests/layout_regression.rs`
- Modify: `docs/architecture/` (sync Gamma Tools / command list if referenced)

**Interfaces:**
- Consumes: `SnipWindow`, `PanelId::Snip`, `BkgDisplayMode`, `SpectrumPlotState::{norm_roi, show_uncertainty_band, uncertainty_sigma}`, `TempSettings::spectrum_view_show_uncertainty_band`

- [ ] **Step 1: Wire commands, menu bar, workbench panel, spectrum screen, and inspector**
  - Register `"gamma.snip.open"` ("SNIP") and `"view.spectrum.uncertainty_band"` ("Show Uncertainty Band") in `commands.rs`, `ribbon.rs`, `app/mod.rs`, and `workbench/viewer.rs`.
  - Hold `pub snip_window: SnipWindow` on `GuiState`, render it in `PanelId::Snip`, retheme it on theme changes, and drain `snip_window.gui_actions`.
  - Propagate `settings.temp.spectrum_view_show_uncertainty_band` into combined and tabbed `SpectrumPlotState` in `luracs-egui-screens/src/spectrum.rs`.
  - Update `inspector.rs` to show `Show Uncertainty Band` checkbox alongside `Show ROI Labels`, the 3-mode `BkgDisplayMode` dropdown, and the `Norm to <ROI>` selector.
- [ ] **Step 2: Add integration, crowding audit, and layout regression tests**
  - In `frontends/luracs-egui/src/app/tests.rs`: verify `"view.spectrum.uncertainty_band"` toggles `settings.temp.spectrum_view_show_uncertainty_band` and `"gamma.snip.open"` opens `PanelId::Snip`.
  - In `ui_crowding_audit.rs` and `layout_regression.rs`: include `SnipWindow` so its layout and footer visibility are audited at default and minimum sizes.
- [ ] **Step 3: Run full verification suite**
  Run:
  `cargo test -p luracs-core -p luracs-headless -p luracs-egui-kit -p luracs-egui-tools -p luracs-egui-screens -p luracs-egui && cargo clippy --workspace --all-targets -- -D warnings`
  Expected: All tests pass, 0 crowding findings, 0 clippy warnings.
- [ ] **Step 4: Check and update `docs/architecture/` if needed, then commit**
  Validate any updated Markdown links/Mermaid diagrams, then commit atomically without staging `Cargo.lock` and without pushing.
