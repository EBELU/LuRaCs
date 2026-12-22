//! Reusable Qt-style clickable column sorting state and header widget for `egui::Grid` tables.

use std::cmp::Ordering;

use eframe::egui;

/// Sort direction for a table column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortDir {
    /// Smallest / earliest values first.
    #[default]
    Asc,
    /// Largest / latest values first.
    Desc,
}

/// Active sort column and direction for a table with column key type `C`.
///
/// # Examples
///
/// ```
/// use luracs_egui_kit::widgets::table_sort::{SortDir, SortState, cmp_str_ci};
///
/// #[derive(Clone, Copy, PartialEq, Eq)]
/// enum Col { Name, Energy }
///
/// let mut sort = SortState::new(Col::Name, SortDir::Asc);
/// let mut rows = ["ROI_10", "ROI_2", "ROI_1"];
/// rows.sort_by(|a, b| cmp_str_ci(a, b, sort.dir));
/// assert_eq!(rows, ["ROI_1", "ROI_2", "ROI_10"]);
///
/// sort.toggle(Col::Name);
/// assert_eq!(sort.dir, SortDir::Desc);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortState<C> {
    /// Currently active sort column key.
    pub column: C,
    /// Current sort direction for `column`.
    pub dir: SortDir,
}

impl SortDir {
    /// Applies this direction to a natural (ascending) [`Ordering`].
    #[must_use]
    pub const fn apply(self, ord: Ordering) -> Ordering {
        match self {
            Self::Asc => ord,
            Self::Desc => ord.reverse(),
        }
    }

    /// Returns the visual arrow indicator suffix for the active sort column header.
    #[must_use]
    pub const fn arrow(self) -> &'static str {
        match self {
            Self::Asc => " ↑",
            Self::Desc => " ↓",
        }
    }

    /// Flips between ascending and descending.
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

impl<C: Copy + PartialEq> SortState<C> {
    /// Renders a clickable, frameless bold column header cell with a fixed `8×10px`
    /// arrow slot reserved even when inactive (eliminating column width jitter),
    /// painting a vector up/down arrow beside the active sort column.
    ///
    /// Returns `true` if the user clicked the header (updating `self`).
    pub fn header(&mut self, ui: &mut egui::Ui, column: C, label: &str) -> bool {
        let is_active = self.column == column;
        let clicked = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let resp = ui
                    .add(
                        egui::Label::new(egui::RichText::new(label).strong())
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
                });
                let (rect, arrow_resp) =
                    ui.allocate_exact_size(egui::vec2(8.0, 10.0), egui::Sense::click());
                if is_active {
                    let center = rect.center();
                    let dx = 3.5;
                    let dy = 2.5;
                    let pts = match self.dir {
                        SortDir::Asc => vec![
                            egui::pos2(center.x, center.y - dy),
                            egui::pos2(center.x + dx, center.y + dy),
                            egui::pos2(center.x - dx, center.y + dy),
                        ],
                        SortDir::Desc => vec![
                            egui::pos2(center.x - dx, center.y - dy),
                            egui::pos2(center.x + dx, center.y - dy),
                            egui::pos2(center.x, center.y + dy),
                        ],
                    };
                    let color = ui.visuals().strong_text_color();
                    ui.painter()
                        .add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
                }
                resp.clicked()
                    || arrow_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
            })
            .inner;
        if clicked {
            self.toggle(column);
            true
        } else {
            false
        }
    }

    /// Creates a new [`SortState`] with the given default column and direction.
    #[must_use]
    pub const fn new(column: C, dir: SortDir) -> Self {
        Self { column, dir }
    }

    /// Toggles direction if `column` is already active, or activates `column` in ascending order.
    pub fn toggle(&mut self, column: C) {
        if self.column == column {
            self.dir = self.dir.toggle();
        } else {
            self.column = column;
            self.dir = SortDir::Asc;
        }
    }
}

/// Compares two booleans (`false < true` in ascending order).
#[must_use]
pub fn cmp_bool(lhs: bool, rhs: bool, dir: SortDir) -> Ordering {
    dir.apply(lhs.cmp(&rhs))
}

