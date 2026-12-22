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

/// Inputs for [`evaluate_spectrum_bkg`].
#[derive(Debug, Clone, Copy)]
pub struct BkgEvalInput<'input> {
    /// Optional measured background curve in displayed units.
    pub bg_display: Option<&'input [f64]>,
    /// Whether `fg_display` and `bg_display` are rate-normalized (`CPS`).
    pub cps: bool,
    /// Foreground-to-background live-time ratio.
    pub exposure_alpha: f64,
    /// Foreground curve in displayed units.
    pub fg_display: &'input [f64],
    /// Active background display mode.
    pub mode: BkgDisplayMode,
    /// Background overlay and scaling options.
    pub opts: &'input BkgOverlayOptions,
    /// Spectrum energy axis (`keV`).
    pub x: &'input [f64],
}

/// Configurable visual envelopes, scaling, and drift alignment for the spectrum background overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BkgOverlayOptions {
    /// Half-width multiplier (`1.0`, `2.0`, `3.0`) for the View → Spectrum Poisson uncertainty band.
    pub band_sigma: f64,
    /// Automatic gain/offset drift alignment mode for measured background.
    pub gain_align: GainAlignMode,
    /// Shade channels where foreground exceeds background (`FG > BG`) in accent color.
    pub highlight_net_excess: bool,
    /// Measured background scaling mode.
    pub scale_mode: BkgScaleMode,
    /// Overlay Currie (1968) 95% confidence critical limit (`L_C`) above background.
    pub show_currie_lc: bool,
    /// Preserve negative residuals in subtracted views (signed linear difference).
    pub signed_subtract: bool,
    /// Optional Poisson counting-uncertainty envelope around measured background (`None`, `Some(1.0)`, `Some(2.0)`).
    pub uncertainty_sigma: Option<f64>,
}

/// Cached evaluation result for a spectrum's background/continuum overlay.
#[derive(Clone, Debug)]
pub struct CachedBkgEval {
    /// Estimated or scaled/aligned background curve (in displayed units).
    pub baseline: Vec<f64>,
    /// Effective multiplicative scale factor applied to measured background.
    pub effective_scale: f64,
    /// Input + option fingerprint used for cache invalidation.
    pub fingerprint: u64,
    /// Detected `(gain_factor, offset_kev, correlation)` when auto gain-drift alignment is active.
    pub gain_alignment: Option<(f64, f64, f64)>,
    /// Primary display curve for subtracted mode.
    pub primary: Vec<f64>,
}

/// Scaling strategy applied to a measured background spectrum before overlay or subtraction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum BkgScaleMode {
    /// Normalize measured background to match foreground counts inside `[lo_kev, hi_kev]`.
    AnchorWindow {
        /// Upper bound of the anchor window in `keV`.
        hi_kev: f64,
        /// Lower bound of the anchor window in `keV`.
        lo_kev: f64,
    },
    /// Scale measured background strictly by live time (`1.0×` CPS).
    #[default]
    LiveTime,
    /// Multiply measured background by an explicit manual factor.
    Manual(f64),
    /// Lock measured background area to foreground around a shared peak (e.g. K-40 `1461 keV`).
    PeakLock {
        /// Peak center energy in `keV`.
        energy_kev: f64,
        /// Half-width around `energy_kev` in `keV`.
        half_width_kev: f64,
    },
}

/// Automatic gain-drift alignment mode for measured background spectra.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GainAlignMode {
    /// Automatically align measured background gain/offset onto foreground (temperature drift).
    Auto,
    /// Use the measured background calibration as recorded.
    #[default]
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScaleModeKind {
    AnchorWindow,
    LiveTime,
    Manual,
    PeakLock,
}

impl Default for BkgOverlayOptions {
    fn default() -> Self {
        Self {
            band_sigma: 1.0_f64,
            gain_align: GainAlignMode::Off,
            highlight_net_excess: false,
            scale_mode: BkgScaleMode::LiveTime,
            show_currie_lc: false,
            signed_subtract: false,
            uncertainty_sigma: None,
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
            || self.gain_align.is_auto()
            || (show_uncertainty_band && (self.band_sigma - 1.0_f64).abs() > 1e-6_f64)
    }

    /// Mixes all option fields into an FNV-1a fingerprint hash.
    #[must_use]
    pub fn mix_fingerprint(&self, mut hash: u64) -> u64 {
        let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3_u64);
        hash = mix(hash, u64::from(self.signed_subtract));
        hash = mix(hash, self.uncertainty_sigma.map_or(0_u64, f64::to_bits));
        hash = mix(hash, u64::from(self.show_currie_lc));
        hash = mix(hash, u64::from(self.highlight_net_excess));
        hash = mix(hash, u64::from(self.gain_align.is_auto()));
        hash = mix(hash, self.band_sigma.to_bits());
        hash = match self.scale_mode {
            BkgScaleMode::LiveTime => mix(hash, 1_u64),
            BkgScaleMode::Manual(alpha) => mix(mix(hash, 2_u64), alpha.to_bits()),
            BkgScaleMode::AnchorWindow { hi_kev, lo_kev } => {
                mix(mix(mix(hash, 3_u64), lo_kev.to_bits()), hi_kev.to_bits())
            }
            BkgScaleMode::PeakLock {
                energy_kev,
                half_width_kev,
            } => mix(
                mix(mix(hash, 4_u64), energy_kev.to_bits()),
                half_width_kev.to_bits(),
            ),
        };
        hash
    }
}

