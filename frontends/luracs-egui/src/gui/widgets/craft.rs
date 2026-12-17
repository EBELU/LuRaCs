//! Thin ergonomic `egui` adapters over `craft-ui-widgets` and `craft-ui-panels` components.
//!
//! Bridges `LuRaCs`'s immediate-mode `&mut T` / `egui::Response` call sites onto
//! `craft_ui_widgets::{buttons, choice, display, text, value_drag}` and
//! `craft_ui_panels::sections` with zero duplicated widget logic.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft_ui_panels::sections::Section as CraftSection;
use craft_ui_widgets::buttons::{Button as CraftButton, IconButton as CraftIconButton};
use craft_ui_widgets::choice::{Segmented as CraftSegmented, SegmentedLayout};
use craft_ui_widgets::display::{Badge as CraftBadge, Divider as CraftDivider};
use craft_ui_widgets::text::{
    NumberField as CraftNumberField, NumberFit, NumberKeys,
};
use craft_ui_widgets::value_drag::Slider as CraftValueSlider;
use eframe::egui::emath::Numeric;
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontId, Frame, Margin, PopupCloseBehavior, Pos2, Rect,
    Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::gui::widgets::{IconId, icon_rect_in, paint_icon};
use crate::theme_egui::{Tokens, tokens_from_ctx};

fn hash_salt(salt: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    salt.hash(&mut hasher);
    hasher.finish()
}

const fn control_corner_radius(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8)
}

fn craft_control_height(tokens: &Tokens, override_h: Option<f32>) -> f32 {
    let base = override_h.unwrap_or(tokens.size.control_height);
    base.max(tokens.typography.body + 6.0).max(20.0)
}

/// Semantic tone for [`Badge`] and status indicators.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BadgeTone {
    /// Neutral muted pill.
    #[default]
    Neutral,
    /// Primary brand accent tint and foreground.
    Accent,
    /// Positive / healthy status tint and foreground.
    Success,
    /// Caution / degraded status tint and foreground.
    Warning,
    /// Error / failure status tint and foreground.
    Error,
}

impl BadgeTone {
    /// Converts this tone into a [`craft_theme::variant::Tone`].
    #[must_use]
    pub const fn to_craft_tone(self) -> Tone {
        match self {
            Self::Neutral => Tone::Neutral,
            Self::Accent => Tone::Accent,
            Self::Success => Tone::Good,
            Self::Warning => Tone::Warn,
            Self::Error => Tone::Bad,
        }
    }
}

/// Compact semantic pill badge backed by [`craft_ui_widgets::display::Badge`].
#[derive(Clone, Debug)]
pub struct Badge {
    text: String,
    tone: BadgeTone,
}

impl Badge {
    /// Creates a neutral badge with `text`.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: BadgeTone::Neutral,
        }
    }

    /// Sets the semantic tone of the badge.
    #[must_use]
    pub const fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }

    /// Renders the badge into `ui` via [`craft_ui_widgets::display::Badge`].
    pub fn show(self, ui: &mut Ui) -> Response {
        CraftBadge::new(self.text)
            .variant(Variant::look(Emphasis::Soft, self.tone.to_craft_tone()))
            .show(ui)
    }
}

/// Hairline divider backed by [`craft_ui_widgets::display::Divider`].
#[derive(Clone, Copy, Debug)]
pub struct Divider {
    vertical: bool,
    length: Option<f32>,
}

impl Divider {
    /// Creates a horizontal hairline divider.
    #[must_use]
    pub const fn horizontal() -> Self {
        Self {
            vertical: false,
            length: None,
        }
    }

    /// Creates a vertical hairline divider.
    #[must_use]
    pub const fn vertical() -> Self {
        Self {
            vertical: true,
            length: None,
        }
    }

    /// Overrides explicit divider length along its vertical axis.
    #[must_use]
    pub const fn length(mut self, length: f32) -> Self {
        self.length = Some(length);
        self
    }

