//! Background overlay configuration, cached evaluation, and Craft UI controls
//! shared between the Spectrum toolbar Options popover and the Spectrum Inspector.

use std::cell::RefCell;
use std::collections::HashMap;

use craft_theme::{
    TypeRole, Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::display::{Divider, Shade, Text};
use eframe::egui;
use luracs_core::{
    ContinuumBaselineConfig, ContinuumMethod, align_background_gain, compute_anchor_scale,
    estimate_continuum_baseline, estimate_hybrid_baseline, fg_bg_ratio, li_ma_significance,
    mariscotti_significance, poisson_z_score, robust_z_score, standard_z_score,
};

use super::spectrum_plot::BkgDisplayMode;
use crate::widgets::{CraftSelect, NumberField};

/// Scaling strategy applied to a measured background spectrum before overlay or subtraction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum BkgScaleMode {
    /// Scale measured background strictly by live time (`1.0×` CPS).
    #[default]
    LiveTime,
    /// Multiply measured background by an explicit manual factor.
    Manual(f64),
    /// Normalize measured background to match foreground counts inside `[lo_kev, hi_kev]`.
    AnchorWindow {
        /// Lower bound of the anchor window in `keV`.
        lo_kev: f64,
        /// Upper bound of the anchor window in `keV`.
        hi_kev: f64,
    },
    /// Lock measured background area to foreground around a shared peak (e.g. K-40 `1461 keV`).
    PeakLock {
        /// Peak center energy in `keV`.
        energy_kev: f64,
        /// Half-width around `energy_kev` in `keV`.
        half_width_kev: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScaleModeKind {
    LiveTime,
    Manual,
    AnchorWindow,
    PeakLock,
}

impl ScaleModeKind {
    const ALL: [Self; 4] = [
        Self::LiveTime,
        Self::Manual,
        Self::AnchorWindow,
        Self::PeakLock,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::LiveTime => "Live Time (1.0×)",
            Self::Manual => "Manual α",
            Self::AnchorWindow => "Anchor Window",
            Self::PeakLock => "Peak Lock",
        }
    }

    const fn from_mode(mode: BkgScaleMode) -> Self {
        match mode {
            BkgScaleMode::LiveTime => Self::LiveTime,
            BkgScaleMode::Manual(_) => Self::Manual,
            BkgScaleMode::AnchorWindow { .. } => Self::AnchorWindow,
            BkgScaleMode::PeakLock { .. } => Self::PeakLock,
        }
    }
}

/// Z-score normalization strategy when [`BkgDisplayMode::ZScore`] is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZScoreKind {
    /// Per-channel Poisson Z-score `(fg - bkg) / sqrt(max(bkg, 1))`.
    #[default]
    Poisson,
    /// Standardized global Z-score `(y - mean) / std`.
    Standard,
    /// Modified robust Z-score `0.6745 * (y - median) / MAD`.
    RobustMad,
}

impl ZScoreKind {
    /// All supported Z-score variants in dropdown order.
    pub const ALL: [Self; 3] = [Self::Poisson, Self::Standard, Self::RobustMad];

    /// Human-readable display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Poisson => "Poisson vs Bkg",
            Self::Standard => "Standard ((y − μ) / σ)",
            Self::RobustMad => "Robust MAD",
        }
    }
}

