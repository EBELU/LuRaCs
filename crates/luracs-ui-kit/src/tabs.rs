//! Craft flat `TabStrip` with 0 px square docked corners, 2 px top accent bar,
//! vector `×` close button, and exact Craft 11-tick `GripMarks`.

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, Response, Sense, Ui, Vec2,
};
use luracs_ui_theme::{Tokens, tokens_from_ctx};

use crate::icons::{IconId, icon_rect_in, paint_icon};

/// Width of the docked side-column collapse button in logical points.
const COLLAPSE_BTN_W: f32 = 22.0;

/// Exact Craft grip-mark geometry (matching `craft-libs/crates/ui-panels/src/docking/group.rs`).
pub const GRIP_TICK_COUNT: u16 = 11;
/// Horizontal gap between adjacent grip ticks in logical points.
pub const GRIP_TICK_GAP: f32 = 1.0;
/// Height of each grip tick in logical points.
pub const GRIP_TICK_LENGTH: f32 = 5.0;
/// Width of each grip tick in logical points.
pub const GRIP_TICK_WIDTH: f32 = 1.0;
/// Width of the floating native-window toggle button in logical points.
const NATIVE_TOGGLE_BTN_W: f32 = 22.0;
/// Width of the trailing overflow menu button in logical points.
const OVERFLOW_BTN_W: f32 = 22.0;
/// Minimum readable tab width before the trailing overflow menu trigger is shown.
const OVERFLOW_MIN_TAB_W: f32 = 56.0;

/// Side of a horizontal dock workspace that a panel strip can collapse into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CollapseSide {
    /// Collapse toward the left workspace edge (`«` button).
    Left,
    /// Collapse toward the right workspace edge (`»` button).
    Right,
}

/// Craft 11-tick upright grip marks painted in `tokens.colors.line.grip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GripMarks {
    /// Fill color for each vertical grip tick.
    pub color: Color32,
}

/// Action chosen from a tab or grip-band right-click context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabContextAction {
    /// Close the single right-clicked tab.
    CloseTab(usize),
    /// Close all closeable tabs in the strip except the right-clicked tab.
    CloseOtherTabs(usize),
    /// Close all closeable tabs in the strip.
    CloseAllTabs,
    /// Tear off the single right-clicked tab into a new floating group.
    FloatTab(usize),
    /// Float the entire docked tab group.
    FloatGroup,
    /// Re-dock the entire floating tab group back into the docked tree.
    RedockGroup,
    /// Pop out the floating group into a native OS window.
    PopOutNative,
    /// Return a native OS floating window back to an in-app floating area.
    ReturnInApp,
}

/// Descriptor for a single tab in [`TabStrip`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabItem {
    /// Display title rendered in the tab button and overflow menu.
    pub title: String,
    /// Optional leading vector icon painted before `title`.
    pub icon: Option<IconId>,
    /// Whether this tab shows a close (`×`) button and responds to middle-click close.
    pub closable: bool,
}

/// Custom-painted Craft flat tab strip (`28 px` height, 0 px square docked corners).
#[derive(Clone, Debug)]
pub struct TabStrip<'a> {
    id: Id,
    tabs: &'a [TabItem],
    active: usize,
    show_grip: bool,
    interactive: bool,
    focused: bool,
    is_floating: bool,
    is_native_window: bool,
    collapse_side: Option<CollapseSide>,
    enable_context_menu: bool,
    top_corner_radius: u8,
}

/// Interaction output produced by [`TabStrip::show`].
#[derive(Debug)]
pub struct TabStripOutput {
    /// Tab index clicked to select during this frame.
    pub selected: Option<usize>,
    /// Tab index closed via `×` or middle-click during this frame.
    pub closed: Option<usize>,
    /// Action chosen from a tab or grip-band right-click context menu during this frame.
    pub context_action: Option<TabContextAction>,
    /// Tab index whose drag started during this frame.
    pub drag_started: Option<usize>,
    /// Current pointer position while dragging a tab.
    pub drag_pos: Option<Pos2>,
    /// `(tab_index, release_pos)` when a tab drag ended during this frame.
    pub drag_stopped: Option<(usize, Pos2)>,
    /// Whether a drag on the trailing grip band started during this frame.
    pub grip_drag_started: bool,
    /// Current or final pointer position while dragging the trailing grip band.
    pub grip_drag_pos: Option<Pos2>,
    /// Whether a drag on the trailing grip band ended during this frame.
    pub grip_drag_stopped: bool,
    /// Whether the trailing grip band was double-clicked.
    pub grip_double_clicked: bool,
    /// Bounding rectangle of the trailing overflow button, if shown.
    pub overflow_rect: Option<Rect>,
    /// Bounding rectangle of the floating native-window toggle button, if shown.
    pub native_toggle_rect: Option<Rect>,
    /// Whether the docked side-column collapse button was clicked during this frame.
    pub collapse_clicked: bool,
    /// Bounding rectangle of the docked side-column collapse button, if shown.
    pub collapse_rect: Option<Rect>,
    /// Bounding rectangle of the trailing grip band, if wide enough to render.
    pub grip_rect: Option<Rect>,
    /// Bounding rectangle of the entire tab strip.
    pub strip_rect: Rect,
    /// Index in `tabs` of the first rendered tab (`0` unless overflow shifted the visible window).
    pub visible_start: usize,
    /// Bounding rectangles of each rendered tab in display order.
    pub tab_rects: Vec<Rect>,
    /// Overall strip response.
    pub response: Response,
}

