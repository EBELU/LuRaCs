//! Craft form controls: [`NumberField`], [`CraftSlider`], and [`CraftSelect`].
//!
//! All three controls are styled exclusively from the active [`luracs_ui_theme::Tokens`],
//! respect `ui.is_enabled()`, scale heights with typography, render crisp focus rings,
//! and emit AccessKit `WidgetInfo`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

use egui::emath::Numeric;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Key, Margin, PopupCloseBehavior,
    Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use luracs_ui_theme::{Tokens, tokens_from_ctx};

use crate::icons::{IconId, icon_rect_in, paint_icon};

// ---------------------------------------------------------------------------
// CraftSelect
// ---------------------------------------------------------------------------

/// Flat Craft dropdown select control with a vector `ChevronDown` trigger and a
/// Craft-styled scrollable popup menu listing options with `IconId::Check` on the active option.
#[derive(Clone, Debug)]
pub struct CraftSelect {
    id_salt: u64,
    selected_text: String,
    width: Option<f32>,
    height: Option<f32>,
    popup_width: Option<f32>,
    max_height: Option<f32>,
    a11y_label: Option<String>,
}

// ---------------------------------------------------------------------------
// CraftSlider
// ---------------------------------------------------------------------------

/// Thin `4 px` Craft track slider with filled accent bar, crisp `12 px` circular thumb,
/// optional trailing formatted value readout, keyboard navigation, and AccessKit `Role::Slider`.
#[derive(Debug)]
pub struct CraftSlider<'a, T: Numeric> {
    value: &'a mut T,
    range: RangeInclusive<f64>,
    id_salt: Option<u64>,
    step: Option<f64>,
    width: Option<f32>,
    suffix: Option<String>,
    decimals: Option<usize>,
    show_value: bool,
    a11y_label: Option<String>,
}

// ---------------------------------------------------------------------------
// NumberField
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct NumberEditState {
    text: String,
    original_value: f64,
    select_all_pending: bool,
}

/// Craft numeric input field supporting both horizontal drag-to-scrub and click-to-type editing.
///
/// Supports optional muted inline prefix/label (`E₀`, `Width`) and suffix/unit (` keV`, ` pt`),
/// numeric range clamping, configurable scrub speed, live valid commit while typing with
/// `Escape` rollback, focus ring, disabled dimming, and AccessKit `WidgetInfo`.
#[derive(Debug)]
pub struct NumberField<'a, T: Numeric> {
    value: &'a mut T,
    id_salt: Option<u64>,
    range: Option<RangeInclusive<f64>>,
    speed: Option<f64>,
    prefix: Option<String>,
    suffix: Option<String>,
    decimals: Option<usize>,
    fixed_decimals: Option<usize>,
    width: Option<f32>,
    height: Option<f32>,
    a11y_label: Option<String>,
    live_commit: bool,
}

fn clamp_and_convert<T: Numeric>(val: f64, range: Option<&RangeInclusive<f64>>) -> T {
    let clamped = range.map_or(val, |r| val.clamp(*r.start(), *r.end()));
    if T::INTEGRAL {
        T::from_f64(clamped.round())
    } else {
        T::from_f64(clamped)
    }
}

const fn control_corner_radius(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8)
}

fn craft_control_height(tokens: &Tokens, override_h: Option<f32>) -> f32 {
    let base = override_h.unwrap_or(tokens.size.control_height);
    base.max(tokens.typography.body + 6.0).max(20.0)
}

fn format_numeric_value(
    val: f64,
    integral: bool,
    fixed_decimals: Option<usize>,
    max_decimals: Option<usize>,
    speed: Option<f64>,
) -> String {
    if !val.is_finite() {
        return "0".to_owned();
    }
    if integral {
        return format!("{:.0}", val.round());
    }
    if let Some(d) = fixed_decimals {
        return format!("{val:.d$}");
    }
    if val == 0.0 {
        return "0".to_owned();
    }
    let abs = val.abs();
    if abs < 1e-4 || abs >= 1e9 {
        if let Some(d) = max_decimals {
            let threshold = 10_f64.powi(-(d as i32));
            if abs >= threshold && abs < 1e9 {
                return trim_trailing_zeros(format!("{val:.d$}"));
            }
        }
        return format_scientific_clean(val);
    }
    let inferred = speed
        .filter(|&s| s > 0.0 && s < 1.0)
        .map_or(2, |s| (-s.log10().floor()).clamp(2.0, 9.0) as usize);
    let d = max_decimals.unwrap_or(inferred);
    trim_trailing_zeros(format!("{val:.d$}"))
}

fn format_scientific_clean(val: f64) -> String {
    let raw = format!("{val:.6e}");
    let Some((mantissa, exp)) = raw.split_once('e') else {
        return raw;
    };
    let clean_mantissa = trim_trailing_zeros(mantissa.to_owned());
    format!("{clean_mantissa}e{exp}")
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn hash_salt(salt: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    salt.hash(&mut hasher);
    hasher.finish()
}

fn trim_trailing_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        return "0".to_owned();
    }
    s
}

