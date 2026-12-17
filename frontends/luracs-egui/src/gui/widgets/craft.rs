//! Thin ergonomic `egui` adapters over `craft-ui-widgets` and `craft-ui-panels` components.
//!
//! Bridges `LuRaCs`'s immediate-mode `&mut T` / `egui::Response` call sites onto
//! `craft_ui_widgets::{buttons, choice, display, pickers, text}` and
//! `craft_ui_panels::sections` with zero duplicated widget logic or custom `egui` painting.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::RangeInclusive;

use craft_behavior::Value;
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft_ui_panels::sections::Section as CraftSection;
use craft_ui_widgets::buttons::{Button as CraftButton, IconButton as CraftIconButton};
use craft_ui_widgets::choice::{Segmented as CraftSegmented, SegmentedLayout};
use craft_ui_widgets::display::{Badge as CraftBadge, Divider as CraftDivider};
use craft_ui_widgets::pickers::Select as CraftPickerSelect;
use craft_ui_widgets::text::{NumberField as CraftNumberField, NumberFit};
use eframe::egui::emath::Numeric;
use eframe::egui::{self, Response, Ui, Vec2};

use crate::gui::widgets::IconId;
use crate::theme_egui::tokens_from_ctx;

fn hash_salt(salt: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    salt.hash(&mut hasher);
    hasher.finish()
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
                let avail = ui.available_rect_before_wrap();
                let clamped = len.max(1.0).min(avail.height().max(1.0));
                let cy = avail.center().y;
                let mut child_rect = avail;
                child_rect.min.y = 0.5f32.mul_add(-clamped, cy);
                child_rect.max.y = 0.5f32.mul_add(clamped, cy);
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
    tooltip: Option<String>,
    enabled: bool,
}

impl IconButton {
    /// Creates a new icon button.
    #[must_use]
    pub const fn new(icon: IconId) -> Self {
        Self {
            icon,
            label: None,
            active: false,
            danger: false,
            accent: false,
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

    /// Keeps caller sizing hint (Craft controls size via theme density).
    #[must_use]
    pub const fn size(self, _size: f32) -> Self {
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
            let variant = if self.danger {
                Variant::look(Emphasis::Soft, Tone::Bad)
            } else if self.accent {
                Variant::PRIMARY
            } else if self.active {
                Variant::look(Emphasis::Soft, Tone::Accent)
            } else {
                Variant::SECONDARY
            };
            let mut btn = CraftButton::new(label_text)
                .icon(self.icon.spec())
                .variant(variant)
                .enabled(self.enabled);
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
}

impl Segmented {
    /// Creates a new segmented control keyed by `id_salt`.
    #[must_use]
    pub fn new(id_salt: impl Hash + std::fmt::Debug) -> Self {
        Self {
            id_salt: hash_salt(id_salt),
        }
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

        let mut field =
            CraftNumberField::new(label, Bind::bound(&mut current)).fit(NumberFit::Value);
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

        let tokens = tokens_from_ctx(ui.ctx());
        let target_h = tokens
            .size
            .control_height
            .max(tokens.typography.body + 6.0)
            .max(20.0);
        let prefix = self.prefix;
        let width = self.width;
        let render = |ui: &mut Ui| {
            let show_field = |ui: &mut Ui| {
                if let Some(w) = width {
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
            if let Some(p) = prefix {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(p)
                            .size(tokens.typography.small)
                            .color(tokens.colors.text.muted),
                    );
                    show_field(ui)
                })
                .inner
            } else {
                show_field(ui)
            }
        };
        let out = if let Some(salt) = self.id_salt {
            ui.push_id(salt, render).inner
        } else {
            render(ui)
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

/// Dropdown select backed by [`craft_ui_widgets::pickers::Select`].
#[derive(Debug)]
pub struct CraftSelect<'a, T: Value + 'static> {
    id_salt: u64,
    label: String,
    value: &'a mut T,
    entries: Vec<Entry<T>>,
    width: Option<f32>,
    popup_width: Option<f32>,
    searchable: bool,
    unlisted_label: Option<String>,
    placeholder: Option<String>,
}

impl<'a, T: Value + 'static> CraftSelect<'a, T> {
    /// Creates a new select bound to `value` over `entries`.
    #[must_use]
    pub fn new(id_salt: impl Hash, value: &'a mut T, entries: Vec<Entry<T>>) -> Self {
        Self {
            id_salt: hash_salt(id_salt),
            label: "Select".to_owned(),
            value,
            entries,
            width: None,
            popup_width: None,
            searchable: false,
            unlisted_label: None,
            placeholder: None,
        }
    }

    /// Creates a new select bound to `value` from `(value, label)` pairs.
    #[must_use]
    pub fn pairs<S: Into<String>>(
        id_salt: impl Hash,
        value: &'a mut T,
        items: impl IntoIterator<Item = (T, S)>,
    ) -> Self {
        let entries = items
            .into_iter()
            .map(|(v, label)| Entry::new(v, label.into()))
            .collect();
        Self::new(id_salt, value, entries)
    }

    /// Sets the AccessKit accessible label for this select.
    #[must_use]
    pub fn a11y_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Constrains the maximum trigger width in logical points.
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Sets the minimum popup list width in logical points.
    #[must_use]
    pub const fn popup_width(mut self, width: f32) -> Self {
        self.popup_width = Some(width);
        self
    }

    /// Enables a live search filter field inside the dropdown popup.
    #[must_use]
    pub const fn searchable(mut self) -> Self {
        self.searchable = true;
        self
    }

    /// Sets the closed-face text shown when `value` is not present in `entries`.
    #[must_use]
    pub fn unlisted_label(mut self, text: impl Into<String>) -> Self {
        self.unlisted_label = Some(text.into());
        self
    }

    /// Sets the muted placeholder text shown when `value` is not present in `entries`.
    #[must_use]
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.placeholder = Some(text.into());
        self
    }

    /// Renders the select into `ui` via [`craft_ui_widgets::pickers::Select`].
    pub fn show(self, ui: &mut Ui) -> Response {
        let before = self.value.clone();
        let enabled = ui.is_enabled();
        let mut select =
            CraftPickerSelect::new(self.label, Bind::bound(self.value), &self.entries)
                .id(ui.make_persistent_id(self.id_salt))
                .sizing(Sizing::Content)
                .enabled(enabled);
        if self.searchable {
            select = select.searchable();
        }
        if let Some(w) = self.popup_width {
            select = select.list_width(w);
        }
        if let Some(text) = self.unlisted_label {
            select = select.unlisted_label(text);
        }
        if let Some(text) = self.placeholder {
            select = select.placeholder(text);
        }
        let out = if let Some(w) = self.width {
            let tokens = tokens_from_ctx(ui.ctx());
            let target_h = tokens
                .size
                .control_height
                .max(tokens.typography.body + 6.0)
                .max(20.0);
            ui.allocate_ui_with_layout(
                Vec2::new(w, target_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_max_width(w);
                    select.show(ui)
                },
            )
            .inner
        } else {
            select.show(ui)
        };
        let mut resp = out.response;
        if *self.value != before || !out.events.is_empty() {
            resp.mark_changed();
        }
        resp
    }
}