/// Computes the `(insert_index, insert_x)` drop slot for a tab dragged over a [`TabStrip`].
///
/// Iterates `tab_rects` and returns the first tab whose horizontal midpoint is to the right of
/// `pointer_x`, placing the insertion bar at that tab's left edge. Otherwise appends after the
/// last rendered tab.
#[must_use]
pub fn compute_tab_insert_slot(
    strip_rect: Rect,
    tab_rects: &[Rect],
    pointer_x: f32,
) -> (usize, f32) {
    for (idx, rect) in tab_rects.iter().enumerate() {
        if pointer_x < rect.center().x {
            return (idx, rect.min.x);
        }
    }
    let x = tab_rects.last().map_or(strip_rect.min.x + 4.0, |r| r.max.x);
    (tab_rects.len(), x)
}

fn draw_menu_item(ui: &mut Ui, label: &str, icon: Option<IconId>, tokens: &Tokens) -> Response {
    let height = 24.0;
    let width = ui.available_width().max(140.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    if ui.is_rect_visible(rect) {
        let cr = CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, cr, tokens.colors.state.hover);
        }
        let mut x = rect.left() + tokens.size.pad_sm;
        if let Some(ic) = icon {
            let icon_rect =
                Rect::from_center_size(Pos2::new(x + 6.5, rect.center().y), Vec2::splat(13.0));
            let ic_color = if resp.hovered() {
                tokens.colors.text.primary
            } else {
                tokens.colors.text.muted
            };
            paint_icon(ui.painter(), icon_rect, ic, ic_color);
        }
        x += 13.0 + tokens.size.gap_sm;
        let font = FontId::proportional(tokens.typography.small);
        ui.painter().text(
            Pos2::new(x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            tokens.colors.text.primary,
        );
    }
    resp
}

fn draw_overflow_tab_row(
    ui: &mut Ui,
    idx: usize,
    tab: &TabItem,
    is_active: bool,
    tokens: &Tokens,
) -> (bool, bool) {
    let height = 24.0;
    let width = ui.available_width().max(168.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

    let close_side: f32 = 16.0;
    let close_rect = if tab.closable {
        Some(Rect::from_center_size(
            Pos2::new(
                close_side.mul_add(-0.5, rect.right() - tokens.size.pad_sm),
                rect.center().y,
            ),
            Vec2::splat(close_side),
        ))
    } else {
        None
    };

    let main_right = close_rect.map_or_else(|| rect.right(), |r| r.left() - 2.0);
    let main_rect = Rect::from_min_max(
        rect.min,
        Pos2::new(main_right.max(rect.left()), rect.bottom()),
    );
    let main_resp = ui.interact(
        main_rect,
        ui.make_persistent_id(("overflow_row", idx)),
        Sense::click(),
    );
    let close_resp = close_rect.map(|r| {
        ui.interact(
            r,
            ui.make_persistent_id(("overflow_row_close", idx)),
            Sense::click(),
        )
    });

    let cr = CornerRadius::same(tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8);
    if ui.is_rect_visible(rect) {
        if main_resp.hovered() || close_resp.as_ref().is_some_and(Response::hovered) {
            ui.painter()
                .rect_filled(rect, cr, tokens.colors.state.hover);
        }
        let mut x = rect.left() + tokens.size.pad_sm;
        // Active checkmark slot (14 px).
        if is_active {
            let check_rect =
                Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(12.0));
            paint_icon(
                ui.painter(),
                check_rect,
                IconId::Check,
                tokens.colors.accent.accent,
            );
        }
        x += 12.0 + tokens.size.gap_sm;

        let fg = if is_active || main_resp.hovered() {
            tokens.colors.text.primary
        } else {
            tokens.colors.text.muted
        };

        if let Some(icon) = tab.icon {
            let icon_rect =
                Rect::from_center_size(Pos2::new(x + 6.5, rect.center().y), Vec2::splat(13.0));
            paint_icon(ui.painter(), icon_rect, icon, fg);
            x += 13.0 + tokens.size.gap_xs;
        }

        let text_clip = Rect::from_min_max(
            Pos2::new(x, rect.top()),
            Pos2::new((main_right - 4.0).max(x), rect.bottom()),
        );
        if text_clip.width() > 2.0 {
            let font = FontId::proportional(tokens.typography.small);
            ui.painter().with_clip_rect(text_clip).text(
                Pos2::new(x, rect.center().y),
                Align2::LEFT_CENTER,
                &tab.title,
                font,
                fg,
            );
        }

        if let (Some(c_rect), Some(c_resp)) = (close_rect, close_resp.as_ref()) {
            if c_resp.hovered() {
                ui.painter().rect_filled(
                    c_rect,
                    CornerRadius::same(3),
                    tokens.colors.state.pressed,
                );
            }
            let c_color = if c_resp.hovered() {
                tokens.colors.text.primary
            } else {
                tokens.colors.text.muted
            };
            paint_icon(
                ui.painter(),
                icon_rect_in(c_rect, 10.0),
                IconId::Close,
                c_color,
            );
        }
    }

    let row_closed = close_resp.is_some_and(|r| r.clicked());
    let row_clicked = !row_closed && main_resp.clicked();
    (row_clicked, row_closed)
}