impl CraftSelect {
    /// Set an explicit AccessKit accessible label (defaults to `selected_text`).
    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Convenience drop-in for slice-backed selectors.
    ///
    /// Renders a [`CraftSelect`] with all `options` formatted via `label_fn`, mutating `current`
    /// and returning the trigger [`Response`] with `changed()` set whenever `current` changes.
    pub fn from_slice<T: PartialEq + Clone>(
        ui: &mut Ui,
        id_salt: impl Hash,
        current: &mut T,
        options: &[T],
        label_fn: impl Fn(&T) -> String,
    ) -> Response {
        let selected_label = label_fn(current);
        let mut changed = false;
        let mut resp = Self::new(id_salt, selected_label).show(ui, |ui| {
            for opt in options {
                let label = label_fn(opt);
                if Self::option_value(ui, current, opt.clone(), &label).changed() {
                    changed = true;
                }
            }
        });
        if changed {
            resp.mark_changed();
        }
        resp
    }

    /// Override the trigger height in logical points (defaults to `tokens.size.control_height`,
    /// always at least `tokens.typography.body + 6.0`).
    #[must_use]
    pub const fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// Override the maximum popup menu scroll height in logical points.
    #[must_use]
    pub const fn max_height(mut self, height: f32) -> Self {
        self.max_height = Some(height);
        self
    }

    /// Create a new Craft select trigger keyed by `id_salt` displaying `selected_text`.
    #[must_use]
    pub fn new(id_salt: impl Hash, selected_text: impl Into<String>) -> Self {
        Self {
            id_salt: hash_salt(id_salt),
            selected_text: selected_text.into(),
            width: None,
            height: None,
            popup_width: None,
            max_height: None,
            a11y_label: None,
        }
    }

    /// Render a single Craft-styled option row inside a [`CraftSelect`] popup.
    ///
    /// Paints Craft hover/selected fills and a leading [`IconId::Check`] when `selected` is true.
    pub fn option(ui: &mut Ui, selected: bool, label: &str) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let height = craft_control_height(&tokens, None);
        let pad_x = tokens.size.pad_sm;
        let check_w = 14.0_f32;
        let gap = tokens.size.gap_xs;
        let font = FontId::proportional(tokens.typography.body);