impl GainAlignMode {
    /// Returns `true` when automatic gain-drift alignment is enabled.
    #[must_use]
    pub const fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }
}

impl ScaleModeKind {
    const ALL: [Self; 4] = [
        Self::LiveTime,
        Self::Manual,
        Self::AnchorWindow,
        Self::PeakLock,
    ];

    const fn from_mode(mode: BkgScaleMode) -> Self {
        match mode {
            BkgScaleMode::LiveTime => Self::LiveTime,
            BkgScaleMode::Manual(_) => Self::Manual,
            BkgScaleMode::AnchorWindow { .. } => Self::AnchorWindow,
            BkgScaleMode::PeakLock { .. } => Self::PeakLock,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::LiveTime => "Live Time (1.0×)",
            Self::Manual => "Manual α",
            Self::AnchorWindow => "Anchor Window",
            Self::PeakLock => "Peak Lock",
        }
    }
}

/// Evaluates (or retrieves from `cache`) the background curve and primary transformed curve
/// for spectrum `name` under `input`.
pub fn evaluate_spectrum_bkg(
    cache: &RefCell<HashMap<String, CachedBkgEval>>,
    name: &str,
    input: &BkgEvalInput<'_>,
) -> Option<CachedBkgEval> {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3_u64);
    hash = mix(hash, u64::from(input.cps));
    hash = mix(hash, input.mode as u64);
    hash = mix(hash, input.exposure_alpha.to_bits());
    hash = input.opts.mix_fingerprint(hash);
    hash = slice_fingerprint(hash, input.fg_display);
    if let Some(bg_slice) = input.bg_display {
        hash = slice_fingerprint(hash, bg_slice);
    }

    if let Some(hit) = cache
        .borrow()
        .get(name)
        .filter(|cached| cached.fingerprint == hash)
    {
        return Some(hit.clone());
    }

    let mut effective_scale = 1.0_f64;
    let mut gain_alignment = None;

    // Resolve measured background (with optional gain-drift alignment and scaling).
    let measured_bg: Option<Vec<f64>> = input.bg_display.map(|bg_raw| {
        let base_bg = if input.opts.gain_align.is_auto() {
            let aligned = align_background_gain(input.x, input.fg_display, bg_raw);
            gain_alignment = Some((aligned.gain_factor, aligned.offset, aligned.correlation));
            aligned.aligned_bg
        } else {
            bg_raw.to_vec()
        };

        let scale = match input.opts.scale_mode {
            BkgScaleMode::Manual(alpha) if alpha.is_finite() && alpha >= 0.0_f64 => alpha,
            BkgScaleMode::LiveTime | BkgScaleMode::Manual(_) => 1.0_f64,
            BkgScaleMode::AnchorWindow { hi_kev, lo_kev } => {
                compute_anchor_scale(input.x, input.fg_display, &base_bg, lo_kev, hi_kev)
                    .unwrap_or(1.0_f64)
            }
            BkgScaleMode::PeakLock {
                energy_kev,
                half_width_kev,
            } => compute_anchor_scale(
                input.x,
                input.fg_display,
                &base_bg,
                energy_kev - half_width_kev.abs(),
                energy_kev + half_width_kev.abs(),
            )
            .unwrap_or(1.0_f64),
        };
        effective_scale = scale;
        if (scale - 1.0_f64).abs() <= 1e-12_f64 {
            base_bg
        } else {
            base_bg.into_iter().map(|val| val * scale).collect()
        }
    });

    let (baseline, primary) = match input.mode {
        BkgDisplayMode::Overlay | BkgDisplayMode::Subtract => {
            let bg_vec = measured_bg?;
            let sub: Vec<f64> = input
                .fg_display
                .iter()
                .zip(bg_vec.iter())
                .map(|(&fg_val, &bg_val)| {
                    let diff = fg_val - bg_val;
                    if input.opts.signed_subtract {
                        diff
                    } else {
                        diff.max(0.0_f64)
                    }
                })
                .collect();
            (bg_vec, sub)
        }
        BkgDisplayMode::None => return None,
    };

    let entry = CachedBkgEval {
        baseline,
        effective_scale,
        fingerprint: hash,
        gain_alignment,
        primary,
    };
    cache.borrow_mut().insert(name.to_owned(), entry.clone());
    Some(entry)
}

