//! Thin ergonomic `egui` adapters over `craft-ui-widgets` and `craft-ui-panels` components.
//!
//! Bridges `LuRaCs`'s immediate-mode `&mut T` / `egui::Response` call sites onto
//! `craft_ui_widgets::{buttons, choice, display, pickers, text}` and
//! `craft_ui_panels::sections` with zero duplicated widget logic or custom `egui` painting.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher as _};
use std::ops::RangeInclusive;

use craft_behavior::Value;
use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Entry, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::{Button as CraftButton, IconButton as CraftIconButton};
use craft_ui_widgets::pickers::Select as CraftPickerSelect;
use craft_ui_widgets::text::{NumberField as CraftNumberField, NumberFit};
use eframe::egui::emath::Numeric;
use eframe::egui::{self, Response, Ui, Vec2};

use crate::theme_egui::tokens_from_ctx;
use crate::widgets::IconId;

/// Dropdown select backed by [`craft_ui_widgets::pickers::Select`].
#[derive(Debug)]
pub struct CraftSelect<'val, T: Value + 'static> {
    entries: Vec<Entry<T>>,
    id_salt: u64,
    label: String,
    placeholder: Option<String>,
    popup_width: Option<f32>,
    searchable: bool,
    unlisted_label: Option<String>,
    value: &'val mut T,
    width: Option<f32>,
}

/// Flat icon (or icon + label) button backed by [`craft_ui_widgets::buttons::IconButton`]
/// and [`craft_ui_widgets::buttons::Button`].
#[derive(Clone, Debug)]
pub struct IconButton {
    enabled: bool,
    flags: IconButtonFlags,
    icon: IconId,
    label: Option<String>,
    tooltip: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
struct IconButtonFlags {
    accent: bool,
    active: bool,
    danger: bool,
}

/// Numeric input field backed by [`craft_ui_widgets::text::NumberField`].
#[derive(Debug)]
pub struct NumberField<'val, T: Numeric> {
    a11y_label: Option<String>,
    decimals: Option<usize>,
    fixed_decimals: Option<usize>,
    id_salt: Option<u64>,
    prefix: Option<String>,
    range: Option<RangeInclusive<f64>>,
    speed: Option<f64>,
    suffix: Option<String>,
    value: &'val mut T,
    width: Option<f32>,
}