    /// Renders the divider into `ui` via [`craft_ui_widgets::display::Divider`].
    pub fn show(self, ui: &mut Ui) -> Response {
        if self.vertical {
            if let Some(len) = self.length {
                let mut child_rect = ui.available_rect_before_wrap();
                child_rect.max.y = child_rect.min.y + len.max(1.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(child_rect), |ui| {
                    CraftDivider::vertical().show(ui)
                })
                .inner
            } else {
                CraftDivider::vertical().show(ui)
            }
        } else {
            CraftDivider::horizontal().show(ui)
        }
    }
}

/// Flat icon (or icon + label) button backed by [`craft_ui_widgets::buttons::IconButton`]
/// and [`craft_ui_widgets::buttons::Button`].
#[derive(Clone, Debug)]
pub struct IconButton {
    icon: IconId,
    label: Option<String>,
    active: bool,
    danger: bool,
    accent: bool,
    size: f32,
    tooltip: Option<String>,
    enabled: bool,
}

impl IconButton {
    /// Creates a new icon button with default size (`28.0 px`).
    #[must_use]
    pub const fn new(icon: IconId) -> Self {
        Self {
            icon,
            label: None,
            active: false,
            danger: false,
            accent: false,
            size: 28.0,
            tooltip: None,
            enabled: true,
        }
    }

    /// Styles the button with primary accent emphasis.
    #[must_use]
    pub const fn accent(mut self, accent: bool) -> Self {
        self.accent = accent;
        self
    }

    /// Marks the button as toggled / active.
    #[must_use]
    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Styles the button as a destructive / danger action.
    #[must_use]
    pub const fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Enables or disables interaction.
    #[must_use]
    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Attaches an optional text label beside the icon.
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets button height in logical points.
    #[must_use]
    pub const fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    /// Attaches a hover tooltip.
    #[must_use]
    pub fn tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Renders the button into `ui`.
    pub fn show(self, ui: &mut Ui) -> Response {
        let mut resp = if let Some(label_text) = self.label {
            let mut btn = CraftButton::new(label_text)
                .icon(self.icon.spec())
                .enabled(self.enabled);
            if self.danger {
                btn = btn.variant(Variant::look(Emphasis::Soft, Tone::Bad));
            } else if self.accent {
                btn = btn.variant(Variant::PRIMARY);
            } else if self.active {
                btn = btn.variant(Variant::look(Emphasis::Soft, Tone::Accent));
            } else {
                btn = btn.variant(Variant::SECONDARY);
            }
            if let Some(tip) = self.tooltip {
                btn = btn.tooltip(tip);
            }
            btn.show(ui).response
        } else {
            let a11y = self.tooltip.clone().unwrap_or_default();
            let mut btn = CraftIconButton::new(self.icon.spec())
                .label(a11y)
                .selected(self.active)
                .enabled(self.enabled);
            if self.danger {
                btn = btn.variant(Variant::look(Emphasis::Ghost, Tone::Bad));
            } else if self.accent {
                btn = btn.variant(Variant::look(Emphasis::Ghost, Tone::Accent));
            }
            if let Some(tip) = self.tooltip {
                btn = btn.tooltip(tip);
            }
            btn.show(ui).response
        };
        if !self.enabled {
            resp = resp.on_disabled_hover_text("");
        }
        resp
    }
}

/// Segmented control backed by [`craft_ui_widgets::choice::Segmented`].
#[derive(Clone, Copy, Debug)]
pub struct Segmented {
    id_salt: u64,
    height: Option<f32>,
}

impl Segmented {
    /// Creates a new segmented control keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl Hash + std::fmt::Debug) -> Self {
        Self {
            id_salt: hash_salt(id_salt),
            height: None,
        }
    }

    /// Overrides control height hint (kept for caller compatibility).
    #[must_use]
    pub const fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// Renders the segmented control via [`craft_ui_widgets::choice::Segmented`].
    pub fn show<T: PartialEq + Copy + Send + Sync + std::fmt::Debug + 'static>(
        self,
        ui: &mut Ui,
        current: &mut T,
        items: &[(T, &str)],
    ) -> Response {
        let entries: Vec<Entry<T>> = items
            .iter()
            .map(|&(val, label)| Entry::new(val, label.to_owned()))
            .collect();
        let before = *current;
        let out = ui
            .push_id(self.id_salt, |ui| {
                CraftSegmented::new("Segmented", Bind::bound(current), &entries)
                    .layout(SegmentedLayout::Row)
                    .show(ui)
            })
            .inner;
        let mut resp = out.response;
        if *current != before || !out.events.is_empty() {
            resp.mark_changed();
        }
        resp
    }
}

