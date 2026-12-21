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
use luracs_core::{align_background_gain, compute_anchor_scale};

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

/// Configurable visual envelopes, scaling, and drift alignment for the spectrum background overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BkgOverlayOptions {
    /// Preserve negative residuals in subtracted views (signed linear difference).
    pub signed_subtract: bool,
    /// Optional Poisson counting-uncertainty envelope around measured background (`None`, `Some(1.0)`, `Some(2.0)`).
    pub uncertainty_sigma: Option<f64>,
    /// Overlay Currie (1968) 95% confidence critical limit (`L_C`) above background.
    pub show_currie_lc: bool,
    /// Shade channels where foreground exceeds background (`FG > BG`) in accent color.
    pub highlight_net_excess: bool,
    /// Measured background scaling mode.
    pub scale_mode: BkgScaleMode,
    /// Automatically align measured background gain/offset onto foreground (temperature drift).
    pub auto_gain_align: bool,
    /// Half-width multiplier (`1.0`, `2.0`, `3.0`) for the View → Spectrum Poisson uncertainty band.
    pub band_sigma: f64,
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
            band_sigma: 1.0,
        }
    }
}

impl BkgOverlayOptions {
    /// Returns `true` when any non-default visual modifier, alignment, or scaling is active.
    #[must_use]
    pub fn has_active_modifiers(&self) -> bool {
        self.has_active_modifiers_for(true)
    }

    /// Returns `true` when any non-default modifier is active, counting `band_sigma != 1.0`
    /// only when `show_uncertainty_band` is enabled.
    #[must_use]
    pub fn has_active_modifiers_for(&self, show_uncertainty_band: bool) -> bool {
        self.signed_subtract
            || self.uncertainty_sigma.is_some()
            || self.show_currie_lc
            || self.highlight_net_excess
            || !matches!(self.scale_mode, BkgScaleMode::LiveTime)
            || self.auto_gain_align
            || (show_uncertainty_band && (self.band_sigma - 1.0).abs() > 1e-6)
    }

    /// Mixes all option fields into an FNV-1a fingerprint hash.
    #[must_use]
    pub fn mix_fingerprint(&self, mut h: u64) -> u64 {
        let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3);
        h = mix(h, u64::from(self.signed_subtract));
        h = mix(h, self.uncertainty_sigma.map_or(0, f64::to_bits));
        h = mix(h, u64::from(self.show_currie_lc));
        h = mix(h, u64::from(self.highlight_net_excess));
        h = mix(h, u64::from(self.auto_gain_align));
        h = mix(h, self.band_sigma.to_bits());
        h = match self.scale_mode {
            BkgScaleMode::LiveTime => mix(h, 1),
            BkgScaleMode::Manual(a) => mix(mix(h, 2), a.to_bits()),
            BkgScaleMode::AnchorWindow { lo_kev, hi_kev } => {
                mix(mix(mix(h, 3), lo_kev.to_bits()), hi_kev.to_bits())
            }
            BkgScaleMode::PeakLock {
                energy_kev,
                half_width_kev,
            } => mix(
                mix(mix(h, 4), energy_kev.to_bits()),
                half_width_kev.to_bits(),
            ),
        };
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
    /// Primary display curve for subtracted mode.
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
    _fg_counts: &[f64],
    bg_display: Option<&[f64]>,
    _bg_counts: Option<&[f64]>,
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

    let (baseline, primary) = match mode {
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

/// Renders the shared Background & Uncertainty options UI (used in both the toolbar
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

    // 1. Poisson Uncertainty Band sigma level (View -> Spectrum -> Show Uncertainty Band)
    Text::new("Poisson Uncertainty Band")
        .role(TypeRole::Caption)
        .shade(Shade::Muted)
        .show(ui);
    ui.horizontal_wrapped(|ui| {
        Text::new("Width:").show(ui);
        let mut band_choice: u8 = if (opts.band_sigma - 3.0).abs() < 0.25 {
            3
        } else if (opts.band_sigma - 2.0).abs() < 0.25 {
            2
        } else {
            1
        };
        let select_w = ui.available_width().clamp(96.0, 180.0);
        CraftSelect::pairs(
            "bkg_poisson_band_sigma",
            &mut band_choice,
            [(1u8, "±1σ (68%)"), (2u8, "±2σ (95%)"), (3u8, "±3σ (99.7%)")],
        )
        .a11y_label("Poisson uncertainty band width")
        .width(select_w)
        .show(ui);
        opts.band_sigma = f64::from(band_choice);
    });

    if mode == BkgDisplayMode::None {
        ui.add_space(tokens.size.gap_xs);
        Text::new("Select Measured Overlay or Measured Subtract to configure background scaling.")
            .shade(Shade::Muted)
            .show(ui);
        if opts.has_active_modifiers() {
            ui.add_space(tokens.size.gap_xs);
            if Button::new("Reset")
                .variant(Variant::GHOST)
                .show(ui)
                .clicked()
            {
                *opts = BkgOverlayOptions::default();
            }
        }
        return false;
    }

    ui.add_space(tokens.size.gap_xs);
    Divider::horizontal().show(ui);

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
        ui.horizontal_wrapped(|ui| {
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
        ui.horizontal_wrapped(|ui| {
            Text::new("Scale:").show(ui);
            let select_w = ui.available_width().clamp(96.0, 180.0);
            CraftSelect::pairs(
                "bkg_scale_mode_select",
                &mut kind,
                ScaleModeKind::ALL.iter().map(|&k| (k, k.label())),
            )
            .a11y_label("Background scaling mode")
            .width(select_w)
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
                ui.horizontal_wrapped(|ui| {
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
                ui.horizontal_wrapped(|ui| {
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

    // 3. Hard Background Subtraction (InterSpec-style bkgsub_ spectrum creation)
    if mode != BkgDisplayMode::None {
        ui.add_space(tokens.size.gap_xs);
        Divider::horizontal().show(ui);
        ui.horizontal_wrapped(|ui| {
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