/// Paints a crisp `2.0 px` vertical accent insertion bar with `6.0 × 2.0 px` horizontal end-caps
/// at `insert_x` inside `strip_rect`, clamped and clipped to `strip_rect`.
pub fn paint_tab_insert_bar(
    painter: &egui::Painter,
    strip_rect: Rect,
    insert_x: f32,
    tokens: &Tokens,
) {
    if strip_rect.width() < 2.0 || strip_rect.height() < 2.0 {
        return;
    }
    let color = tokens.colors.accent.accent;
    let clamped_x = insert_x.clamp(strip_rect.min.x + 1.0, strip_rect.max.x - 1.0);
    let top_y = (strip_rect.min.y + 3.0).clamp(strip_rect.min.y, strip_rect.max.y);
    let bottom_y = (strip_rect.max.y - 3.0)
        .max(top_y + 2.0)
        .clamp(strip_rect.min.y, strip_rect.max.y);

    let clipped = painter.with_clip_rect(strip_rect);

    // 2 px vertical stem.
    let stem = Rect::from_min_max(
        Pos2::new(clamped_x - 1.0, top_y),
        Pos2::new(clamped_x + 1.0, bottom_y),
    );
    clipped.rect_filled(stem, CornerRadius::ZERO, color);

    // Subtle 6 × 2 px horizontal end-caps at top and bottom (clipped to strip_rect).
    let top_cap = Rect::from_min_size(Pos2::new(clamped_x - 3.0, top_y), Vec2::new(6.0, 2.0));
    let bottom_cap = Rect::from_min_size(
        Pos2::new(clamped_x - 3.0, bottom_y - 2.0),
        Vec2::new(6.0, 2.0),
    );
    clipped.rect_filled(top_cap, CornerRadius::ZERO, color);
    clipped.rect_filled(bottom_cap, CornerRadius::ZERO, color);
}

impl GripMarks {
    /// Constructs grip marks with `color`.
    #[must_use]
    pub const fn new(color: Color32) -> Self {
        Self { color }
    }

    /// Paints the centered 11-tick row inside `strip`.
    pub fn paint_in(self, painter: &egui::Painter, strip: Rect) {
        let count = f32::from(GRIP_TICK_COUNT);
        let total_w = count.mul_add(GRIP_TICK_WIDTH, (count - 1.0) * GRIP_TICK_GAP);
        if strip.width() < total_w + 4.0 {
            return;
        }
        let center = strip.center();
        let start_x = total_w.mul_add(-0.5, center.x);
        let top_y = GRIP_TICK_LENGTH.mul_add(-0.5, center.y);
        let step = GRIP_TICK_WIDTH + GRIP_TICK_GAP;

        for idx in 0..GRIP_TICK_COUNT {
            let x = f32::from(idx).mul_add(step, start_x);
            let tick = Rect::from_min_size(
                Pos2::new(x, top_y),
                Vec2::new(GRIP_TICK_WIDTH, GRIP_TICK_LENGTH),
            );
            painter.rect_filled(tick, CornerRadius::ZERO, self.color);
        }
    }
}

impl TabItem {
    /// Sets whether this tab displays a close button.
    #[must_use]
    pub const fn closable(mut self, closable: bool) -> Self {
        self.closable = closable;
        self
    }

    /// Attaches an optional leading vector icon.
    #[must_use]
    pub const fn icon(mut self, icon: Option<IconId>) -> Self {
        self.icon = icon;
        self
    }

    /// Creates a closable tab item without an icon.
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            icon: None,
            closable: true,
        }
    }
}

impl<'a> TabStrip<'a> {
    /// Resolves the 2 px top indicator color for the active tab based on focus state.
    ///
    /// Focused strips use the bright Craft accent; unfocused strips use `line.button_edge`
    /// so the active leaf stays legible across all dark and light Craft themes while remaining
    /// clearly distinct from the focused accent.
    #[must_use]
    pub const fn active_accent_color(tokens: &Tokens, focused: bool) -> Color32 {
        if focused {
            tokens.colors.accent.accent
        } else {
            tokens.colors.line.button_edge
        }
    }

    /// Configures a compact `«`/`»` collapse button at the trailing edge of a docked side-column strip.
    #[must_use]
    pub const fn collapse_side(mut self, side: Option<CollapseSide>) -> Self {
        self.collapse_side = side;
        self
    }

    /// Enables or disables right-click context menus on tabs and the trailing grip band.
    #[must_use]
    pub const fn context_menu(mut self, enable: bool) -> Self {
        self.enable_context_menu = enable;
        self
    }

    /// Marks whether this strip belongs to a floating group (controls context-menu labels).
    #[must_use]
    pub const fn floating(mut self, is_floating: bool) -> Self {
        self.is_floating = is_floating;
        self
    }

    /// Highlights the strip as the currently focused dock leaf.
    #[must_use]
    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Resolves the effective strip height in logical points for the active typography scale.
    #[must_use]
    pub const fn height_for_tokens(tokens: &luracs_ui_theme::Tokens) -> f32 {
        let scaled = tokens.typography.body + 12.0;
        if tokens.size.tab_height > scaled {
            tokens.size.tab_height
        } else {
            scaled
        }
    }

    /// Enables or disables pointer interactions (e.g. when a modal is open).
    #[must_use]
    pub const fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Marks whether this floating strip is hosted in a native OS window.
    #[must_use]
    pub const fn native_window(mut self, is_native: bool) -> Self {
        self.is_native_window = is_native;
        self
    }

    /// Creates a new [`TabStrip`] for `tabs` with `active` index highlighted.
    #[must_use]
    pub fn new(
        id_salt: impl std::hash::Hash + std::fmt::Debug,
        tabs: &'a [TabItem],
        active: usize,
    ) -> Self {
        Self {
            id: Id::unique(id_salt),
            tabs,
            active,
            show_grip: true,
            interactive: true,
            focused: false,
            is_floating: false,
            is_native_window: false,
            collapse_side: None,
            enable_context_menu: false,
            top_corner_radius: 0,
        }
    }

