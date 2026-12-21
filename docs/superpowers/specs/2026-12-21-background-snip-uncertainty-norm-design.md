# Spectrum Background Modes, SNIP Gamma Tool, Poisson Uncertainty Band, and ROI Normalization

**Date:** 2026-12-21
**Status:** Approved

## Intent & Why

The Spectrum toolbar's background dropdown currently exposes 11 modes (`Continuum Overlay`, `Continuum Subtract`, `Hybrid`, `Significance (Li & Ma σ)`, `Z-Score [σ]`, `Ratio`, `Matched Filter`, plus `No Background` / `Measured Overlay` / `Measured Subtract`). That causes three practical UX and physics issues:

1. **SNIP / Adaptive SNIP** only works reliably on high-resolution HPGe spectra; exposing it directly in the main spectrum toolbar invites accidental misuse on scintillator spectra. Moving it into a dedicated **Gamma Tools → SNIP** tool lets users preview and tune SNIP intentionally, then attach the resulting continuum as the target spectrum's background.
2. **Poisson uncertainty** belongs in **View → Spectrum** as a visual confidence band around each channel (shaded `y ± k·σ` envelope) rather than replacing the primary spectrum curve with a Li & Ma σ trace.
3. **ROI peak-height normalization (`Norm to <ROI>`)** gives scintillator users (e.g., RadiaCode where the Compton continuum often exceeds the photopeak) a direct photofraction/relative-height view that composes with `Measured Overlay` and `Measured Subtract`.

## Goals

- **Slim `BkgDisplayMode`** to 3 modes: `No Background`, `Measured Overlay`, `Measured Subtract`.
- **Add `Norm` selector** in the Spectrum toolbar (and Spectrum Inspector) with `No Norm` + `Norm to <ROI>` for each defined ROI, dividing each displayed spectrum (and its background overlay and uncertainty band) by its max channel height inside `[roi.e_region.0, roi.e_region.1]`.
- **Add `View → Spectrum → Show Uncertainty Band`** rendering a semi-transparent per-channel Poisson uncertainty band (`±1σ` default, with `1σ / 2σ / 3σ` configurable in the toolbar `Options` popover) using `rsplot`'s `Baseline::PerPoint` filled band, with error propagation in `Measured Subtract` mode and positive clamping in Log Y mode.
- **Add `Gamma Tools → SNIP`** (`SnipWindow` in `luracs-egui-tools`) with live `Plot1D` preview (Foreground + SNIP continuum + optional Net preview), controls for Spectrum, Method (`SNIP` / `Adaptive SNIP`), Half-Window, LLS transform, Decreasing window, and Adaptive FWHM multiplier, and an **Apply as Background** action wired via `AppCommand::EstimateContinuumBackground`.
- **Preserve `luracs-numerics` and `luracs-headless`** baseline/significance functions so CLI scripts and library callers remain unbroken.

## Non-Goals / Anti-Goals

- Do not remove `luracs-numerics` baseline or significance algorithms (`arpls`, `li_ma_significance`, `mariscotti_significance`, etc.).
- Do not expose `arPLS` in the `SNIP` Gamma Tool UI (the tool is intentionally focused on `SNIP` and `Adaptive SNIP`).
- Do not break `Measured Overlay` / `Measured Subtract` scaling options (`Live Time`, `Manual α`, `Anchor Window`, `Peak Lock`, gain alignment, signed subtract) or `Create Net Spectrum`.

## Approaches Considered

1. **Approach 1 (Selected): Full `SNIP` Gamma Tool + Decoupled Plot State**
   - Dedicated `SnipWindow` under `Gamma Tools → SNIP` matching `CalibrationWindow` / `ResolutionWindow` with live `Plot1D` preview.
   - `BkgDisplayMode` slimmed to `{ None, Overlay, Subtract }`; `norm_roi: Option<String>` and `show_uncertainty_band: bool` / `uncertainty_sigma: f64` live orthogonally on `SpectrumPlotState`.
   - Tradeoff: Slightly more code than a parameter-only modal, but gives immediate visual feedback when tuning HPGe SNIP parameters and cleanly separates background subtraction, normalization, and uncertainty rendering.
2. **Approach 2 (Rejected): Parameter-Only SNIP Modal**
   - Less code, but forces blind apply-and-check cycles when tuning SNIP half-window / LLS / FWHM multiplier.

## Design Summary