/// Configurable visual envelopes, scaling, drift alignment, and continuum hyperparameters
/// for the spectrum background overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BkgOverlayOptions {
    /// Preserve negative residuals in subtracted views (signed linear difference).
    pub signed_subtract: bool,
    /// Optional Poisson counting-uncertainty envelope around background (`None`, `Some(1.0)`, `Some(2.0)`).
    pub uncertainty_sigma: Option<f64>,
    /// Overlay Currie (1968) 95% confidence critical limit (`L_C`) above background.
    pub show_currie_lc: bool,
    /// Shade channels where foreground exceeds background (`FG > BG`) in accent color.
    pub highlight_net_excess: bool,
    /// Measured background scaling mode.
    pub scale_mode: BkgScaleMode,
    /// Automatically align measured background gain/offset onto foreground (temperature drift).
    pub auto_gain_align: bool,
    /// Selected continuum estimator for Continuum and Hybrid modes.
    pub continuum_method: ContinuumMethod,
    /// Continuum estimator configuration (`SNIP`, `AdaptiveSnip`, `arPLS`, `asPLS`, `RollingBall`, `IMor`, `FABC`, `BEADS`, `ShirleyStep`).
    pub continuum: ContinuumBaselineConfig,
    /// Selected Z-score normalization variant for [`BkgDisplayMode::ZScore`].
    pub z_score_kind: ZScoreKind,
    /// Half-width in channels for Mariscotti zero-area matched filter.
    pub mariscotti_width: usize,
    /// Number of boxcar smoothing passes for Mariscotti filter (`1..=5`).
    pub mariscotti_iterations: usize,
}

impl Default for BkgOverlayOptions {
    fn default() -> Self {
        Self {
            signed_subtract: false,
            uncertainty_sigma: None,
            show_currie_lc: false,
            highlight_net_excess: false,
            scale_mode: BkgScaleMode::LiveTime,
            auto_gain_align: false,
            continuum_method: ContinuumMethod::Snip,
            continuum: ContinuumBaselineConfig::default(),
            z_score_kind: ZScoreKind::Poisson,
            mariscotti_width: 3,
            mariscotti_iterations: 2,
        }
    }
}

impl BkgOverlayOptions {
    /// Returns `true` when any non-default visual modifier, alignment, or scaling is active.
    #[must_use]
    pub fn has_active_modifiers(&self) -> bool {
        self.signed_subtract
            || self.uncertainty_sigma.is_some()
            || self.show_currie_lc
            || self.highlight_net_excess
            || !matches!(self.scale_mode, BkgScaleMode::LiveTime)
            || self.auto_gain_align
            || self.continuum_method != ContinuumMethod::Snip
            || self.continuum != ContinuumBaselineConfig::default()
            || self.z_score_kind != ZScoreKind::Poisson
    }

    /// Mixes all option fields into an FNV-1a fingerprint hash.
    #[must_use]
    pub fn mix_fingerprint(&self, mut h: u64) -> u64 {
        let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3);
        h = mix(h, u64::from(self.signed_subtract));
        h = mix(
            h,
            self.uncertainty_sigma.map_or(0, f64::to_bits),
        );
        h = mix(h, u64::from(self.show_currie_lc));
        h = mix(h, u64::from(self.highlight_net_excess));
        h = mix(h, u64::from(self.auto_gain_align));
        h = mix(h, self.continuum_method as u64);
        h = mix(h, self.z_score_kind as u64);
        h = match self.scale_mode {
            BkgScaleMode::LiveTime => mix(h, 1),
            BkgScaleMode::Manual(a) => mix(mix(h, 2), a.to_bits()),
            BkgScaleMode::AnchorWindow { lo_kev, hi_kev } => {
                mix(mix(mix(h, 3), lo_kev.to_bits()), hi_kev.to_bits())
            }
            BkgScaleMode::PeakLock {
                energy_kev,
                half_width_kev,
            } => mix(mix(mix(h, 4), energy_kev.to_bits()), half_width_kev.to_bits()),
        };
        h = mix(h, self.continuum.max_half_window.unwrap_or(0) as u64);
        h = mix(h, u64::from(self.continuum.snip_decreasing));
        h = mix(h, u64::from(self.continuum.snip_lls_transform));
        h = mix(h, self.continuum.adaptive_snip_fwhm_mult.to_bits());
        h = mix(h, self.continuum.arpls_lambda.map_or(0, f64::to_bits));
        h = mix(h, self.continuum.rolling_ball_radius.unwrap_or(0) as u64);
        h = mix(h, self.continuum.beads_asymmetry.to_bits());
        h = mix(h, self.mariscotti_width as u64);
        h = mix(h, self.mariscotti_iterations as u64);
        h
    }
}