/// Numeric input field backed by [`craft_ui_widgets::text::NumberField`].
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
    a11y_label: Option<String>,
}

impl<'a, T: Numeric> NumberField<'a, T> {
    /// Creates a new numeric field bound to `value`.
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
            a11y_label: None,
        }
    }

    /// Sets an explicit AccessKit accessible label.
    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Sets the maximum decimal places displayed.
    #[must_use]
    pub const fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = Some(decimals);
        self
    }

    /// Sets an exact fixed number of decimal places displayed.
    #[must_use]
    pub const fn fixed_decimals(mut self, decimals: usize) -> Self {
        self.fixed_decimals = Some(decimals);
        self
    }

    /// Sets an explicit persistent ID salt.
    #[must_use]
    pub fn id_salt(mut self, salt: impl Hash) -> Self {
        self.id_salt = Some(hash_salt(salt));
        self
    }

    /// Sets an optional inline prefix label.
    #[must_use]
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = Some(prefix.into());
        self
    }

    /// Clamps the numeric value to `range`.
    #[must_use]
    pub fn range(mut self, range: RangeInclusive<T>) -> Self {
        let lo = range.start().to_f64();
        let hi = range.end().to_f64();
        self.range = Some(if lo <= hi { lo..=hi } else { hi..=lo });
        self
    }

    /// Sets the scrub/step increment.
    #[must_use]
    pub const fn speed(mut self, speed: f64) -> Self {
        self.speed = Some(speed);
        self
    }

    /// Sets an optional trailing unit suffix.
    #[must_use]
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    /// Controls whether typed edits commit live (kept for caller compatibility).
    #[must_use]
    pub const fn live_commit(self, _live: bool) -> Self {
        self
    }

    /// Sets an explicit width in logical points.
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Renders the numeric field into `ui` via [`craft_ui_widgets::text::NumberField`].
    pub fn show(self, ui: &mut Ui) -> Response {
        let before = self.value.to_f64();
        let mut current = Some(before);
        let label = self.a11y_label.clone().unwrap_or_else(|| {
            match (self.prefix.as_deref(), self.suffix.as_deref()) {
                (Some(p), Some(s)) => format!("{p}{s}"),
                (Some(p), None) => p.to_owned(),
                (None, Some(s)) => s.trim().to_owned(),
                (None, None) => "Value".to_owned(),
            }
        });

        let mut field = CraftNumberField::new(label, Bind::bound(&mut current))
            .keys(NumberKeys::Bar)
            .fit(NumberFit::Value);
        if let Some(range) = self.range.clone() {
            field = field.range(range);
        }
        if let Some(speed) = self.speed
            && speed.is_finite()
            && speed > 0.0
        {
            field = field.step(speed).scrub_step(speed);
        } else if T::INTEGRAL {
            field = field.step(1.0).scrub_step(1.0);
        }
        if T::INTEGRAL {
            field = field.whole_only(true).max_decimals(0);
        } else if let Some(d) = self.fixed_decimals.or(self.decimals) {
            field = field.max_decimals(d);
        }
        if let Some(unit) = self.suffix {
            let trimmed = unit.trim();
            if !trimmed.is_empty() {
                field = field.unit(trimmed.to_owned());
            }
        }
        let prefix = self.prefix;
        let tokens = tokens_from_ctx(ui.ctx());
        let target_h = craft_control_height(&tokens, None);
        let show_field = |ui: &mut Ui, field: CraftNumberField<'_>| {
            if let Some(w) = self.width {
                ui.allocate_ui_with_layout(
                    Vec2::new(w, target_h),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_max_width(w);
                        field.show(ui)
                    },
                )
                .inner
            } else {
                field.show(ui)
            }
        };
        let out = if let Some(salt) = self.id_salt {
            ui.push_id(salt, |ui| {
                ui.horizontal(|ui| {
                    if let Some(p) = prefix {
                        ui.label(
                            egui::RichText::new(p)
                                .size(tokens.typography.small)
                                .color(tokens.colors.text.muted),
                        );
                    }
                    show_field(ui, field)
                })
                .inner
            })
            .inner
        } else if prefix.is_some() {
            ui.horizontal(|ui| {
                if let Some(p) = prefix {
                    ui.label(
                        egui::RichText::new(p)
                            .size(tokens.typography.small)
                            .color(tokens.colors.text.muted),
                    );
                }
                show_field(ui, field)
            })
            .inner
        } else {
            show_field(ui, field)
        };

        let mut resp = out.edit.response;
        let updated = current.unwrap_or(before);
        let clamped = self
            .range
            .as_ref()
            .map_or(updated, |r| updated.clamp(*r.start(), *r.end()));
        let next = if T::INTEGRAL {
            T::from_f64(clamped.round())
        } else {
            T::from_f64(clamped)
        };
        if next != *self.value || !out.edit.events.is_empty() {
            *self.value = next;
            resp.mark_changed();
        }
        resp
    }
}