        let galley =
            ui.painter()
                .layout_no_wrap(label.to_owned(), font, tokens.colors.text.primary);
        let desired_w =
            (2.0f32.mul_add(pad_x, check_w + gap + galley.size().x)).max(ui.available_width());
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(desired_w, height), Sense::click());

        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
        });

        if ui.is_rect_visible(rect) {
            let cr = control_corner_radius((tokens.shape.control_radius - 1.0).max(0.0));
            let bg = if resp.is_pointer_button_down_on() {
                tokens.colors.state.pressed
            } else if resp.hovered() {
                tokens.colors.state.hover
            } else if selected {
                tokens.colors.accent.selected
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                ui.painter().rect_filled(rect, cr, bg);
            }

            if selected {
                let check_box = Rect::from_min_size(
                    Pos2::new(rect.left() + pad_x, check_w.mul_add(-0.5, rect.center().y)),
                    Vec2::splat(check_w),
                );
                paint_icon(
                    ui.painter(),
                    icon_rect_in(check_box, 12.0),
                    IconId::Check,
                    tokens.colors.accent.accent,
                );
            }

            let text_left = rect.left() + pad_x + check_w + gap;
            let text_clip = Rect::from_min_max(
                Pos2::new(text_left, rect.top()),
                Pos2::new((rect.right() - pad_x).max(text_left), rect.bottom()),
            );
            let fg = tokens.colors.text.primary;
            ui.painter().with_clip_rect(text_clip).galley(
                Pos2::new(text_left, galley.size().y.mul_add(-0.5, rect.center().y)),
                galley,
                fg,
            );
        }

        resp
    }

    /// Render an option row that mutates `current` to `value` and closes the popup on click.
    pub fn option_value<T: PartialEq>(
        ui: &mut Ui,
        current: &mut T,
        value: T,
        label: &str,
    ) -> Response {
        let selected = *current == value;
        let mut resp = Self::option(ui, selected, label);
        if resp.clicked() {
            if !selected {
                *current = value;
                resp.mark_changed();
            }
            ui.close();
        }
        resp
    }

    /// Override the minimum popup menu width in logical points.
    #[must_use]
    pub const fn popup_width(mut self, width: f32) -> Self {
        self.popup_width = Some(width);
        self
    }

    /// Render the select trigger and scrollable popup menu into `ui`.
    ///
    /// Returns the trigger [`Response`]. Use [`Self::option`] or [`Self::option_value`] inside
    /// `add_contents` for Craft-styled rows with `IconId::Check`.
    pub fn show(self, ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let enabled = ui.is_enabled();
        let height = craft_control_height(&tokens, self.height);
        let pad_x = tokens.size.pad_sm;
        let chevron_w = 14.0_f32;
        let gap = tokens.size.gap_sm;
        let font = FontId::proportional(tokens.typography.body);

        let galley = ui.painter().layout_no_wrap(
            self.selected_text.clone(),
            font,
            if enabled {
                tokens.colors.text.primary
            } else {
                tokens.colors.text.disabled
            },
        );
        let width = self.width.unwrap_or_else(|| {
            (2.0f32.mul_add(pad_x, galley.size().x + gap + chevron_w)).clamp(110.0, 260.0)
        });

        let (rect, base_resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        let trigger_id = ui.make_persistent_id(self.id_salt);
        let popup_id = trigger_id.with("craft_select_popup");

        if !enabled {
            egui::Popup::close_id(ui.ctx(), popup_id);
        }

        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(rect, trigger_id, sense);

        // Consume Escape before Popup::menu so pressing Escape closes ONLY this dropdown
        // and never propagates to close an enclosing CraftDialog / ModalShell / ViewportShell.
        let was_open = enabled && egui::Popup::is_id_open(ui.ctx(), popup_id);
        let escape_closed = was_open
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        if escape_closed {
            egui::Popup::close_id(ui.ctx(), popup_id);
        }

        let is_open = enabled && !escape_closed && egui::Popup::is_id_open(ui.ctx(), popup_id);

        let a11y_label = self
            .a11y_label
            .as_deref()
            .unwrap_or(&self.selected_text)
            .to_owned();
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, a11y_label.clone())
        });

        if enabled && resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if ui.is_rect_visible(rect) {
            let cr = control_corner_radius(tokens.shape.control_radius);
            let bg = if !enabled {
                tokens.colors.surface.field.gamma_multiply(0.65)
            } else if resp.is_pointer_button_down_on() {
                tokens.colors.state.pressed
            } else if resp.hovered() || is_open {
                tokens.colors.surface.button
            } else {
                tokens.colors.surface.field
            };

            let (border_w, border_color) = if enabled && (is_open || resp.has_focus()) {
                (1.5, tokens.colors.accent.accent)
            } else {
                (tokens.shape.stroke_width, tokens.colors.line.button_edge)
            };

            ui.painter().rect_filled(rect, cr, bg);
            ui.painter().rect_stroke(
                rect,
                cr,
                Stroke::new(border_w, border_color),
                StrokeKind::Inside,
            );

            let text_left = rect.left() + pad_x;
            let chevron_left = rect.right() - pad_x - chevron_w;
            let text_clip = Rect::from_min_max(
                Pos2::new(text_left, rect.top() + 1.0),
                Pos2::new(
                    gap.mul_add(-0.5, chevron_left).max(text_left),
                    rect.bottom() - 1.0,
                ),
            );
            let text_color = if enabled {
                tokens.colors.text.primary
            } else {
                tokens.colors.text.disabled
            };
            ui.painter().with_clip_rect(text_clip).galley(
                Pos2::new(text_left, galley.size().y.mul_add(-0.5, rect.center().y)),
                galley,
                text_color,
            );

            let chevron_rect = Rect::from_min_size(
                Pos2::new(chevron_left, chevron_w.mul_add(-0.5, rect.center().y)),
                Vec2::splat(chevron_w),
            );
            let chevron_color = if !enabled {
                tokens.colors.text.disabled
            } else if is_open || resp.hovered() {
                tokens.colors.text.primary
            } else {
                tokens.colors.text.muted
            };
            paint_icon(
                ui.painter(),
                icon_rect_in(chevron_rect, 12.0),
                IconId::ChevronDown,
                chevron_color,
            );
        }

        if enabled && !escape_closed {
            let popup_min_w = self.popup_width.unwrap_or(width).max(width);
            let max_popup_h = self
                .max_height
                .unwrap_or_else(|| (ui.ctx().content_rect().height() * 0.45).clamp(160.0, 320.0));
            let popup_cr = control_corner_radius(tokens.shape.floating_radius);
            let popup_frame = Frame::NONE
                .fill(tokens.colors.surface.panel)
                .stroke(Stroke::new(
                    tokens.shape.stroke_width,
                    tokens.colors.line.border,
                ))
                .corner_radius(popup_cr)
                .inner_margin(Margin::same(4));

            egui::Popup::menu(&resp)
                .id(popup_id)
                .frame(popup_frame)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width((popup_min_w - 8.0).max(80.0));
                    egui::ScrollArea::vertical()
                        .id_salt(popup_id.with("scroll"))
                        .max_height(max_popup_h)
                        .show(ui, |ui| {
                            ui.set_min_width((popup_min_w - 8.0).max(80.0));
                            ui.spacing_mut().item_spacing.y = 2.0;
                            add_contents(ui);
                        });
                });
        }

        drop(base_resp);
        resp
    }

    /// Override the trigger width in logical points (defaults to content-sized, min `110.0 px`).
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