impl<'val, T: Value + 'static> CraftSelect<'val, T> {
    /// Sets the AccessKit accessible label for this select.
    #[must_use]
    pub fn a11y_label<S: Into<String>>(mut self, label: S) -> Self {
        self.label = label.into();
        self
    }

    /// Creates a new select bound to `value` over `entries`.
    #[must_use]
    pub fn new<H: Hash>(id_salt: H, value: &'val mut T, entries: Vec<Entry<T>>) -> Self {
        Self {
            entries,
            id_salt: hash_salt(id_salt),
            label: "Select".to_owned(),
            placeholder: None,
            popup_width: None,
            searchable: false,
            unlisted_label: None,
            value,
            width: None,
        }
    }

    /// Creates a new select bound to `value` from `(value, label)` pairs.
    #[must_use]
    pub fn pairs<H: Hash, S: Into<String>, I: IntoIterator<Item = (T, S)>>(
        id_salt: H,
        value: &'val mut T,
        items: I,
    ) -> Self {
        let entries = items
            .into_iter()
            .map(|(val, label)| Entry::new(val, label.into()))
            .collect();
        Self::new(id_salt, value, entries)
    }

    /// Sets the muted placeholder text shown when `value` is not present in `entries`.
    #[must_use]
    pub fn placeholder<S: Into<String>>(mut self, text: S) -> Self {
        self.placeholder = Some(text.into());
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

    /// Renders the select into `ui` via [`craft_ui_widgets::pickers::Select`].
    pub fn show(self, ui: &mut Ui) -> Response {
        let before = self.value.clone();
        let enabled = ui.is_enabled();
        let sizing = if self.width.is_some() {
            Sizing::FillWidth
        } else {
            Sizing::Content
        };
        let mut select = CraftPickerSelect::new(self.label, Bind::bound(self.value), &self.entries)
            .id(ui.make_persistent_id(self.id_salt))
            .sizing(sizing)
            .enabled(enabled);
        if self.searchable {
            select = select.searchable();
        }
        if let Some(width) = self.popup_width {
            select = select.list_width(width);
        }
        if let Some(text) = self.unlisted_label {
            select = select.unlisted_label(text);
        }
        if let Some(text) = self.placeholder {
            select = select.placeholder(text);
        }
        let out = if let Some(width) = self.width {
            let tokens = tokens_from_ctx(ui.ctx());
            let target_h = tokens
                .size
                .control_height
                .max(tokens.typography.body + 6.0)
                .max(20.0);
            ui.allocate_ui_with_layout(
                Vec2::new(width, target_h),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_max_width(width);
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

    /// Sets the closed-face text shown when `value` is not present in `entries`.
    #[must_use]
    pub fn unlisted_label<S: Into<String>>(mut self, text: S) -> Self {
        self.unlisted_label = Some(text.into());
        self
    }

    /// Constrains the maximum trigger width in logical points.
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

impl IconButton {
    /// Styles the button with primary accent emphasis.
    #[must_use]
    pub const fn accent(mut self, accent: bool) -> Self {
        self.flags.accent = accent;
        self
    }

    /// Marks the button as toggled / active.
    #[must_use]
    pub const fn active(mut self, active: bool) -> Self {
        self.flags.active = active;
        self
    }

    /// Styles the button as a destructive / danger action.
    #[must_use]
    pub const fn danger(mut self, danger: bool) -> Self {
        self.flags.danger = danger;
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
    pub fn label<S: Into<String>>(mut self, label: S) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Creates a new icon button.
    #[must_use]
    pub const fn new(icon: IconId) -> Self {
        Self {
            enabled: true,
            flags: IconButtonFlags {
                accent: false,
                active: false,
                danger: false,
            },
            icon,
            label: None,
            tooltip: None,
        }
    }

    /// Renders the button into `ui`.
    pub fn show(self, ui: &mut Ui) -> Response {
        let mut resp = if let Some(label_text) = self.label {
            let variant = if self.flags.danger {
                Variant::look(Emphasis::Outline, Tone::Bad)
            } else if self.flags.accent {
                Variant::PRIMARY
            } else if self.flags.active {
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
                .selected(self.flags.active)
                .enabled(self.enabled);
            if self.flags.danger {
                btn = btn.variant(Variant::look(Emphasis::Ghost, Tone::Bad));
            } else if self.flags.accent {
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

    /// Keeps caller sizing hint (Craft controls size via theme density).
    #[must_use]
    pub const fn size(self, _size: f32) -> Self {
        self
    }

    /// Attaches a hover tooltip.
    #[must_use]
    pub fn tooltip<S: Into<String>>(mut self, tooltip: S) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }
}

impl<'val, T: Numeric> NumberField<'val, T> {
    /// Sets an explicit AccessKit accessible label.
    #[must_use]
    pub fn a11y_label<S: Into<String>>(mut self, label: S) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    fn build_craft_field<'cur>(
        &self,
        label: String,
        current: &'cur mut Option<f64>,
        submits: bool,
    ) -> CraftNumberField<'cur> {
        let mut field = CraftNumberField::new(label, Bind::bound(current)).fit(NumberFit::Value);
        if submits {
            field = field.submits();
        }
        if let Some(range) = self.range.clone() {
            field = field.range(range);
        }
        if let Some(speed) = self.speed
            && speed.is_finite()
            && speed > 0.0_f64
        {
            field = field.step(speed).scrub_step(speed);
        } else if T::INTEGRAL {
            field = field.step(1.0).scrub_step(1.0);
        }
        if T::INTEGRAL {
            field = field.whole_only(true).max_decimals(0);
        } else if let Some(decimals) = self.fixed_decimals.or(self.decimals) {
            field = field.max_decimals(decimals);
        }
        if let Some(unit) = self.suffix.as_deref() {
            let trimmed = unit.trim();
            if !trimmed.is_empty() {
                field = field.unit(trimmed.to_owned());
            }
        }
        field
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
    pub fn id_salt<H: Hash>(mut self, salt: H) -> Self {
        self.id_salt = Some(hash_salt(salt));
        self
    }

    /// Creates a new numeric field bound to `value`.
    #[must_use]
    pub const fn new(value: &'val mut T) -> Self {
        Self {
            a11y_label: None,
            decimals: None,
            fixed_decimals: None,
            id_salt: None,
            prefix: None,
            range: None,
            speed: None,
            suffix: None,
            value,
            width: None,
        }
    }

    /// Sets an optional inline prefix label.
    #[must_use]
    pub fn prefix<S: Into<String>>(mut self, prefix: S) -> Self {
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

    /// Renders the numeric field into `ui` via [`craft_ui_widgets::text::NumberField`].
    pub fn show(self, ui: &mut Ui) -> Response {
        self.show_inner(ui, false).0
    }

    fn show_inner(self, ui: &mut Ui, submits: bool) -> (Response, bool) {
        let raw_before = self.value.to_f64();
        let clamped_before = self.range.as_ref().map_or(raw_before, |range| {
            raw_before.clamp(*range.start(), *range.end())
        });
        let before = if T::INTEGRAL && clamped_before.is_finite() {
            clamped_before.round()
        } else {
            clamped_before
        };
        let label = self.a11y_label.clone().unwrap_or_else(|| {
            match (self.prefix.as_deref(), self.suffix.as_deref()) {
                (Some(prefix_text), Some(suffix_text)) => format!("{prefix_text}{suffix_text}"),
                (Some(prefix_text), None) => prefix_text.to_owned(),
                (None, Some(suffix_text)) => suffix_text.trim().to_owned(),
                (None, None) => "Value".to_owned(),
            }
        });
        let mut current = Some(before);
        let field = self.build_craft_field(label, &mut current, submits);

        let tokens = tokens_from_ctx(ui.ctx());
        let target_h = tokens
            .size
            .control_height
            .max(tokens.typography.body + 6.0)
            .max(20.0);
        let render = |render_ui: &mut Ui| {
            let show_field = |field_ui: &mut Ui| {
                if let Some(width) = self.width {
                    field_ui
                        .allocate_ui_with_layout(
                            Vec2::new(width, target_h),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |inner_ui| {
                                inner_ui.set_max_width(width);
                                field.show(inner_ui)
                            },
                        )
                        .inner
                } else {
                    field.show(field_ui)
                }
            };
            if let Some(prefix_text) = self.prefix {
                render_ui
                    .horizontal(|row_ui| {
                        row_ui.label(
                            egui::RichText::new(prefix_text)
                                .size(tokens.typography.small)
                                .color(tokens.colors.text.muted),
                        );
                        show_field(row_ui)
                    })
                    .inner
            } else {
                show_field(render_ui)
            }
        };
        let out = if let Some(salt) = self.id_salt {
            ui.push_id(salt, render).inner
        } else {
            render(ui)
        };

        let submitted = out.edit.submitted;
        let mut resp = out.edit.response;
        let updated = current.unwrap_or(before);
        let clamped = self
            .range
            .as_ref()
            .map_or(updated, |range| updated.clamp(*range.start(), *range.end()));
        let next = if T::INTEGRAL {
            T::from_f64(clamped.round())
        } else {
            T::from_f64(clamped)
        };
        if next != *self.value || !out.edit.events.is_empty() {
            *self.value = next;
            resp.mark_changed();
        }
        (resp, submitted)
    }

    /// Renders the numeric field with Enter-to-submit enabled, returning `(response, submitted)`.
    ///
    /// When the user presses Enter inside the field, the edit commits without triggering an
    /// enclosing dialog's default button and `submitted` is `true`.
    pub fn show_with_submit(self, ui: &mut Ui) -> (Response, bool) {
        self.show_inner(ui, true)
    }

    /// Sets the scrub/step increment.
    #[must_use]
    pub const fn speed(mut self, speed: f64) -> Self {
        self.speed = Some(speed);
        self
    }

    /// Sets an optional trailing unit suffix.
    #[must_use]
    pub fn suffix<S: Into<String>>(mut self, suffix: S) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    /// Sets an explicit width in logical points.
    #[must_use]
    pub const fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
}

fn hash_salt<H: Hash>(salt: H) -> u64 {
    let mut hasher = DefaultHasher::new();
    salt.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;

    #[test]
    fn craft_widgets_render_without_panicking() {
        #[derive(Default)]
        struct State {
            num: f64,
            sel: i32,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(Vec2::new(400.0, 240.0))
            .build_ui_state(
                |ui, state: &mut State| {
                    drop(
                        IconButton::new(IconId::Play)
                            .active(true)
                            .accent(false)
                            .danger(false)
                            .enabled(true)
                            .size(20.0)
                            .tooltip("Play")
                            .show(ui),
                    );
                    drop(
                        IconButton::new(IconId::Stop)
                            .label("Stop")
                            .danger(true)
                            .enabled(false)
                            .show(ui),
                    );
                    drop(
                        NumberField::new(&mut state.num)
                            .id_salt("num_field")
                            .a11y_label("Energy")
                            .prefix("E:")
                            .suffix("keV")
                            .range(0.0_f64..=100.0_f64)
                            .speed(0.5_f64)
                            .decimals(2)
                            .fixed_decimals(2)
                            .width(120.0)
                            .show_with_submit(ui),
                    );
                    drop(
                        CraftSelect::pairs(
                            "sel",
                            &mut state.sel,
                            [(0_i32, "Zero"), (1_i32, "One")],
                        )
                        .a11y_label("Choice")
                        .width(140.0)
                        .popup_width(160.0)
                        .searchable()
                        .unlisted_label("Other")
                        .placeholder("Pick")
                        .show(ui),
                    );
                },
                State::default(),
            );
        harness.run();
    }
}