/// Natural, case-insensitive comparison of two non-missing strings.
///
/// Compares contiguous ASCII digit runs by numeric value (without overflow)
/// and non-digit characters case-insensitively.
fn cmp_natural_ci(mut lhs: &str, mut rhs: &str) -> Ordering {
    while let (Some(&b_lhs), Some(&b_rhs)) = (lhs.as_bytes().first(), rhs.as_bytes().first()) {
        if b_lhs.is_ascii_digit() && b_rhs.is_ascii_digit() {
            let lhs_end = lhs
                .bytes()
                .position(|byte| !byte.is_ascii_digit())
                .unwrap_or(lhs.len());
            let rhs_end = rhs
                .bytes()
                .position(|byte| !byte.is_ascii_digit())
                .unwrap_or(rhs.len());
            let (lhs_digits, lhs_rest) = lhs.split_at_checked(lhs_end).unwrap_or((lhs, ""));
            let (rhs_digits, rhs_rest) = rhs.split_at_checked(rhs_end).unwrap_or((rhs, ""));
            let lhs_num = lhs_digits.trim_start_matches('0');
            let rhs_num = rhs_digits.trim_start_matches('0');
            let ord = lhs_num
                .len()
                .cmp(&rhs_num.len())
                .then_with(|| lhs_num.cmp(rhs_num));
            if ord != Ordering::Equal {
                return ord;
            }
            lhs = lhs_rest;
            rhs = rhs_rest;
        } else {
            let mut lhs_chars = lhs.chars();
            let mut rhs_chars = rhs.chars();
            let (Some(ch_lhs), Some(ch_rhs)) = (lhs_chars.next(), rhs_chars.next()) else {
                break;
            };
            let ord = ch_lhs.to_lowercase().cmp(ch_rhs.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            lhs = lhs_chars.as_str();
            rhs = rhs_chars.as_str();
        }
    }
    lhs.len().cmp(&rhs.len())
}

/// Compares two optional finite `f64` values, always placing `None` and non-finite
/// (`NaN` / `±inf`) values at the bottom regardless of sort direction.
#[must_use]
pub fn cmp_opt_f64(lhs: Option<f64>, rhs: Option<f64>, dir: SortDir) -> Ordering {
    let lhs_fin = lhs.filter(|val| val.is_finite());
    let rhs_fin = rhs.filter(|val| val.is_finite());
    match (lhs_fin, rhs_fin) {
        (Some(va), Some(vb)) => dir.apply(va.total_cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compares two optional `i64` values (e.g. timestamps), always placing `None` at the bottom.
#[must_use]
pub fn cmp_opt_i64(lhs: Option<i64>, rhs: Option<i64>, dir: SortDir) -> Ordering {
    match (lhs, rhs) {
        (Some(va), Some(vb)) => dir.apply(va.cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compares two optional `usize` values, always placing `None` at the bottom.
#[must_use]
pub fn cmp_opt_usize(lhs: Option<usize>, rhs: Option<usize>, dir: SortDir) -> Ordering {
    match (lhs, rhs) {
        (Some(va), Some(vb)) => dir.apply(va.cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compares two strings naturally and case-insensitively.
///
/// Embedded ASCII digit runs are compared numerically (`"ROI_2" < "ROI_10"`),
/// always placing empty / placeholder `"—"` / `"None"` strings at the bottom
/// regardless of sort direction.
#[must_use]
pub fn cmp_str_ci(lhs: &str, rhs: &str, dir: SortDir) -> Ordering {
    let is_missing = |text: &str| {
        let trimmed = text.trim();
        trimmed.is_empty()
            || trimmed == "—"
            || trimmed == "-"
            || trimmed.eq_ignore_ascii_case("none")
    };
    match (is_missing(lhs), is_missing(rhs)) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (true, true) => Ordering::Equal,
        (false, false) => {
            let ord = cmp_natural_ci(lhs, rhs).then_with(|| lhs.cmp(rhs));
            dir.apply(ord)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Col {
        Name,
        Value,
    }

    #[test]
    fn cmp_bool_and_optional_ints_order_correctly() {
        assert_eq!(cmp_bool(false, true, SortDir::Asc), Ordering::Less);
        assert_eq!(cmp_bool(false, true, SortDir::Desc), Ordering::Greater);
        assert_eq!(cmp_opt_i64(Some(1), None, SortDir::Desc), Ordering::Less);
        assert_eq!(cmp_opt_i64(Some(1), Some(2), SortDir::Asc), Ordering::Less);
        assert_eq!(
            cmp_opt_usize(None, Some(3), SortDir::Asc),
            Ordering::Greater
        );
        assert_eq!(
            cmp_opt_usize(Some(3), Some(5), SortDir::Desc),
            Ordering::Greater
        );
    }

    #[test]
    fn cmp_opt_f64_keeps_missing_and_nan_at_bottom() {
        let mut vals = [
            None,
            Some(f64::NAN),
            Some(10.0_f64),
            Some(2.0_f64),
            Some(5.0_f64),
        ];
        vals.sort_by(|&lhs, &rhs| cmp_opt_f64(lhs, rhs, SortDir::Asc));
        assert_eq!(vals.first().copied().flatten(), Some(2.0_f64));
        assert_eq!(vals.get(1).copied().flatten(), Some(5.0_f64));
        assert_eq!(vals.get(2).copied().flatten(), Some(10.0_f64));
        assert!(vals.get(3).is_some_and(|val| val.is_none_or(f64::is_nan)));
        assert!(vals.get(4).is_some_and(|val| val.is_none_or(f64::is_nan)));

        vals.sort_by(|&lhs, &rhs| cmp_opt_f64(lhs, rhs, SortDir::Desc));
        assert_eq!(vals.first().copied().flatten(), Some(10.0_f64));
        assert_eq!(vals.get(1).copied().flatten(), Some(5.0_f64));
        assert_eq!(vals.get(2).copied().flatten(), Some(2.0_f64));
        assert!(vals.get(3).is_some_and(|val| val.is_none_or(f64::is_nan)));
        assert!(vals.get(4).is_some_and(|val| val.is_none_or(f64::is_nan)));
    }

    #[test]
    fn cmp_str_ci_case_insensitive_and_placeholders_last() {
        let mut items = ["None", "beta", "Alpha", "", "—", "gamma"];
        items.sort_by(|lhs, rhs| cmp_str_ci(lhs, rhs, SortDir::Asc));
        assert_eq!(items.get(..3), Some(&["Alpha", "beta", "gamma"][..]));

        items.sort_by(|lhs, rhs| cmp_str_ci(lhs, rhs, SortDir::Desc));
        assert_eq!(items.get(..3), Some(&["gamma", "beta", "Alpha"][..]));
    }

    #[test]
    fn cmp_str_ci_sorts_roi_numbers_naturally_in_both_directions() {
        let mut rois = [
            "ROI_10", "ROI_2", "ROI_0", "ROI_19", "ROI_1", "ROI_20", "ROI_3",
        ];
        rois.sort_by(|lhs, rhs| cmp_str_ci(lhs, rhs, SortDir::Asc));
        assert_eq!(
            rois,
            [
                "ROI_0", "ROI_1", "ROI_2", "ROI_3", "ROI_10", "ROI_19", "ROI_20"
            ]
        );

        rois.sort_by(|lhs, rhs| cmp_str_ci(lhs, rhs, SortDir::Desc));
        assert_eq!(
            rois,
            [
                "ROI_20", "ROI_19", "ROI_10", "ROI_3", "ROI_2", "ROI_1", "ROI_0"
            ]
        );
    }

    #[test]
    fn header_width_is_identical_when_active_or_inactive() {
        let ctx = egui::Context::default();
        crate::install_craft_runtime(&ctx);
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(400.0, 200.0),
            )),
            ..Default::default()
        };

        let mut active_width = 0.0_f32;
        let mut inactive_width = 0.0_f32;
        let mut sort = SortState::new(Col::Name, SortDir::Asc);

        let mut output = ctx.run_ui(raw_input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                active_width = ui
                    .scope(|ui| {
                        sort.header(ui, Col::Name, "Energy (keV)");
                    })
                    .response
                    .rect
                    .width();
                inactive_width = ui
                    .scope(|ui| {
                        sort.header(ui, Col::Value, "Energy (keV)");
                    })
                    .response
                    .rect
                    .width();
            });
        });
        output.textures_delta.clear();

        assert!(
            active_width > 0.0,
            "active header width must be positive, got {active_width}"
        );
        assert!(
            (active_width - inactive_width).abs() < 0.5,
            "active header width ({active_width}) differed from inactive ({inactive_width})"
        );
    }

    #[test]
    fn sort_state_toggle_switches_column_and_direction() {
        let mut sort = SortState::new(Col::Name, SortDir::Asc);
        assert_eq!(sort.dir.arrow(), " ↑");

        sort.toggle(Col::Name);
        assert_eq!(sort, SortState::new(Col::Name, SortDir::Desc));
        assert_eq!(sort.dir.arrow(), " ↓");

        sort.toggle(Col::Value);
        assert_eq!(sort, SortState::new(Col::Value, SortDir::Asc));
    }
}