impl<'a, T: Numeric> CraftSlider<'a, T> {
    /// Set an explicit AccessKit accessible label.
    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Set decimal precision for floating-point readouts.
    #[must_use]
    pub const fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = Some(decimals);
        self
    }

    /// Set an explicit persistent ID salt (defaults to egui's auto ID).
    #[must_use]
    pub fn id_salt(mut self, salt: impl Hash) -> Self {
        self.id_salt = Some(hash_salt(salt));
        self
    }

    /// Create a new Craft slider bound to `value` over `range`.
    #[must_use]
    pub fn new(value: &'a mut T, range: RangeInclusive<T>) -> Self {
        let lo = range.start().to_f64();
        let hi = range.end().to_f64();
        Self {
            value,
            range: if lo <= hi { lo..=hi } else { hi..=lo },
            id_salt: None,
            step: None,
            width: None,
            suffix: None,
            decimals: None,
            show_value: true,
            a11y_label: None,
        }
    }

    /// Override the numeric range.
    #[must_use]
    pub fn range(mut self, range: RangeInclusive<T>) -> Self {
        let lo = range.start().to_f64();
        let hi = range.end().to_f64();
        self.range = if lo <= hi { lo..=hi } else { hi..=lo };
        self
    }

    /// Render the slider into `ui`, returning a [`Response`] with `changed()` set
    /// whenever the bound value was modified.
    pub fn show(self, ui: &mut Ui) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let enabled = ui.is_enabled();
        let height = craft_control_height(&tokens, None);
        let track_area_w = self.width.unwrap_or(160.0).max(48.0);
        let mono_font = FontId::monospace(tokens.typography.mono);
        let gap = tokens.size.gap_sm;

        let min = *self.range.start();
        let max = *self.range.end();
        let span = (max - min).abs();

        // Measure readout width conservatively using min, max, fractional sample, and current value.
        let suffix_str = self.suffix.as_deref().unwrap_or("");
        let current_val_text = format!(
            "{}{}",
            format_numeric_value(
                self.value.to_f64(),
                T::INTEGRAL,
                self.decimals,
                self.decimals,
                self.step,
            ),
            suffix_str
        );
        let readout_w = if self.show_value {
            let max_sample = format!(
                "{}{}",
                format_numeric_value(max, T::INTEGRAL, self.decimals, self.decimals, self.step),
                suffix_str
            );
            let min_sample = format!(
                "{}{}",
                format_numeric_value(min, T::INTEGRAL, self.decimals, self.decimals, self.step),
                suffix_str
            );
            let frac_sample = if T::INTEGRAL {
                max_sample.clone()
            } else {
                let d = self.decimals.unwrap_or(2);
                format!("{max:.d$}{suffix_str}")
            };
            let mut w = 28.0_f32;
            for sample in [max_sample, min_sample, frac_sample, current_val_text] {
                let g = ui.painter().layout_no_wrap(
                    sample,
                    mono_font.clone(),
                    tokens.colors.text.primary,
                );
                w = w.max(g.size().x);
            }
            w
        } else {
            0.0
        };

        let total_w = if self.show_value {
            track_area_w + gap + readout_w
        } else {
            track_area_w
        };

        let (outer_rect, base_resp) =
            ui.allocate_exact_size(Vec2::new(total_w, height), Sense::hover());
        let id = match self.id_salt {
            Some(salt) => ui.make_persistent_id(salt),
            None => base_resp.id,
        };

        let track_area_rect = Rect::from_min_size(outer_rect.min, Vec2::new(track_area_w, height));
        let thumb_pad = 7.0_f32;
        let track_left = track_area_rect.left() + thumb_pad;
        let track_right = (track_area_rect.right() - thumb_pad).max(track_left + 1.0);
        let track_w = track_right - track_left;

        let sense = if enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let mut resp = ui.interact(track_area_rect, id, sense);

        let a11y_label = self.a11y_label.clone().unwrap_or_default();
        resp.widget_info(|| {
            egui::WidgetInfo::slider(enabled, self.value.to_f64(), a11y_label.clone())
        });

        let mut changed = false;

        if enabled && (resp.clicked() || resp.dragged() || resp.drag_started()) {
            resp.request_focus();
            if let Some(pos) = resp.interact_pointer_pos() {
                let frac = f64::from(((pos.x - track_left) / track_w).clamp(0.0, 1.0));
                let raw = frac.mul_add(max - min, min);
                let new_val = self.snap_and_clamp(raw);
                if new_val != *self.value {
                    *self.value = new_val;
                    changed = true;
                }
            }
        }

        if enabled && resp.has_focus() {
            let step_delta = self.step.filter(|&s| s > 0.0).unwrap_or_else(|| {
                if T::INTEGRAL {
                    1.0
                } else if span > 0.0 {
                    span / 100.0
                } else {
                    0.1
                }
            });
            let mut next_raw: Option<f64> = None;
            if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowRight))
                || ui
                    .ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp))
            {
                next_raw = Some(self.value.to_f64() + step_delta);
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft))
                || ui
                    .ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown))
            {
                next_raw = Some(self.value.to_f64() - step_delta);
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Home))
            {
                next_raw = Some(min);
            } else if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::End))
            {
                next_raw = Some(max);
            }

            if let Some(raw) = next_raw {
                let new_val = self.snap_and_clamp(raw);
                if new_val != *self.value {
                    *self.value = new_val;
                    changed = true;
                }
            }
        }

        if enabled && (resp.hovered() || resp.dragged()) {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if ui.is_rect_visible(outer_rect) {
            let current_f64 = self.value.to_f64().clamp(min, max);
            let frac = if span > 0.0 {
                ((current_f64 - min) / (max - min)).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };

            let cy = track_area_rect.center().y;
            let track_h = 4.0_f32;
            let track_rect = Rect::from_min_max(
                Pos2::new(track_left, track_h.mul_add(-0.5, cy)),
                Pos2::new(track_right, track_h.mul_add(0.5, cy)),
            );
            let track_cr = CornerRadius::same(2);

            let unfilled_bg = if enabled {
                tokens.colors.surface.field
            } else {
                tokens.colors.surface.field.gamma_multiply(0.6)
            };
            ui.painter().rect_filled(track_rect, track_cr, unfilled_bg);
            ui.painter().rect_stroke(
                track_rect,
                track_cr,
                Stroke::new(tokens.shape.stroke_width, tokens.colors.line.border),
                StrokeKind::Inside,
            );

            let thumb_x = track_w.mul_add(frac, track_left);
            let accent = if enabled {
                tokens.colors.accent.accent
            } else {
                tokens.colors.text.disabled
            };
            if thumb_x > track_left {
                let filled_rect = Rect::from_min_max(
                    track_rect.min,
                    Pos2::new(thumb_x.min(track_right), track_rect.max.y),
                );
                ui.painter().rect_filled(filled_rect, track_cr, accent);
            }

            let thumb_center = Pos2::new(thumb_x, cy);
            let thumb_r = if enabled && (resp.hovered() || resp.dragged()) {
                6.8
            } else {
                6.0
            };

            if enabled && resp.has_focus() {
                ui.painter().circle_stroke(
                    thumb_center,
                    thumb_r + 2.5,
                    Stroke::new(1.5, tokens.colors.accent.accent.gamma_multiply(0.65)),
                );
            }

            let thumb_fill = if enabled {
                tokens.colors.surface.panel
            } else {
                tokens.colors.surface.chrome
            };
            ui.painter()
                .circle_filled(thumb_center, thumb_r, thumb_fill);
            ui.painter()
                .circle_stroke(thumb_center, thumb_r, Stroke::new(1.5, accent));

            if self.show_value {
                let text = format!(
                    "{}{}",
                    format_numeric_value(
                        self.value.to_f64(),
                        T::INTEGRAL,
                        self.decimals,
                        self.decimals,
                        self.step,
                    ),
                    suffix_str
                );
                let text_color = if enabled {
                    tokens.colors.text.primary
                } else {
                    tokens.colors.text.disabled
                };
                let readout_rect = Rect::from_min_max(
                    Pos2::new(track_area_rect.right() + gap, outer_rect.top()),
                    outer_rect.max,
                );
                ui.painter().with_clip_rect(readout_rect).text(
                    Pos2::new(readout_rect.right(), cy),
                    Align2::RIGHT_CENTER,
                    text,
                    mono_font,
                    text_color,
                );
            }
        }

        if changed {
            resp.mark_changed();
        }
        resp
    }

    /// Toggle whether the trailing value readout is displayed (default `true`).
    #[must_use]
    pub const fn show_value(mut self, show: bool) -> Self {
        self.show_value = show;
        self
    }

    fn snap_and_clamp(&self, raw: f64) -> T {
        let min = *self.range.start();
        let stepped = match self.step {
            Some(s) if s > 0.0 => ((raw - min) / s).round().mul_add(s, min),
            _ => raw,
        };
        clamp_and_convert::<T>(stepped, Some(&self.range))
    }

    /// Snap slider values to discrete increments of `step` from the range minimum.
    #[must_use]
    pub const fn step(mut self, step: f64) -> Self {
        self.step = Some(step);
        self
    }

    /// Append a trailing unit suffix to the value readout (e.g. `" pt"`).
    #[must_use]
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    /// Set the slider track width in logical points (default `160.0 px`).
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