fn render_band_width_controls(ui: &mut egui::Ui, opts: &mut BkgOverlayOptions) {
    Text::new("Poisson Uncertainty Band")
        .role(TypeRole::Caption)
        .shade(Shade::Muted)
        .show(ui);
    ui.horizontal_wrapped(|ui| {
        Text::new("Width:").show(ui);
        let mut band_choice: u8 = if (opts.band_sigma - 3.0_f64).abs() < 0.25_f64 {
            3_u8
        } else if (opts.band_sigma - 2.0_f64).abs() < 0.25_f64 {
            2_u8
        } else {
            1_u8
        };
        let select_w = ui.available_width().clamp(96.0_f32, 180.0_f32);
        CraftSelect::pairs(
            "bkg_poisson_band_sigma",
            &mut band_choice,
            [
                (1_u8, "±1σ (68%)"),
                (2_u8, "±2σ (95%)"),
                (3_u8, "±3σ (99.7%)"),
            ],
        )
        .a11y_label("Poisson uncertainty band width")
        .width(select_w)
        .show(ui);
        opts.band_sigma = f64::from(band_choice);
    });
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
    render_band_width_controls(ui, opts);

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
        render_overlay_envelopes(ui, opts);
    }

    // 2. Measured Background Alignment & Scaling
    if mode.uses_measured_background() {
        render_measured_background_section(ui, &tokens, opts, last_eval);
    }

    // 3. Hard Background Subtraction (InterSpec-style bkgsub_ spectrum creation)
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

    create_net_clicked
}

fn render_measured_background_section(
    ui: &mut egui::Ui,
    tokens: &crate::theme_egui::Tokens,
    opts: &mut BkgOverlayOptions,
    last_eval: Option<&CachedBkgEval>,
) {
    ui.add_space(tokens.size.gap_xs);
    Divider::horizontal().show(ui);
    Text::new("Measured Background")
        .role(TypeRole::Caption)
        .shade(Shade::Muted)
        .show(ui);

    let mut auto_align = opts.gain_align.is_auto();
    Checkbox::new(Bind::bound(&mut auto_align))
        .label("Auto Gain-Drift Align")
        .show(ui);
    opts.gain_align = if auto_align {
        GainAlignMode::Auto
    } else {
        GainAlignMode::Off
    };

    let mut kind = ScaleModeKind::from_mode(opts.scale_mode);
    ui.horizontal_wrapped(|ui| {
        Text::new("Scale:").show(ui);
        let select_w = ui.available_width().clamp(96.0_f32, 180.0_f32);
        CraftSelect::pairs(
            "bkg_scale_mode_select",
            &mut kind,
            ScaleModeKind::ALL
                .iter()
                .map(|&mode_kind| (mode_kind, mode_kind.label())),
        )
        .a11y_label("Background scaling mode")
        .width(select_w)
        .show(ui);
    });
    if kind != ScaleModeKind::from_mode(opts.scale_mode) {
        opts.scale_mode = match kind {
            ScaleModeKind::LiveTime => BkgScaleMode::LiveTime,
            ScaleModeKind::Manual => BkgScaleMode::Manual(1.0_f64),
            ScaleModeKind::AnchorWindow => BkgScaleMode::AnchorWindow {
                hi_kev: 2700.0_f64,
                lo_kev: 1600.0_f64,
            },
            ScaleModeKind::PeakLock => BkgScaleMode::PeakLock {
                energy_kev: 1460.8_f64,
                half_width_kev: 60.0_f64,
            },
        };
    }

    render_scale_mode_inputs(ui, &mut opts.scale_mode);

    if let Some(eval) = last_eval {
        if (eval.effective_scale - 1.0_f64).abs() > 1e-3_f64 {
            Text::new(format!("Effective α: {:.4}×", eval.effective_scale))
                .shade(Shade::Muted)
                .show(ui);
        }
        if let Some((gain, off, corr)) = eval.gain_alignment {
            Text::new(format!(
                "Drift: {:+.2}% gain, {:+.1} keV (r={corr:.2})",
                (gain - 1.0_f64) * 100.0_f64,
                off,
            ))
            .shade(Shade::Muted)
            .show(ui);
        }
    }
}