/// Slider backed by [`craft_ui_widgets::value_drag::Slider`].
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

impl<'a, T: Numeric> CraftSlider<'a, T> {
    /// Creates a new slider bound to `value` over `range`.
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

    /// Sets an explicit AccessKit accessible label.
    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Sets decimal precision for value readouts.
    #[must_use]
    pub const fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = Some(decimals);
        self
    }

    /// Sets an explicit persistent ID salt.
    #[must_use]
    pub fn id_salt(mut self, salt: impl Hash) -> Self {
        self.id_salt = Some(hash_salt(salt));
        self
    }

    /// Toggles the trailing value readout.
    #[must_use]
    pub const fn show_value(mut self, show: bool) -> Self {
        self.show_value = show;
        self
    }

    /// Sets the discrete step increment.
    #[must_use]
    pub const fn step(mut self, step: f64) -> Self {
        self.step = Some(step);
        self
    }

    /// Sets a trailing unit suffix for the value readout.
    #[must_use]
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    /// Sets the track width in logical points.
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Renders the slider into `ui` via [`craft_ui_widgets::value_drag::Slider`].
    pub fn show(self, ui: &mut Ui) -> Response {
        let mut current = self.value.to_f64();
        let label = self.a11y_label.unwrap_or_else(|| "Slider".to_owned());
        let mut resp = ui
            .horizontal(|ui| {
                let mut slider = CraftValueSlider::new(Bind::bound(&mut current), self.range.clone())
                    .label(label);
                if let Some(step) = self.step {
                    slider = slider.step(step);
                } else if T::INTEGRAL {
                    slider = slider.step(1.0);
                }
                let out = if let Some(salt) = self.id_salt {
                    ui.push_id(salt, |ui| {
                        if let Some(w) = self.width {
                            ui.set_max_width(w);
                        }
                        slider.show(ui)
                    })
                    .inner
                } else {
                    if let Some(w) = self.width {
                        ui.set_max_width(w);
                    }
                    slider.show(ui)
                };
                if self.show_value {
                    let suffix = self.suffix.as_deref().unwrap_or("");
                    let formatted = if T::INTEGRAL {
                        format!("{:.0}{suffix}", current.round())
                    } else {
                        let d = self.decimals.unwrap_or(2);
                        format!("{current:.d$}{suffix}")
                    };
                    ui.monospace(formatted);
                }
                out
            })
            .inner;

        let clamped = current.clamp(*self.range.start(), *self.range.end());
        let next = if T::INTEGRAL {
            T::from_f64(clamped.round())
        } else {
            T::from_f64(clamped)
        };
        if next != *self.value || !resp.events.is_empty() {
            *self.value = next;
            resp.response.mark_changed();
        }
        resp.response
    }
}