/// Cached evaluation result for a spectrum's background/continuum overlay.
#[derive(Clone, Debug)]
pub struct CachedBkgEval {
    /// Input + option fingerprint used for cache invalidation.
    pub fingerprint: u64,
    /// Estimated or scaled/aligned background curve (in displayed units).
    pub baseline: Vec<f64>,
    /// Primary display curve for subtracted / significance / ratio / Mariscotti modes.
    pub primary: Vec<f64>,
    /// Effective multiplicative scale factor applied to measured background.
    pub effective_scale: f64,
    /// Detected `(gain_factor, offset_kev, correlation)` when auto gain-drift alignment is active.
    pub gain_alignment: Option<(f64, f64, f64)>,
}

fn slice_fingerprint(mut h: u64, y: &[f64]) -> u64 {
    let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3);
    h = mix(h, y.len() as u64);
    let step = (y.len() / 16).max(1);
    for &v in y.iter().step_by(step) {
        h = mix(h, v.to_bits());
    }
    if let Some(&last) = y.last() {
        h = mix(h, last.to_bits());
    }
    h
}

/// Evaluates (or retrieves from `cache`) the background curve and primary transformed curve
/// for spectrum `name` under `mode` and `opts`.
#[expect(
    clippy::too_many_arguments,
    reason = "spectrum evaluation bundles axis, foreground, optional background, live times, and mode"
)]
pub fn evaluate_spectrum_bkg(
    cache: &RefCell<HashMap<String, CachedBkgEval>>,
    name: &str,
    x: &[f64],
    fg_display: &[f64],
    fg_counts: &[f64],
    bg_display: Option<&[f64]>,
    bg_counts: Option<&[f64]>,
    exposure_alpha: f64,
    cps: bool,
    mode: BkgDisplayMode,
    opts: &BkgOverlayOptions,
) -> Option<CachedBkgEval> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3);
    h = mix(h, u64::from(cps));
    h = mix(h, mode as u64);
    h = mix(h, exposure_alpha.to_bits());
    h = opts.mix_fingerprint(h);
    h = slice_fingerprint(h, fg_display);
    if let Some(bg) = bg_display {
        h = slice_fingerprint(h, bg);
    }

    if let Some(hit) = cache.borrow().get(name).filter(|c| c.fingerprint == h) {
        return Some(hit.clone());
    }

    let mut effective_scale = 1.0_f64;
    let mut gain_alignment = None;

    // Resolve measured background (with optional gain-drift alignment and scaling).
    let measured_bg: Option<Vec<f64>> = bg_display.map(|bg_raw| {
        let base_bg = if opts.auto_gain_align {
            let aligned = align_background_gain(x, fg_display, bg_raw);
            gain_alignment = Some((aligned.gain_factor, aligned.offset, aligned.correlation));
            aligned.aligned_bg
        } else {
            bg_raw.to_vec()
        };

        let scale = match opts.scale_mode {
            BkgScaleMode::LiveTime => 1.0,
            BkgScaleMode::Manual(a) if a.is_finite() && a >= 0.0 => a,
            BkgScaleMode::Manual(_) => 1.0,
            BkgScaleMode::AnchorWindow { lo_kev, hi_kev } => {
                compute_anchor_scale(x, fg_display, &base_bg, lo_kev, hi_kev).unwrap_or(1.0)
            }
            BkgScaleMode::PeakLock {
                energy_kev,
                half_width_kev,
            } => compute_anchor_scale(
                x,
                fg_display,
                &base_bg,
                energy_kev - half_width_kev.abs(),
                energy_kev + half_width_kev.abs(),
            )
            .unwrap_or(1.0),
        };
        effective_scale = scale;
        if (scale - 1.0).abs() <= 1e-12 {
            base_bg
        } else {
            base_bg.into_iter().map(|v| v * scale).collect()
        }
    });

    let mut cont_cfg = opts.continuum;
    cont_cfg.clamp_non_negative = !opts.signed_subtract;

    let (baseline, primary) = match mode {
        BkgDisplayMode::ContinuumOverlay | BkgDisplayMode::ContinuumSubtract => {
            let base =
                estimate_continuum_baseline(fg_display, opts.continuum_method, &opts.continuum)
                    .ok()?;
            let sub: Vec<f64> = fg_display
                .iter()
                .zip(base.iter())
                .map(|(&yi, &bi)| {
                    let d = yi - bi;
                    if opts.signed_subtract { d } else { d.max(0.0) }
                })
                .collect();
            (base, sub)
        }
        BkgDisplayMode::HybridOverlay | BkgDisplayMode::HybridSubtract => {
            let bg = measured_bg.as_deref()?;
            let (tot, net) =
                estimate_hybrid_baseline(fg_display, bg, opts.continuum_method, &cont_cfg).ok()?;
            (tot, net)
        }
        BkgDisplayMode::Overlay | BkgDisplayMode::Subtract => {
            let bg = measured_bg?;
            let sub: Vec<f64> = fg_display
                .iter()
                .zip(bg.iter())
                .map(|(&yi, &bi)| {
                    let d = yi - bi;
                    if opts.signed_subtract { d } else { d.max(0.0) }
                })
                .collect();
            (bg, sub)
        }
        BkgDisplayMode::Significance => {
            if let Some(bg_c) = bg_counts {
                let sig = li_ma_significance(fg_counts, bg_c, exposure_alpha * effective_scale);
                (Vec::new(), sig)
            } else {
                let base =
                    estimate_continuum_baseline(fg_counts, opts.continuum_method, &opts.continuum)
                        .ok()?;
                let sig = poisson_z_score(fg_counts, &base);
                (Vec::new(), sig)
            }
        }
        BkgDisplayMode::ZScore => match opts.z_score_kind {
            ZScoreKind::Poisson => {
                let base_counts = if let Some(bg_c) = bg_counts {
                    let scale = exposure_alpha * effective_scale;
                    bg_c.iter().map(|&v| v * scale).collect()
                } else {
                    estimate_continuum_baseline(fg_counts, opts.continuum_method, &opts.continuum)
                        .ok()?
                };
                let z = poisson_z_score(fg_counts, &base_counts);
                (Vec::new(), z)
            }
            ZScoreKind::Standard => {
                let z = standard_z_score(fg_display);
                (Vec::new(), z)
            }
            ZScoreKind::RobustMad => {
                let z = robust_z_score(fg_display);
                (Vec::new(), z)
            }
        },
        BkgDisplayMode::Ratio => {
            let bg = if let Some(m) = measured_bg {
                m
            } else {
                estimate_continuum_baseline(fg_display, opts.continuum_method, &opts.continuum)
                    .ok()?
            };
            let max_bg = bg.iter().copied().fold(0.0_f64, f64::max);
            let floor = (max_bg * 1e-4).max(1e-6);
            let ratio = fg_bg_ratio(fg_display, &bg, floor);
            (Vec::new(), ratio)
        }
        BkgDisplayMode::Mariscotti => {
            let z = mariscotti_significance(
                fg_counts,
                opts.mariscotti_width,
                opts.mariscotti_iterations,
            );
            (Vec::new(), z)
        }
        BkgDisplayMode::None => return None,
    };

    let entry = CachedBkgEval {
        fingerprint: h,
        baseline,
        primary,
        effective_scale,
        gain_alignment,
    };
    cache.borrow_mut().insert(name.to_owned(), entry.clone());
    Some(entry)
}