    /// Renders the tab strip into `ui`.
    pub fn show(self, ui: &mut Ui) -> TabStripOutput {
        let tokens = tokens_from_ctx(ui.ctx());
        let height = Self::height_for_tokens(&tokens);
        let width = ui.available_width().max(1.0);
        let (strip_rect, mut strip_resp) =
            ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());

        let strip_cr = CornerRadius {
            nw: self.top_corner_radius,
            ne: self.top_corner_radius,
            sw: 0,
            se: 0,
        };

        if ui.is_rect_visible(strip_rect) {
            // Flat chrome strip background (0 px square docked, rounded top corners when floating).
            ui.painter()
                .rect_filled(strip_rect, strip_cr, tokens.colors.surface.chrome);
            // Bottom hairline separating strip from body (overdrawn by active tab).
            let bottom_line = Rect::from_min_max(
                Pos2::new(strip_rect.left(), strip_rect.bottom() - 1.0),
                strip_rect.max,
            );
            ui.painter()
                .rect_filled(bottom_line, CornerRadius::ZERO, tokens.colors.line.divider);
        }

        let font = FontId::proportional(tokens.typography.small);
        let pad_x = tokens.size.pad_md;
        let icon_side = 13.0;
        let close_side = 14.0;
        let gap = tokens.size.gap_xs;

        let mut selected = None;
        let mut closed = None;
        let mut context_action = None;
        let mut drag_started = None;
        let mut drag_pos = None;
        let mut drag_stopped = None;

        // INVARIANT: Reserve space for trailing controls (collapse, native toggle, overflow, grip)
        // before sizing tabs so narrow multi-tab strips never starve the grip handle below 8 pt.
        let show_collapse_btn = self.collapse_side.is_some()
            && !self.is_floating
            && strip_rect.width() > COLLAPSE_BTN_W + 40.0;
        let collapse_reserve = if show_collapse_btn {
            COLLAPSE_BTN_W
        } else {
            0.0
        };
        let grip_reserve = if self.show_grip && (strip_rect.width() - collapse_reserve) > 48.0 {
            36.0
        } else {
            0.0
        };
        let show_native_toggle =
            self.is_floating && (strip_rect.width() - grip_reserve) > NATIVE_TOGGLE_BTN_W + 24.0;
        let native_toggle_reserve = if show_native_toggle {
            NATIVE_TOGGLE_BTN_W
        } else {
            0.0
        };
        let raw_avail_for_tabs =
            (strip_rect.width() - grip_reserve - native_toggle_reserve - collapse_reserve)
                .max(40.0);
        let has_overflow = self.tabs.len() > 1
            && (self.tabs.len() as f32) * OVERFLOW_MIN_TAB_W > raw_avail_for_tabs
            && (strip_rect.width() - grip_reserve - native_toggle_reserve - collapse_reserve)
                > OVERFLOW_BTN_W + 24.0;
        let overflow_reserve = if has_overflow { OVERFLOW_BTN_W } else { 0.0 };
        let avail_for_tabs = (strip_rect.width()
            - grip_reserve
            - native_toggle_reserve
            - overflow_reserve
            - collapse_reserve)
            .max(24.0);
        let tabs_right_limit = (strip_rect.right()
            - grip_reserve
            - native_toggle_reserve
            - overflow_reserve
            - collapse_reserve)
            .max(strip_rect.left());
        let ideal_widths: Vec<f32> = self
            .tabs
            .iter()
            .map(|tab| {
                let text_w = ui
                    .painter()
                    .layout_no_wrap(tab.title.clone(), font.clone(), tokens.colors.text.primary)
                    .size()
                    .x;
                let icon_w = if tab.icon.is_some() {
                    icon_side + gap
                } else {
                    0.0
                };
                let close_w = if tab.closable { close_side + gap } else { 0.0 };
                (2.0f32.mul_add(pad_x, text_w) + icon_w + close_w).clamp(64.0, 220.0)
            })
            .collect();

        // INVARIANT: When overflowing, shift `visible_range` so `clamped_active` is always
        // rendered inside the visible window.
        let clamped_active = self.active.min(self.tabs.len().saturating_sub(1));
        let visible_range = if has_overflow {
            let max_visible = ((avail_for_tabs / OVERFLOW_MIN_TAB_W).floor() as usize)
                .max(1)
                .min(self.tabs.len());
            if clamped_active < max_visible {
                0..max_visible
            } else {
                let start = clamped_active + 1 - max_visible;
                start..(clamped_active + 1)
            }
        } else {
            0..self.tabs.len()
        };
        let visible_start = visible_range.start;

        let visible_count = visible_range.len();
        let mut tab_widths = Vec::with_capacity(visible_count);
        if visible_count > 0 {
            let equal_share = avail_for_tabs / (visible_count as f32);
            let min_w = if has_overflow {
                equal_share.min(OVERFLOW_MIN_TAB_W)
            } else {
                equal_share.clamp(20.0, 40.0).min(equal_share)
            };
            let sum_ideal: f32 = visible_range.clone().map(|i| ideal_widths[i]).sum();
            if sum_ideal <= avail_for_tabs {
                for i in visible_range.clone() {
                    tab_widths.push(ideal_widths[i]);
                }
            } else {
                let base_total = min_w * (visible_count as f32);
                let surplus = (avail_for_tabs - base_total).max(0.0);
                let excess_sum: f32 = visible_range
                    .clone()
                    .map(|i| (ideal_widths[i] - min_w).max(0.0))
                    .sum();
                for i in visible_range.clone() {
                    let extra = if excess_sum > 0.0 {
                        surplus * ((ideal_widths[i] - min_w).max(0.0) / excess_sum)
                    } else {
                        0.0
                    };
                    tab_widths.push(min_w + extra);
                }
            }
        }