impl<'a, T: Numeric> NumberField<'a, T> {
    /// Set an explicit AccessKit accessible label.
    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Set maximum decimal places displayed for floating-point values.
    #[must_use]
    pub const fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = Some(decimals);
        self
    }

    /// Set exact fixed decimal places displayed for floating-point values.
    #[must_use]
    pub const fn fixed_decimals(mut self, decimals: usize) -> Self {
        self.fixed_decimals = Some(decimals);
        self
    }

    /// Override the field height in logical points (defaults to `tokens.size.control_height`,
    /// always at least `tokens.typography.body + 6.0`).
    #[must_use]
    pub const fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// Set an explicit persistent ID salt (defaults to egui's auto ID).
    #[must_use]
    pub fn id_salt(mut self, salt: impl Hash) -> Self {
        self.id_salt = Some(hash_salt(salt));
        self
    }

    /// Alias for [`Self::prefix`] for inline leading labels (e.g. `"Width"`).
    #[must_use]
    pub fn label(self, label: impl Into<String>) -> Self {
        self.prefix(label)
    }

    /// Control whether typed text commits live on every keystroke (`true`, default) or
    /// only on `Enter` / focus loss (`false`). Drag-scrubbing and arrow keys always commit live.
    #[must_use]
    pub const fn live_commit(mut self, live_commit: bool) -> Self {
        self.live_commit = live_commit;
        self
    }

    /// Create a new Craft [`NumberField`] bound to `value`.
    #[must_use]
    pub const fn new(value: &'a mut T) -> Self {
        Self {
            value,
            id_salt: None,
            range: None,
            speed: None,
            prefix: None,
            suffix: None,
            decimals: None,
            fixed_decimals: None,
            width: None,
            height: None,
            a11y_label: None,
            live_commit: true,
        }
    }

    /// Set a leading muted inline prefix (e.g. `"E₀"`).
    #[must_use]
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = Some(prefix.into());
        self
    }

    /// Clamp scrubbed and typed values to `range`.
    #[must_use]
    pub fn range(mut self, range: RangeInclusive<T>) -> Self {
        let lo = range.start().to_f64();
        let hi = range.end().to_f64();
        self.range = Some(if lo <= hi { lo..=hi } else { hi..=lo });
        self
    }

    /// Render the numeric field into `ui`, returning a [`Response`] with `changed()` set
    /// whenever the bound value was modified.
    pub fn show(self, ui: &mut Ui) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let enabled = ui.is_enabled();
        let height = craft_control_height(&tokens, self.height);
        let em = (tokens.typography.body / 13.5).max(1.0);
        let width = self.width.unwrap_or(96.0 * em).max(44.0);
        let pad_x = tokens.size.pad_sm;
        let gap = tokens.size.gap_xs;

        let (rect, base_resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        let id = match self.id_salt {
            Some(salt) => ui.make_persistent_id(salt),
            None => base_resp.id,
        };
        let edit_state_id = id.with("num_edit_state");
        let text_edit_id = id.with("num_text_edit");
        let drag_accum_id = id.with("num_drag_accum");

        let speed = self
            .speed
            .unwrap_or(if T::INTEGRAL { 0.25 } else { 0.1 })
            .abs()
            .max(1e-12);

        // If disabled while editing, drop edit state immediately.
        if !enabled {
            ui.ctx().data_mut(|d| {
                d.remove_temp::<NumberEditState>(edit_state_id);
                d.remove_temp::<f64>(drag_accum_id);
            });
        }

        let existing_edit: Option<NumberEditState> = if enabled {
            ui.ctx().data_mut(|d| d.get_temp(edit_state_id))
        } else {
            None
        };

        let mono_font = FontId::monospace(tokens.typography.mono);
        let meta_font = FontId::proportional(tokens.typography.small);
        let cr = control_corner_radius(tokens.shape.control_radius);

        let prefix_galley = self.prefix.as_ref().map(|p| {
            let color = if enabled {
                tokens.colors.text.muted
            } else {
                tokens.colors.text.disabled
            };
            ui.painter()
                .layout_no_wrap(p.clone(), meta_font.clone(), color)
        });
        let suffix_galley = self.suffix.as_ref().map(|s| {
            let color = if enabled {
                tokens.colors.text.muted
            } else {
                tokens.colors.text.disabled
            };
            ui.painter()
                .layout_no_wrap(s.clone(), meta_font.clone(), color)
        });

        let prefix_w = prefix_galley.as_ref().map_or(0.0, |g| g.size().x + gap);
        let suffix_w = suffix_galley.as_ref().map_or(0.0, |g| g.size().x + gap);

        let mut changed = false;

        if let Some(mut edit_state) = existing_edit {
            // --- Click-to-type inline TextEdit mode ---
            let bg = tokens.colors.surface.field;
            let clip_rect = rect.shrink2(Vec2::new(pad_x * 0.5, 1.0));
            if ui.is_rect_visible(rect) {
                ui.painter().rect_filled(rect, cr, bg);
                ui.painter().rect_stroke(
                    rect,
                    cr,
                    Stroke::new(1.5, tokens.colors.accent.accent),
                    StrokeKind::Inside,
                );
                let painter = ui.painter().with_clip_rect(clip_rect);
                if let Some(pg) = &prefix_galley {
                    painter.galley(
                        Pos2::new(
                            rect.left() + pad_x,
                            pg.size().y.mul_add(-0.5, rect.center().y),
                        ),
                        pg.clone(),
                        tokens.colors.text.muted,
                    );
                }
                if let Some(sg) = &suffix_galley {
                    painter.galley(
                        Pos2::new(
                            rect.right() - pad_x - sg.size().x,
                            sg.size().y.mul_add(-0.5, rect.center().y),
                        ),
                        sg.clone(),
                        tokens.colors.text.muted,
                    );
                }
            }

            let inner_left = rect.left() + pad_x + prefix_w;
            let max_right = rect.right() - pad_x - suffix_w;
            let inner_right = max_right.max(inner_left + 12.0).min(rect.right() - pad_x);
            let inner_rect = Rect::from_min_max(
                Pos2::new(inner_left, rect.top() + 2.0),
                Pos2::new(inner_right, rect.bottom() - 2.0),
            );

            let just_entered = edit_state.select_all_pending;
            if just_entered {
                ui.memory_mut(|m| m.request_focus(text_edit_id));
                let mut state =
                    egui::TextEdit::load_state(ui.ctx(), text_edit_id).unwrap_or_default();
                let len = edit_state.text.chars().count();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(len),
                    )));
                state.store(ui.ctx(), text_edit_id);
                edit_state.select_all_pending = false;
                ui.ctx().request_repaint();
            }

            let escape_pressed = ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
            let enter_pressed = ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));

            let mut child_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(inner_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let edit_resp = child_ui.add(
                egui::TextEdit::singleline(&mut edit_state.text)
                    .id(text_edit_id)
                    .frame(Frame::NONE)
                    .font(mono_font)
                    .desired_width(inner_rect.width())
                    .text_color(tokens.colors.text.primary),
            );

            if escape_pressed {
                // Roll back any live-committed value to the pre-edit snapshot.
                let restored: T = clamp_and_convert(edit_state.original_value, self.range.as_ref());
                if restored != *self.value {
                    *self.value = restored;
                    changed = true;
                }
                ui.ctx()
                    .data_mut(|d| d.remove_temp::<NumberEditState>(edit_state_id));
                ui.memory_mut(|m| m.surrender_focus(text_edit_id));
            } else {
                // Commit typed text either live (default) or only on Enter / focus loss.
                let should_commit = (self.live_commit && edit_resp.changed())
                    || enter_pressed
                    || (!just_entered && edit_resp.lost_focus());
                if should_commit
                    && let Ok(parsed) = edit_state.text.trim().parse::<f64>()
                    && parsed.is_finite()
                {
                    let new_val: T = clamp_and_convert(parsed, self.range.as_ref());
                    if new_val != *self.value {
                        *self.value = new_val;
                        changed = true;
                    }
                }

                if enter_pressed || (!just_entered && edit_resp.lost_focus()) {
                    ui.ctx()
                        .data_mut(|d| d.remove_temp::<NumberEditState>(edit_state_id));
                    ui.memory_mut(|m| m.surrender_focus(text_edit_id));
                } else {
                    ui.ctx()
                        .data_mut(|d| d.insert_temp(edit_state_id, edit_state));
                }
            }

            let mut resp = base_resp;
            if changed {
                resp.mark_changed();
            }
            return resp;
        }

        // --- Display / Drag-to-scrub mode ---
        let sense = if enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let mut resp = ui.interact(rect, id, sense);

        let a11y_text = self.a11y_label.clone().or_else(|| self.prefix.clone());
        resp.widget_info(|| {
            let mut info = egui::WidgetInfo::drag_value(enabled, self.value.to_f64());
            if let Some(label) = &a11y_text {
                info.label = Some(label.clone());
            }
            info
        });

        if enabled && (resp.hovered() || resp.dragged()) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }

        if enabled && resp.drag_started() {
            ui.ctx()
                .data_mut(|d| d.insert_temp(drag_accum_id, self.value.to_f64()));
            resp.request_focus();
        }

        if enabled && resp.dragged() {
            let dx = f64::from(resp.drag_delta().x);
            if dx != 0.0 {
                let prev_accum = ui
                    .ctx()
                    .data_mut(|d| d.get_temp::<f64>(drag_accum_id))
                    .unwrap_or_else(|| self.value.to_f64());
                let mut next_accum = dx.mul_add(speed, prev_accum);
                if let Some(r) = &self.range {
                    next_accum = next_accum.clamp(*r.start(), *r.end());
                }
                ui.ctx()
                    .data_mut(|d| d.insert_temp(drag_accum_id, next_accum));
                let new_val: T = clamp_and_convert(next_accum, self.range.as_ref());
                if new_val != *self.value {
                    *self.value = new_val;
                    changed = true;
                }
            }
        }

        if resp.drag_stopped() {
            ui.ctx().data_mut(|d| d.remove_temp::<f64>(drag_accum_id));
        }

        // Keyboard support when focused in display mode.
        let mut enter_edit_mode = enabled && resp.clicked();
        if enabled && resp.has_focus() {
            if ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
            {
                enter_edit_mode = true;
            } else {
                let key_step = if T::INTEGRAL { 1.0 } else { speed };
                let mut delta = 0.0;
                if ui
                    .ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp))
                    || ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowRight))
                {
                    delta += key_step;
                }
                if ui
                    .ctx()
                    .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown))
                    || ui
                        .ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft))
                {
                    delta -= key_step;
                }
                if delta != 0.0 {
                    let new_val: T =
                        clamp_and_convert(self.value.to_f64() + delta, self.range.as_ref());
                    if new_val != *self.value {
                        *self.value = new_val;
                        changed = true;
                    }
                }
            }
        }

        let formatted = format_numeric_value(
            self.value.to_f64(),
            T::INTEGRAL,
            self.fixed_decimals,
            self.decimals,
            self.speed,
        );

        if enter_edit_mode {
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    edit_state_id,
                    NumberEditState {
                        text: formatted.clone(),
                        original_value: self.value.to_f64(),
                        select_all_pending: true,
                    },
                );
            });
            ui.memory_mut(|m| m.request_focus(text_edit_id));
            ui.ctx().request_repaint();
        }

        if ui.is_rect_visible(rect) {
            let bg = if enabled {
                tokens.colors.surface.field
            } else {
                tokens.colors.surface.field.gamma_multiply(0.65)
            };
            let (border_w, border_color) = if enabled && (resp.has_focus() || resp.dragged()) {
                (1.5, tokens.colors.accent.accent)
            } else if enabled && resp.hovered() {
                (tokens.shape.stroke_width, tokens.colors.line.button_edge)
            } else {
                (tokens.shape.stroke_width, tokens.colors.line.field_edge)
            };

            ui.painter().rect_filled(rect, cr, bg);
            ui.painter().rect_stroke(
                rect,
                cr,
                Stroke::new(border_w, border_color),
                StrokeKind::Inside,
            );

            let clip_rect = rect.shrink2(Vec2::new(pad_x * 0.5, 1.0));
            let painter = ui.painter().with_clip_rect(clip_rect);

            if let Some(pg) = &prefix_galley {
                painter.galley(
                    Pos2::new(
                        rect.left() + pad_x,
                        pg.size().y.mul_add(-0.5, rect.center().y),
                    ),
                    pg.clone(),
                    if enabled {
                        tokens.colors.text.muted
                    } else {
                        tokens.colors.text.disabled
                    },
                );
            }
            if let Some(sg) = &suffix_galley {
                painter.galley(
                    Pos2::new(
                        rect.right() - pad_x - sg.size().x,
                        sg.size().y.mul_add(-0.5, rect.center().y),
                    ),
                    sg.clone(),
                    if enabled {
                        tokens.colors.text.muted
                    } else {
                        tokens.colors.text.disabled
                    },
                );
            }

            let val_color = if enabled {
                tokens.colors.text.primary
            } else {
                tokens.colors.text.disabled
            };
            let val_right = rect.right() - pad_x - suffix_w;
            let val_left = rect.left() + pad_x + prefix_w;
            let val_galley = painter.layout_no_wrap(formatted, mono_font, val_color);
            let val_x = if self.prefix.is_some() || self.suffix.is_some() {
                (val_right - val_galley.size().x).max(val_left)
            } else {
                (val_right - val_left - val_galley.size().x)
                    .mul_add(0.5, val_left)
                    .max(val_left)
            };
            painter.galley(
                Pos2::new(val_x, val_galley.size().y.mul_add(-0.5, rect.center().y)),
                val_galley,
                val_color,
            );
        }

        if changed {
            resp.mark_changed();
        }
        resp
    }

    /// Set horizontal drag-to-scrub sensitivity in value units per logical pixel.
    #[must_use]
    pub const fn speed(mut self, speed: f64) -> Self {
        self.speed = Some(speed);
        self
    }

    /// Set a trailing muted inline unit/suffix (e.g. `" keV"`).
    #[must_use]
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    /// Alias for [`Self::suffix`] for inline trailing units (e.g. `"pt"`).
    #[must_use]
    pub fn unit(self, unit: impl Into<String>) -> Self {
        self.suffix(unit)
    }

    /// Override the field width in logical points (default `96.0 px`, scaled with font size).
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}