/// Renders the shared Background & Continuum options UI (used in both the toolbar
/// `Options` popover and the Spectrum Inspector).
///
/// Returns `true` when the user clicks **"Create Net Spectrum"** (hard background subtraction).
pub fn render_bkg_options_controls(
    ui: &mut egui::Ui,
    mode: BkgDisplayMode,
    opts: &mut BkgOverlayOptions,
    last_eval: Option<&CachedBkgEval>,
    can_create_net: bool,
) -> bool {
    let mut create_net_clicked = false;
    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());

    // 1. Visual Envelopes & Subtraction Modifiers (strictly contextual to the active mode)
    if mode == BkgDisplayMode::None {
        Text::new("Select a background or continuum mode to configure overlays and subtraction.")
            .shade(Shade::Muted)
            .show(ui);
        return false;
    }

    if mode.is_subtract() {
        Text::new("Subtraction")
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .show(ui);
        Checkbox::new(Bind::bound(&mut opts.signed_subtract))
            .label("Signed Subtract (unclamped)")
            .show(ui);
    }

    if mode.is_overlay() {
        Text::new("Overlay & Envelopes")
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .show(ui);
        let mut show_1s = opts.uncertainty_sigma == Some(1.0);
        let mut show_2s = opts.uncertainty_sigma == Some(2.0);
        ui.horizontal(|ui| {
            if Checkbox::new(Bind::bound(&mut show_1s))
                .label("±1σ Band")
                .show(ui)
                .value()
                .is_some()
            {
                opts.uncertainty_sigma = show_1s.then_some(1.0);
            }
            if Checkbox::new(Bind::bound(&mut show_2s))
                .label("±2σ Band")
                .show(ui)
                .value()
                .is_some()
            {
                opts.uncertainty_sigma = show_2s.then_some(2.0);
            }
        });

        Checkbox::new(Bind::bound(&mut opts.show_currie_lc))
            .label("Currie Critical Limit (L_C, 95%)")
            .show(ui);
        Checkbox::new(Bind::bound(&mut opts.highlight_net_excess))
            .label("Highlight Net Excess (FG > BG)")
            .show(ui);
    }

    // 2. Measured Background Alignment & Scaling
    if mode.uses_measured_background() {
        ui.add_space(tokens.size.gap_xs);
        Divider::horizontal().show(ui);
        Text::new("Measured Background")
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .show(ui);

        Checkbox::new(Bind::bound(&mut opts.auto_gain_align))
            .label("Auto Gain-Drift Align")
            .show(ui);

        let mut kind = ScaleModeKind::from_mode(opts.scale_mode);
        ui.horizontal(|ui| {
            Text::new("Scale:").show(ui);
            CraftSelect::pairs(
                "bkg_scale_mode_select",
                &mut kind,
                ScaleModeKind::ALL.iter().map(|&k| (k, k.label())),
            )
            .a11y_label("Background scaling mode")
            .show(ui);
        });
        if kind != ScaleModeKind::from_mode(opts.scale_mode) {
            opts.scale_mode = match kind {
                ScaleModeKind::LiveTime => BkgScaleMode::LiveTime,
                ScaleModeKind::Manual => BkgScaleMode::Manual(1.0),
                ScaleModeKind::AnchorWindow => BkgScaleMode::AnchorWindow {
                    lo_kev: 1600.0,
                    hi_kev: 2700.0,
                },
                ScaleModeKind::PeakLock => BkgScaleMode::PeakLock {
                    energy_kev: 1460.8,
                    half_width_kev: 60.0,
                },
            };
        }

        match &mut opts.scale_mode {
            BkgScaleMode::LiveTime => {}
            BkgScaleMode::Manual(alpha) => {
                ui.horizontal(|ui| {
                    Text::new("α:").show(ui);
                    NumberField::new(alpha)
                        .id_salt("bkg_manual_alpha")
                        .range(0.0..=1000.0)
                        .speed(0.02)
                        .decimals(3)
                        .width(84.0)
                        .show(ui);
                });
            }
            BkgScaleMode::AnchorWindow { lo_kev, hi_kev } => {
                ui.horizontal(|ui| {
                    Text::new("keV:").show(ui);
                    NumberField::new(lo_kev)
                        .id_salt("bkg_anchor_lo")
                        .range(0.0..=10_000.0)
                        .speed(5.0)
                        .decimals(1)
                        .width(72.0)
                        .show(ui);
                    Text::new("–").show(ui);
                    NumberField::new(hi_kev)
                        .id_salt("bkg_anchor_hi")
                        .range(0.0..=10_000.0)
                        .speed(5.0)
                        .decimals(1)
                        .width(72.0)
                        .show(ui);
                });
            }
            BkgScaleMode::PeakLock {
                energy_kev,
                half_width_kev,
            } => {
                ui.horizontal(|ui| {
                    Text::new("E:").show(ui);
                    NumberField::new(energy_kev)
                        .id_salt("bkg_peak_e")
                        .range(10.0..=10_000.0)
                        .speed(1.0)
                        .decimals(1)
                        .width(72.0)
                        .show(ui);
                    Text::new("±").show(ui);
                    NumberField::new(half_width_kev)
                        .id_salt("bkg_peak_hw")
                        .range(2.0..=500.0)
                        .speed(1.0)
                        .decimals(1)
                        .width(60.0)
                        .show(ui);
                    Text::new("keV").show(ui);
                });
            }
        }

        if let Some(ev) = last_eval {
            if (ev.effective_scale - 1.0).abs() > 1e-3 {
                Text::new(format!("Effective α: {:.4}×", ev.effective_scale))
                    .shade(Shade::Muted)
                    .show(ui);
            }
            if let Some((g, off, corr)) = ev.gain_alignment {
                Text::new(format!(
                    "Drift: {:+.2}% gain, {:+.1} keV (r={:.2})",
                    (g - 1.0) * 100.0,
                    off,
                    corr
                ))
                .shade(Shade::Muted)
                .show(ui);
            }
        }
    }

    // 3. Contextual Continuum / Z-Score / Filter Parameters
    if mode == BkgDisplayMode::ZScore {
        ui.add_space(tokens.size.gap_xs);
        Divider::horizontal().show(ui);
        Text::new("Z-Score")
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .show(ui);
        ui.horizontal(|ui| {
            Text::new("Type:").show(ui);
            CraftSelect::pairs(
                "bkg_z_score_kind_select",
                &mut opts.z_score_kind,
                ZScoreKind::ALL.iter().map(|&k| (k, k.label())),
            )
            .a11y_label("Z-score normalization type")
            .show(ui);
        });
    } else if mode.uses_continuum() {
        ui.add_space(tokens.size.gap_xs);
        Divider::horizontal().show(ui);
        Text::new("Continuum Estimator")
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .show(ui);
        ui.horizontal(|ui| {
            Text::new("Method:").show(ui);
            CraftSelect::pairs(
                "bkg_continuum_method_select",
                &mut opts.continuum_method,
                ContinuumMethod::ALL.iter().map(|&m| (m, m.as_str())),
            )
            .a11y_label("Continuum baseline method")
            .show(ui);
        });
        let method = opts.continuum_method;
        match method {
            ContinuumMethod::Snip | ContinuumMethod::AdaptiveSnip => {
                let mut hw = opts.continuum.max_half_window.unwrap_or(24);
                ui.horizontal(|ui| {
                    Text::new("Half-window:").show(ui);
                    if NumberField::new(&mut hw)
                        .id_salt("bkg_snip_hw")
                        .range(2..=256)
                        .width(72.0)
                        .show(ui)
                        .changed()
                    {
                        opts.continuum.max_half_window = Some(hw);
                    }
                });
                Checkbox::new(Bind::bound(&mut opts.continuum.snip_lls_transform))
                    .label("LLS Compression")
                    .show(ui);
                if method == ContinuumMethod::AdaptiveSnip {
                    ui.horizontal(|ui| {
                        Text::new("FWHM ×:").show(ui);
                        NumberField::new(&mut opts.continuum.adaptive_snip_fwhm_mult)
                            .id_salt("bkg_adaptive_mult")
                            .range(0.5..=5.0)
                            .speed(0.1)
                            .decimals(2)
                            .width(72.0)
                            .show(ui);
                    });
                }
            }
            ContinuumMethod::Arpls
            | ContinuumMethod::Aspls
            | ContinuumMethod::Fabc
            | ContinuumMethod::Beads => {
                let mut log_lam = opts.continuum.arpls_lambda.unwrap_or(1e4).log10();
                ui.horizontal(|ui| {
                    Text::new("log₁₀(λ):").show(ui);
                    if NumberField::new(&mut log_lam)
                        .id_salt("bkg_log_lambda")
                        .range(1.0..=9.0)
                        .speed(0.1)
                        .decimals(2)
                        .width(72.0)
                        .show(ui)
                        .changed()
                    {
                        opts.continuum.arpls_lambda = Some(10.0_f64.powf(log_lam));
                    }
                });
                if method == ContinuumMethod::Beads {
                    ui.horizontal(|ui| {
                        Text::new("Asymmetry r:").show(ui);
                        NumberField::new(&mut opts.continuum.beads_asymmetry)
                            .id_salt("bkg_beads_r")
                            .range(1.0..=20.0)
                            .speed(0.25)
                            .decimals(1)
                            .width(72.0)
                            .show(ui);
                    });
                }
            }
            ContinuumMethod::RollingBall | ContinuumMethod::Imor => {
                let mut r = opts.continuum.rolling_ball_radius.unwrap_or(24);
                ui.horizontal(|ui| {
                    Text::new("Radius (ch):").show(ui);
                    if NumberField::new(&mut r)
                        .id_salt("bkg_rb_radius")
                        .range(2..=256)
                        .width(72.0)
                        .show(ui)
                        .changed()
                    {
                        opts.continuum.rolling_ball_radius = Some(r);
                    }
                });
            }
            ContinuumMethod::ShirleyStep => {
                Text::new("Cumulative Compton/ICC step continuum (auto endpoints).")
                    .shade(Shade::Muted)
                    .show(ui);
            }
        }
    } else if mode == BkgDisplayMode::Mariscotti {
        ui.add_space(tokens.size.gap_xs);
        Divider::horizontal().show(ui);
        Text::new("Mariscotti Filter")
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .show(ui);
        ui.horizontal(|ui| {
            Text::new("Width (ch):").show(ui);
            NumberField::new(&mut opts.mariscotti_width)
                .id_salt("bkg_mariscotti_w")
                .range(1..=32)
                .width(64.0)
                .show(ui);
            Text::new("Passes:").show(ui);
            NumberField::new(&mut opts.mariscotti_iterations)
                .id_salt("bkg_mariscotti_it")
                .range(1..=5)
                .width(52.0)
                .show(ui);
        });
    }

    // 4. Hard Background Subtraction (InterSpec-style bkgsub_ spectrum creation)
    if mode != BkgDisplayMode::None {
        ui.add_space(tokens.size.gap_xs);
        Divider::horizontal().show(ui);
        ui.horizontal(|ui| {
            if Button::new("Create Net Spectrum")
                .variant(Variant::look(Emphasis::Soft, Tone::Accent))
                .enabled(can_create_net)
                .tooltip("Materializes the subtracted spectrum as a new spectrum (bkgsub_*)")
                .show(ui)
                .clicked()
            {
                create_net_clicked = true;
            }
            if opts.has_active_modifiers()
                && Button::new("Reset")
                    .variant(Variant::GHOST)
                    .show(ui)
                    .clicked()
            {
                *opts = BkgOverlayOptions::default();
            }
        });
    }

    create_net_clicked
}