        let sense = if self.interactive {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };

        let base_id = ui.make_persistent_id(self.id);
        let mut tab_rects = Vec::with_capacity(visible_count);
        let mut x = strip_rect.left();
        for (display_idx, idx) in visible_range.enumerate() {
            let tab = &self.tabs[idx];
            let remaining = tabs_right_limit - x;
            if remaining <= 2.0 {
                break;
            }
            let tab_w = tab_widths[display_idx].min(remaining);
            if tab_w <= 2.0 {
                break;
            }
            let tab_rect =
                Rect::from_min_size(Pos2::new(x, strip_rect.top()), Vec2::new(tab_w, height));
            tab_rects.push(tab_rect);
            x += tab_w;

            let is_active = idx == clamped_active;
            let close_rect = if tab.closable && tab_w >= 48.0 {
                Some(Rect::from_center_size(
                    Pos2::new(
                        close_side.mul_add(-0.5, tab_rect.right() - pad_x) + 2.0,
                        tab_rect.center().y,
                    ),
                    Vec2::splat(close_side),
                ))
            } else {
                None
            };

            let tab_resp = ui.interact(tab_rect, base_id.with(("tab", idx)), sense);
            tab_resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Tab,
                    ui.is_enabled() && self.interactive,
                    is_active,
                    &tab.title,
                )
            });
            let close_resp = close_rect.map(|r| {
                let csense = if self.interactive {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let resp = ui.interact(r, base_id.with(("tab_close", idx)), csense);
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        ui.is_enabled() && self.interactive,
                        format!("Close {}", tab.title),
                    )
                });
                resp
            });

            let close_clicked = close_resp.as_ref().is_some_and(Response::clicked);
            let middle_clicked = self.interactive && tab.closable && tab_resp.middle_clicked();

            if close_clicked || middle_clicked {
                closed = Some(idx);
            } else if self.interactive && tab_resp.clicked() {
                selected = Some(idx);
            }

            if self.interactive {
                if tab_resp.drag_started() {
                    drag_started = Some(idx);
                }
                if tab_resp.dragged() {
                    drag_pos = tab_resp.interact_pointer_pos();
                }
                if tab_resp.drag_stopped() {
                    let pos = tab_resp
                        .interact_pointer_pos()
                        .or_else(|| ui.ctx().pointer_latest_pos())
                        .unwrap_or_else(|| tab_rect.center());
                    drag_stopped = Some((idx, pos));
                }

                if self.enable_context_menu {
                    let can_close_this = tab.closable;
                    let can_close_others = self.tabs.len() > 1
                        && self
                            .tabs
                            .iter()
                            .enumerate()
                            .any(|(i, t)| i != idx && t.closable);
                    let show_float_tab = !self.is_floating && self.tabs.len() > 1;
                    let show_float_group = !self.is_floating;
                    let show_redock_group = self.is_floating;

                    let ctx_resp = close_resp
                        .as_ref()
                        .map_or_else(|| tab_resp.clone(), |c| tab_resp.clone().union(c.clone()));
                    egui::Popup::context_menu(&ctx_resp)
                        .id(base_id.with(("tab_ctx_menu", idx)))
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_min_width(156.0);
                            ui.spacing_mut().item_spacing.y = 2.0;

                            if can_close_this
                                && draw_menu_item(ui, "Close", Some(IconId::Close), &tokens)
                                    .clicked()
                            {
                                context_action = Some(TabContextAction::CloseTab(idx));
                                ui.close();
                            }
                            if can_close_others
                                && draw_menu_item(ui, "Close Other Tabs", None, &tokens).clicked()
                            {
                                context_action = Some(TabContextAction::CloseOtherTabs(idx));
                                ui.close();
                            }
                            if (can_close_this || can_close_others)
                                && (show_float_tab || show_float_group || show_redock_group)
                            {
                                crate::widgets::Divider::horizontal().show(ui);
                            }
                            if show_float_tab
                                && draw_menu_item(ui, "Float Tab", Some(IconId::Float), &tokens)
                                    .clicked()
                            {
                                context_action = Some(TabContextAction::FloatTab(idx));
                                ui.close();
                            }
                            if show_float_group
                                && draw_menu_item(ui, "Float Group", Some(IconId::Float), &tokens)
                                    .clicked()
                            {
                                context_action = Some(TabContextAction::FloatGroup);
                                ui.close();
                            }
                            if show_redock_group {
                                if draw_menu_item(
                                    ui,
                                    "Re-dock Group",
                                    Some(IconId::Layers),
                                    &tokens,
                                )
                                .clicked()
                                {
                                    context_action = Some(TabContextAction::RedockGroup);
                                    ui.close();
                                }
                                let (native_label, native_icon, native_act) =
                                    if self.is_native_window {
                                        (
                                            "Return to In-App Window",
                                            IconId::ArrowDownLeft,
                                            TabContextAction::ReturnInApp,
                                        )
                                    } else {
                                        (
                                            "Pop Out to OS Window",
                                            IconId::ExternalLink,
                                            TabContextAction::PopOutNative,
                                        )
                                    };
                                if draw_menu_item(ui, native_label, Some(native_icon), &tokens)
                                    .clicked()
                                {
                                    context_action = Some(native_act);
                                    ui.close();
                                }
                            }
                        });
                }
            }

            let hovered = tab_resp.hovered() || close_resp.as_ref().is_some_and(Response::hovered);

            if ui.is_rect_visible(tab_rect) {
                let tab_cr = if display_idx == 0 && self.top_corner_radius > 0 {
                    CornerRadius {
                        nw: self.top_corner_radius,
                        ne: 0,
                        sw: 0,
                        se: 0,
                    }
                } else {
                    CornerRadius::ZERO
                };
                if is_active {
                    // Active tab seamlessly merges into panel body.
                    ui.painter()
                        .rect_filled(tab_rect, tab_cr, tokens.colors.surface.panel);
                    // Crisp 2 px top accent bar (bright accent when focused, muted border when unfocused).
                    let accent_bar = Rect::from_min_max(
                        tab_rect.min,
                        Pos2::new(tab_rect.right(), tab_rect.top() + 2.0),
                    );
                    let accent_color = Self::active_accent_color(&tokens, self.focused);
                    ui.painter().rect_filled(accent_bar, tab_cr, accent_color);
                } else if hovered && self.interactive {
                    let hover_rect = Rect::from_min_max(
                        tab_rect.min,
                        Pos2::new(tab_rect.right(), tab_rect.bottom() - 1.0),
                    );
                    ui.painter()
                        .rect_filled(hover_rect, tab_cr, tokens.colors.state.hover);
                }

                // Right hairline separator between tabs.
                let sep = Rect::from_min_max(
                    Pos2::new(tab_rect.right() - 1.0, tab_rect.top() + 4.0),
                    Pos2::new(tab_rect.right(), tab_rect.bottom() - 4.0),
                );
                ui.painter()
                    .rect_filled(sep, CornerRadius::ZERO, tokens.colors.line.divider);

                let fg = if is_active || hovered {
                    tokens.colors.text.primary
                } else {
                    tokens.colors.text.muted
                };

                let mut content_x = tab_rect.left() + pad_x;
                if let Some(icon) = tab.icon {
                    let icon_rect = Rect::from_center_size(
                        Pos2::new(icon_side.mul_add(0.5, content_x), tab_rect.center().y),
                        Vec2::splat(icon_side),
                    );
                    paint_icon(ui.painter(), icon_rect, icon, fg);
                    content_x += icon_side + gap;
                }

                let text_right =
                    close_rect.map_or_else(|| tab_rect.right() - pad_x, |r| r.left() - gap);
                let text_clip = Rect::from_min_max(
                    Pos2::new(content_x, tab_rect.top()),
                    Pos2::new(text_right.max(content_x), tab_rect.bottom()),
                );
                if text_clip.width() > 2.0 {
                    ui.painter().with_clip_rect(text_clip).text(
                        Pos2::new(content_x, tab_rect.center().y),
                        Align2::LEFT_CENTER,
                        &tab.title,
                        font.clone(),
                        fg,
                    );
                }

                if let (Some(c_rect), Some(c_resp)) = (close_rect, close_resp.as_ref()) {
                    let show_close = is_active || hovered;
                    if show_close {
                        let c_hovered = self.interactive && c_resp.hovered();
                        if c_hovered {
                            ui.painter().rect_filled(
                                c_rect,
                                CornerRadius::same(3),
                                tokens.colors.state.hover,
                            );
                        }
                        let c_color = if c_hovered {
                            tokens.colors.text.primary
                        } else {
                            tokens.colors.text.muted
                        };
                        paint_icon(
                            ui.painter(),
                            icon_rect_in(c_rect, 10.0),
                            IconId::Close,
                            c_color,
                        );
                    }
                }
            }

            strip_resp = strip_resp.union(tab_resp);
            if let Some(c_resp) = close_resp {
                strip_resp = strip_resp.union(c_resp);
            }
        }

        // Compact trailing overflow button (placed immediately before the trailing grip band).
        let mut overflow_rect_out = None;
        if has_overflow {
            let btn_rect = Rect::from_min_size(
                Pos2::new(x, strip_rect.top()),
                Vec2::new(OVERFLOW_BTN_W, height),
            );
            overflow_rect_out = Some(btn_rect);
            x += OVERFLOW_BTN_W;

            let btn_sense = if self.interactive {
                Sense::click()
            } else {
                Sense::hover()
            };
            let overflow_resp = ui.interact(btn_rect, base_id.with("overflow_btn"), btn_sense);
            overflow_resp.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled() && self.interactive,
                    "More tabs",
                )
            });
            let popup_id = base_id.with("overflow_menu");
            let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);

            if ui.is_rect_visible(btn_rect) {
                if self.interactive && (overflow_resp.hovered() || is_open) {
                    let hover_rect = Rect::from_min_max(
                        btn_rect.min,
                        Pos2::new(btn_rect.right(), btn_rect.bottom() - 1.0),
                    );
                    ui.painter().rect_filled(
                        hover_rect,
                        CornerRadius::ZERO,
                        tokens.colors.state.hover,
                    );
                }
                let sep = Rect::from_min_max(
                    Pos2::new(btn_rect.right() - 1.0, btn_rect.top() + 4.0),
                    Pos2::new(btn_rect.right(), btn_rect.bottom() - 4.0),
                );
                ui.painter()
                    .rect_filled(sep, CornerRadius::ZERO, tokens.colors.line.divider);
                let icon_color = if self.interactive && (overflow_resp.hovered() || is_open) {
                    tokens.colors.text.primary
                } else {
                    tokens.colors.text.muted
                };
                paint_icon(
                    ui.painter(),
                    icon_rect_in(btn_rect, 12.0),
                    IconId::ChevronDown,
                    icon_color,
                );
            }

            if self.interactive {
                egui::Popup::menu(&overflow_resp)
                    .id(popup_id)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .align(egui::RectAlign::BOTTOM_END)
                    .show(|ui| {
                        ui.set_min_width(180.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for (idx, tab) in self.tabs.iter().enumerate() {
                            let is_active = idx == clamped_active;
                            let (row_clicked, row_closed) =
                                draw_overflow_tab_row(ui, idx, tab, is_active, &tokens);
                            if row_closed {
                                closed = Some(idx);
                                ui.close();
                            } else if row_clicked {
                                selected = Some(idx);
                                ui.close();
                            }
                        }
                    });
            }

            strip_resp = strip_resp.union(overflow_resp);
        }

        // Compact native-window toggle button for floating strips (right before GripMarks).
        let mut native_toggle_rect_out = None;
        if show_native_toggle {
            let btn_rect = Rect::from_min_size(
                Pos2::new(x, strip_rect.top()),
                Vec2::new(NATIVE_TOGGLE_BTN_W, height),
            );
            native_toggle_rect_out = Some(btn_rect);
            x += NATIVE_TOGGLE_BTN_W;

            let (tooltip, icon, action) = if self.is_native_window {
                (
                    "Return to in-app window",
                    IconId::ArrowDownLeft,
                    TabContextAction::ReturnInApp,
                )
            } else {
                (
                    "Pop out to OS window",
                    IconId::ExternalLink,
                    TabContextAction::PopOutNative,
                )
            };

            let btn_sense = if self.interactive {
                Sense::click()
            } else {
                Sense::hover()
            };
            let mut toggle_resp =
                ui.interact(btn_rect, base_id.with("native_toggle_btn"), btn_sense);
            if self.interactive {
                toggle_resp = toggle_resp.on_hover_text(tooltip);
            }
            toggle_resp.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled() && self.interactive,
                    tooltip,
                )
            });

            if self.interactive && toggle_resp.clicked() {
                context_action = Some(action);
            }

            if ui.is_rect_visible(btn_rect) {
                if self.interactive && toggle_resp.hovered() {
                    let hover_rect = Rect::from_min_max(
                        btn_rect.min,
                        Pos2::new(btn_rect.right(), btn_rect.bottom() - 1.0),
                    );
                    ui.painter().rect_filled(
                        hover_rect,
                        CornerRadius::ZERO,
                        tokens.colors.state.hover,
                    );
                }
                if self.interactive && toggle_resp.has_focus() {
                    ui.painter().rect_stroke(
                        btn_rect.shrink(1.0),
                        CornerRadius::same(2),
                        egui::Stroke::new(1.5, tokens.colors.accent.accent),
                        egui::StrokeKind::Inside,
                    );
                }
                let sep = Rect::from_min_max(
                    Pos2::new(btn_rect.right() - 1.0, btn_rect.top() + 4.0),
                    Pos2::new(btn_rect.right(), btn_rect.bottom() - 4.0),
                );
                ui.painter()
                    .rect_filled(sep, CornerRadius::ZERO, tokens.colors.line.divider);
                let icon_color = if !self.interactive {
                    tokens.colors.text.disabled
                } else if toggle_resp.hovered() {
                    tokens.colors.text.primary
                } else {
                    tokens.colors.text.muted
                };
                paint_icon(ui.painter(), icon_rect_in(btn_rect, 12.0), icon, icon_color);
            }

            strip_resp = strip_resp.union(toggle_resp);
        }

        // Compact docked side-column collapse button (`«`/`»`, right before GripMarks).
        let mut collapse_clicked = false;
        let mut collapse_rect_out = None;
        if let Some(side) = self.collapse_side
            && show_collapse_btn
        {
            let btn_rect = Rect::from_min_size(
                Pos2::new(x, strip_rect.top()),
                Vec2::new(COLLAPSE_BTN_W, height),
            );
            collapse_rect_out = Some(btn_rect);
            x += COLLAPSE_BTN_W;

            let (tooltip, icon) = match side {
                CollapseSide::Left => ("Collapse left panel", IconId::ChevronsLeft),
                CollapseSide::Right => ("Collapse right panel", IconId::ChevronsRight),
            };
            let btn_sense = if self.interactive {
                Sense::click()
            } else {
                Sense::hover()
            };
            let mut col_resp = ui.interact(btn_rect, base_id.with("collapse_side_btn"), btn_sense);
            if self.interactive {
                col_resp = col_resp.on_hover_text(tooltip);
            }
            col_resp.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    ui.is_enabled() && self.interactive,
                    tooltip,
                )
            });

            if self.interactive && col_resp.clicked() {
                collapse_clicked = true;
            }

            if ui.is_rect_visible(btn_rect) {
                if self.interactive && col_resp.hovered() {
                    let hover_rect = Rect::from_min_max(
                        btn_rect.min,
                        Pos2::new(btn_rect.right(), btn_rect.bottom() - 1.0),
                    );
                    ui.painter().rect_filled(
                        hover_rect,
                        CornerRadius::ZERO,
                        tokens.colors.state.hover,
                    );
                }
                if self.interactive && col_resp.has_focus() {
                    ui.painter().rect_stroke(
                        btn_rect.shrink(1.0),
                        CornerRadius::same(2),
                        egui::Stroke::new(1.5, tokens.colors.accent.accent),
                        egui::StrokeKind::Inside,
                    );
                }
                let sep = Rect::from_min_max(
                    Pos2::new(btn_rect.right() - 1.0, btn_rect.top() + 4.0),
                    Pos2::new(btn_rect.right(), btn_rect.bottom() - 4.0),
                );
                ui.painter()
                    .rect_filled(sep, CornerRadius::ZERO, tokens.colors.line.divider);
                let icon_color = if !self.interactive {
                    tokens.colors.text.disabled
                } else if col_resp.hovered() {
                    tokens.colors.text.primary
                } else {
                    tokens.colors.text.muted
                };
                paint_icon(ui.painter(), icon_rect_in(btn_rect, 12.0), icon, icon_color);
            }

            strip_resp = strip_resp.union(col_resp);
        }

        // Trailing grip band with Craft 11-tick GripMarks (gated on `self.show_grip`).
        let mut grip_drag_started = false;
        let mut grip_drag_pos = None;
        let mut grip_drag_stopped = false;
        let mut grip_double_clicked = false;
        let mut grip_rect_out = None;
        let grip_rect = Rect::from_min_max(Pos2::new(x, strip_rect.top()), strip_rect.max);
        if self.show_grip && grip_rect.width() > 8.0 {
            grip_rect_out = Some(grip_rect);
            let grip_sense = if self.interactive {
                Sense::click_and_drag()
            } else {
                Sense::hover()
            };
            let grip_resp = ui.interact(grip_rect, base_id.with("grip_band"), grip_sense);
            if self.interactive {
                if !self.is_native_window {
                    if grip_resp.dragged() {
                        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    } else if grip_resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::Grab);
                    }
                }
                if grip_resp.double_clicked() {
                    grip_double_clicked = true;
                }
                if grip_resp.drag_started() {
                    grip_drag_started = true;
                    grip_drag_pos = grip_resp
                        .interact_pointer_pos()
                        .or_else(|| ui.ctx().pointer_latest_pos());
                }
                if grip_resp.dragged() {
                    grip_drag_pos = grip_resp
                        .interact_pointer_pos()
                        .or_else(|| ui.ctx().pointer_latest_pos())
                        .or(grip_drag_pos);
                }
                if grip_resp.drag_stopped() {
                    grip_drag_stopped = true;
                    grip_drag_pos = grip_resp
                        .interact_pointer_pos()
                        .or_else(|| ui.ctx().pointer_latest_pos())
                        .or(grip_drag_pos);
                }

                if self.enable_context_menu {
                    let any_closable = self.tabs.iter().any(|t| t.closable);
                    egui::Popup::context_menu(&grip_resp)
                        .id(base_id.with("grip_ctx_menu"))
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_min_width(156.0);
                            ui.spacing_mut().item_spacing.y = 2.0;

                            if !self.is_floating {
                                if draw_menu_item(ui, "Float Group", Some(IconId::Float), &tokens)
                                    .clicked()
                                {
                                    context_action = Some(TabContextAction::FloatGroup);
                                    ui.close();
                                }
                            } else {
                                if draw_menu_item(
                                    ui,
                                    "Re-dock Group",
                                    Some(IconId::Layers),
                                    &tokens,
                                )
                                .clicked()
                                {
                                    context_action = Some(TabContextAction::RedockGroup);
                                    ui.close();
                                }
                                let (native_label, native_icon, native_act) =
                                    if self.is_native_window {
                                        (
                                            "Return to In-App Window",
                                            IconId::ArrowDownLeft,
                                            TabContextAction::ReturnInApp,
                                        )
                                    } else {
                                        (
                                            "Pop Out to OS Window",
                                            IconId::ExternalLink,
                                            TabContextAction::PopOutNative,
                                        )
                                    };
                                if draw_menu_item(ui, native_label, Some(native_icon), &tokens)
                                    .clicked()
                                {
                                    context_action = Some(native_act);
                                    ui.close();
                                }
                            }

                            if any_closable {
                                crate::widgets::Divider::horizontal().show(ui);
                                if draw_menu_item(
                                    ui,
                                    "Close All Tabs",
                                    Some(IconId::Close),
                                    &tokens,
                                )
                                .clicked()
                                {
                                    context_action = Some(TabContextAction::CloseAllTabs);
                                    ui.close();
                                }
                            }
                        });
                }
            }
            if ui.is_rect_visible(grip_rect) {
                let grip_color = if self.interactive && grip_resp.dragged() {
                    tokens.colors.text.primary
                } else if self.interactive && grip_resp.hovered() {
                    tokens.colors.text.muted
                } else {
                    tokens.colors.line.grip
                };
                GripMarks::new(grip_color).paint_in(ui.painter(), grip_rect);
            }
            strip_resp = strip_resp.union(grip_resp);
        }

        TabStripOutput {
            selected,
            closed,
            context_action,
            drag_started,
            drag_pos,
            drag_stopped,
            grip_drag_started,
            grip_drag_pos,
            grip_drag_stopped,
            grip_double_clicked,
            overflow_rect: overflow_rect_out,
            native_toggle_rect: native_toggle_rect_out,
            collapse_clicked,
            collapse_rect: collapse_rect_out,
            grip_rect: grip_rect_out,
            strip_rect,
            visible_start,
            tab_rects,
            response: strip_resp,
        }
    }

    /// Shows or hides the trailing 11-tick [`GripMarks`] (default `true`).
    #[must_use]
    pub const fn show_grip(mut self, show: bool) -> Self {
        self.show_grip = show;
        self
    }

    /// Sets the top-left and top-right corner radius in logical points (default `0` for square
    /// docked strips).
    #[must_use]
    pub const fn top_corner_radius(mut self, radius: u8) -> Self {
        self.top_corner_radius = radius;
        self
    }
}