/// Collapsible inspector section backed by [`craft_ui_panels::sections::Section`].
#[derive(Debug)]
pub struct Section {
    id_salt: u64,
    title: String,
    default_open: bool,
}

impl Section {
    /// Creates a new collapsible section with `id_salt` and `title`.
    #[must_use]
    pub fn new(id_salt: impl Hash, title: impl Into<String>) -> Self {
        Self {
            id_salt: hash_salt(id_salt),
            title: title.into(),
            default_open: true,
        }
    }

    /// Sets whether the section starts expanded on first render.
    #[must_use]
    pub const fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    /// Renders the section header and collapsible body into `ui` via
    /// [`craft_ui_panels::sections::Section`].
    pub fn show(self, ui: &mut Ui, mut add_body: impl FnMut(&mut Ui)) {
        let mut pass_idx = 0u8;
        ui.push_id(self.id_salt, |ui| {
            CraftSection::new(self.title)
                .initially_open(self.default_open)
                .show(ui, |ui, _cx| {
                    let idx = pass_idx;
                    pass_idx = pass_idx.wrapping_add(1);
                    ui.push_id(idx, |ui| {
                        add_body(ui);
                    });
                });
        });
    }
}

/// Vertical stack container for [`Section`]s.
#[derive(Debug)]
pub struct SectionStack {
    id_salt: u64,
}

impl SectionStack {
    /// Creates a new section stack keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl Hash) -> Self {
        Self {
            id_salt: hash_salt(id_salt),
        }
    }

    /// Renders all child sections stacked vertically.
    pub fn show(self, ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
        ui.push_id(self.id_salt, |ui| {
            ui.vertical(add_contents);
        });
    }
}

/// Flat Craft dropdown select control for dynamic option menus.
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

impl CraftSelect {
    /// Creates a new Craft select trigger keyed by `id_salt` displaying `selected_text`.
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

    /// Sets an explicit AccessKit accessible label.
    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Overrides the trigger width in logical points.
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Overrides the trigger height in logical points.
    #[must_use]
    pub const fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    /// Overrides the minimum popup width in logical points.
    #[must_use]
    pub const fn popup_width(mut self, width: f32) -> Self {
        self.popup_width = Some(width);
        self
    }

    /// Overrides the maximum popup scroll height in logical points.
    #[must_use]
    pub const fn max_height(mut self, height: f32) -> Self {
        self.max_height = Some(height);
        self
    }

    /// Renders a single option row inside a [`CraftSelect`] popup.
    pub fn option(ui: &mut Ui, selected: bool, label: &str) -> Response {
        let tokens = tokens_from_ctx(ui.ctx());
        let height = craft_control_height(&tokens, None);
        let pad_x = tokens.size.pad_sm;
        let mark_w = 14.0_f32;
        let gap = tokens.size.gap_xs;
        let font = FontId::proportional(tokens.typography.body);

        let galley =
            ui.painter()
                .layout_no_wrap(label.to_owned(), font, tokens.colors.text.primary);
        let desired_w =
            (2.0f32.mul_add(pad_x, mark_w + gap + galley.size().x)).max(ui.available_width());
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
                let cx = mark_w.mul_add(0.5, rect.left() + pad_x);
                let cy = rect.center().y;
                ui.painter().circle_filled(
                    Pos2::new(cx, cy),
                    3.0,
                    tokens.colors.accent.accent,
                );
            }

            let text_left = rect.left() + pad_x + mark_w + gap;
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

    /// Renders an option row that mutates `current` to `value` and closes the popup on click.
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

    /// Renders the select trigger and scrollable popup menu into `ui`.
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

        let sense = if enabled { Sense::click() } else { Sense::hover() };
        let resp = ui.interact(rect, trigger_id, sense);

        let was_open = enabled && egui::Popup::is_id_open(ui.ctx(), popup_id);
        let escape_closed = was_open && crate::gui::chrome::consume_escape(ui.ctx());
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
}