fn render_overlay_envelopes(ui: &mut egui::Ui, opts: &mut BkgOverlayOptions) {
    Text::new("Overlay & Envelopes")
        .role(TypeRole::Caption)
        .shade(Shade::Muted)
        .show(ui);
    let mut show_1s = opts.uncertainty_sigma == Some(1.0_f64);
    let mut show_2s = opts.uncertainty_sigma == Some(2.0_f64);
    ui.horizontal_wrapped(|ui| {
        if Checkbox::new(Bind::bound(&mut show_1s))
            .label("±1σ Band")
            .show(ui)
            .value()
            .is_some()
        {
            opts.uncertainty_sigma = show_1s.then_some(1.0_f64);
        }
        if Checkbox::new(Bind::bound(&mut show_2s))
            .label("±2σ Band")
            .show(ui)
            .value()
            .is_some()
        {
            opts.uncertainty_sigma = show_2s.then_some(2.0_f64);
        }
    });

    Checkbox::new(Bind::bound(&mut opts.show_currie_lc))
        .label("Currie Critical Limit (L_C, 95%)")
        .show(ui);
    Checkbox::new(Bind::bound(&mut opts.highlight_net_excess))
        .label("Highlight Net Excess (FG > BG)")
        .show(ui);
}

fn render_scale_mode_inputs(ui: &mut egui::Ui, scale_mode: &mut BkgScaleMode) {
    match scale_mode {
        BkgScaleMode::LiveTime => {}
        BkgScaleMode::Manual(alpha) => {
            ui.horizontal(|ui| {
                Text::new("α:").show(ui);
                NumberField::new(alpha)
                    .id_salt("bkg_manual_alpha")
                    .range(0.0_f64..=1000.0_f64)
                    .speed(0.02_f64)
                    .decimals(3_usize)
                    .width(84.0_f32)
                    .show(ui);
            });
        }
        BkgScaleMode::AnchorWindow { hi_kev, lo_kev } => {
            ui.horizontal_wrapped(|ui| {
                Text::new("keV:").show(ui);
                NumberField::new(lo_kev)
                    .id_salt("bkg_anchor_lo")
                    .range(0.0_f64..=10_000.0_f64)
                    .speed(5.0_f64)
                    .decimals(1_usize)
                    .width(72.0_f32)
                    .show(ui);
                Text::new("–").show(ui);
                NumberField::new(hi_kev)
                    .id_salt("bkg_anchor_hi")
                    .range(0.0_f64..=10_000.0_f64)
                    .speed(5.0_f64)
                    .decimals(1_usize)
                    .width(72.0_f32)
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
                    .range(10.0_f64..=10_000.0_f64)
                    .speed(1.0_f64)
                    .decimals(1_usize)
                    .width(72.0_f32)
                    .show(ui);
                Text::new("±").show(ui);
                NumberField::new(half_width_kev)
                    .id_salt("bkg_peak_hw")
                    .range(2.0_f64..=500.0_f64)
                    .speed(1.0_f64)
                    .decimals(1_usize)
                    .width(60.0_f32)
                    .show(ui);
                Text::new("keV").show(ui);
            });
        }
    }
}

fn slice_fingerprint(mut hash: u64, values: &[f64]) -> u64 {
    let mix = |acc: u64, val: u64| (acc ^ val).wrapping_mul(0x0100_0000_01b3_u64);
    hash = mix(hash, values.len() as u64);
    let step = (values.len() / 16_usize).max(1_usize);
    for &val in values.iter().step_by(step) {
        hash = mix(hash, val.to_bits());
    }
    if let Some(&last) = values.last() {
        hash = mix(hash, last.to_bits());
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bkg_options_controls_render_across_modes() {
        let mut opts = BkgOverlayOptions {
            signed_subtract: true,
            scale_mode: BkgScaleMode::Manual(1.5_f64),
            ..Default::default()
        };
        let eval = CachedBkgEval {
            baseline: vec![1.0_f64],
            effective_scale: 1.5_f64,
            fingerprint: 42_u64,
            gain_alignment: Some((1.01_f64, 0.5_f64, 0.98_f64)),
            primary: vec![2.0_f64],
        };
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(360.0_f32, 420.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut BkgOverlayOptions| {
                    ui.push_id("mode_none", |ui| {
                        assert!(!render_bkg_options_controls(
                            ui,
                            BkgDisplayMode::None,
                            state,
                            None,
                            false,
                        ));
                    });
                    ui.push_id("mode_overlay", |ui| {
                        assert!(!render_bkg_options_controls(
                            ui,
                            BkgDisplayMode::Overlay,
                            state,
                            Some(&eval),
                            true,
                        ));
                    });
                    ui.push_id("mode_subtract", |ui| {
                        assert!(!render_bkg_options_controls(
                            ui,
                            BkgDisplayMode::Subtract,
                            state,
                            Some(&eval),
                            true,
                        ));
                    });
                },
                opts,
            );
        harness.run();
        opts = *harness.state();
        assert!(opts.has_active_modifiers());
    }
}