### 1. Core (`crates/luracs-core`)
- Extend `AppCommand::EstimateContinuumBackground` to carry `config: ContinuumBaselineConfig` (or keep `max_half_window` inside `config`) so `SNIP` and `Adaptive SNIP` parameters (`snip_decreasing`, `snip_lls_transform`, `adaptive_snip_fwhm_mult`, `max_half_window`) are passed straight through to `estimate_continuum_baseline` (or `estimate_adaptive_snip_with_fwhm` when the spectrum's instrument has a resolution curve).
- Update `luracs-headless` / mobile / tests callers of `EstimateContinuumBackground` accordingly.

### 2. Spectrum Plot & Options (`frontends/luracs-egui-kit`)
- **`BkgDisplayMode`**: `{ None, Overlay, Subtract }`.
- **ROI Normalization**:
  - Add `pub norm_roi: Option<String>` (stores ROI tag) to `SpectrumPlotState`.
  - Toolbar renders a compact `CraftSelect` next to the background mode dropdown: `No Norm` + `Norm to <alias>` for each ROI in `roi_mgr.roi_registry` (sorted by alias/tag). If `norm_roi` references a deleted ROI, auto-reset to `None`.
  - When active, for each visible spectrum compute `peak_h = max(y[i])` for channels where `x[i] ∈ [e_lo, e_hi]` on the spectrum's displayed curve (post-`Measured Subtract` if active). If `peak_h > 0.0` and finite, scale the displayed curve, measured overlay curve, and uncertainty band by `1.0 / peak_h`. Y-axis label becomes `"Normalized (<alias>)"`.
- **Poisson Uncertainty Band**:
  - Add `pub show_uncertainty_band: bool` (default `false`) and `pub uncertainty_sigma: f64` (default `1.0`) to `SpectrumPlotState` (and `MenuBarViewState` / `GuiSettings` or session view state so `View → Spectrum → Show Uncertainty Band` stays synced across Combined and Tabbed spectrum plots).
  - Compute per-channel `sigma[i]`:
    - Unsubtracted Counts: `sqrt(max(N[i], 0))`
    - Unsubtracted CPS: `sqrt(max(N[i], 0)) / live_time`
    - `Measured Subtract` (CPS): `sqrt(max(N_fg[i], 0) / t_fg^2 + alpha^2 * max(N_bg[i], 0) / t_bg^2)` (where `alpha` is the active background scale factor; if `bg` is missing, fall back to unsubtracted).
    - If `norm_roi` scales by `1 / peak_h`, scale `sigma[i]` by `1 / peak_h`.
  - Render band before the main spectrum line via `rsplot` `CurveData` with `fill = true`, `baseline = Baseline::PerPoint(lower)` (and `upper` as Y, `lower` clamped to `> 0.0` in Log Y mode, e.g. `max(y_min_positive * 0.5, 1e-12)`), using the spectrum color at translucent alpha (~55/255) and `LineStyle::None` so only the shaded envelope appears.
- **Options Popover (`spectrum_bkg_options.rs`)**:
  - Keep measured-background controls (`Scale`, `Gain Align`, `Signed Subtract`, `Create Net Spectrum`) and add a compact **Uncertainty Band** sigma selector (`1σ`, `2σ`, `3σ`) when `show_uncertainty_band` is enabled (or always accessible in Options). Remove dead continuum/hybrid/Z-score/Mariscotti UI controls from the popover.

### 3. SNIP Gamma Tool (`frontends/luracs-egui-tools`)
- New module `frontends/luracs-egui-tools/src/snip.rs` exporting `SnipWindow`.
- Controls:
  - Target `Spectrum` selector (`CraftSelect`)
  - `Method`: `SNIP` | `Adaptive SNIP`
  - `Max Half-Window` (`Auto` checkbox + `NumberField` override)
  - `LLS Transform` checkbox, `Decreasing Window` checkbox
  - `FWHM Multiplier` `NumberField` (shown/enabled for `Adaptive SNIP`)
  - `Show Net Preview` toggle + `Log Y` toggle
- Live `rsplot::Plot1D` preview recomputed when spectrum or parameters change:
  - Foreground curve + estimated SNIP continuum overlay (dashed/distinct color) + optional subtracted net curve.
- Footer bar (`render_footer_bar`): **Apply as Background** primary button (emits `AppCommand::EstimateContinuumBackground { target_spectrum, method, config }`) and **Close** button.

### 4. App Wiring (`frontends/luracs-egui`)
- Register `gamma.snip.open` ("SNIP...") in `commands.rs`, `menu_bar.rs` (`Gamma Tools`), `ribbon.rs`, and `workbench` window management (`SnipWindow` instance, open/focus/close/SI-mode support).
- Register `view.spectrum.uncertainty_band` ("Show Uncertainty Band") in `commands.rs`, `menu_bar.rs` (`View → Spectrum`), `MenuBarViewState`, and propagate to `SpectrumScreen` (both combined and tabbed plots).
- Update `inspector.rs` to use the slimmed `BkgDisplayMode` + `Norm` ROI selector + uncertainty band sigma control.
- Update `docs/architecture/` if module/command graphs change.
