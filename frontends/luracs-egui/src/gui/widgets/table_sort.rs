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
/// use luracs_egui::gui::widgets::table_sort::{SortDir, SortState, cmp_str_ci};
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

/// Compares two booleans (`false < true` in ascending order).
#[must_use]
pub fn cmp_bool(a: bool, b: bool, dir: SortDir) -> Ordering {
    dir.apply(a.cmp(&b))
}

/// Natural, case-insensitive comparison of two non-missing strings.
///
/// Compares contiguous ASCII digit runs by numeric value (without overflow)
/// and non-digit characters case-insensitively.
fn cmp_natural_ci(mut a: &str, mut b: &str) -> Ordering {
    while !a.is_empty() && !b.is_empty() {
        let a_digit = a.as_bytes()[0].is_ascii_digit();
        let b_digit = b.as_bytes()[0].is_ascii_digit();
        if a_digit && b_digit {
            let a_end = a
                .bytes()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(a.len());
            let b_end = b
                .bytes()
                .position(|c| !c.is_ascii_digit())
                .unwrap_or(b.len());
            let a_num = a[..a_end].trim_start_matches('0');
            let b_num = b[..b_end].trim_start_matches('0');
            let ord = a_num.len().cmp(&b_num.len()).then_with(|| a_num.cmp(b_num));
            if ord != Ordering::Equal {
                return ord;
            }
            a = &a[a_end..];
            b = &b[b_end..];
        } else {
            let ca = a.chars().next().unwrap();
            let cb = b.chars().next().unwrap();
            let ord = ca.to_lowercase().cmp(cb.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            a = &a[ca.len_utf8()..];
            b = &b[cb.len_utf8()..];
        }
    }
    a.len().cmp(&b.len())
}

/// Compares two optional finite `f64` values, always placing `None` and non-finite
/// (`NaN` / `±inf`) values at the bottom regardless of sort direction.
#[must_use]
pub fn cmp_opt_f64(a: Option<f64>, b: Option<f64>, dir: SortDir) -> Ordering {
    let a = a.filter(|v| v.is_finite());
    let b = b.filter(|v| v.is_finite());
    match (a, b) {
        (Some(va), Some(vb)) => dir.apply(va.total_cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compares two optional `i64` values (e.g. timestamps), always placing `None` at the bottom.
#[must_use]
pub fn cmp_opt_i64(a: Option<i64>, b: Option<i64>, dir: SortDir) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => dir.apply(va.cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compares two optional `usize` values, always placing `None` at the bottom.
#[must_use]
pub fn cmp_opt_usize(a: Option<usize>, b: Option<usize>, dir: SortDir) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => dir.apply(va.cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compares two strings naturally and case-insensitively (embedded ASCII digit
/// runs are compared numerically, so `"ROI_2" < "ROI_10"`), always placing
/// empty / placeholder `"—"` / `"None"` strings at the bottom regardless of
/// sort direction.
#[must_use]
pub fn cmp_str_ci(a: &str, b: &str, dir: SortDir) -> Ordering {
    let is_missing = |s: &str| {
        let t = s.trim();
        t.is_empty() || t == "—" || t == "-" || t.eq_ignore_ascii_case("none")
    };
    match (is_missing(a), is_missing(b)) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        (true, true) => Ordering::Equal,
        (false, false) => {
            let ord = cmp_natural_ci(a, b).then_with(|| a.cmp(b));
            dir.apply(ord)
        }
    }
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
                    let c = rect.center();
                    let dx = 3.5;
                    let dy = 2.5;
                    let pts = match self.dir {
                        SortDir::Asc => vec![
                            egui::pos2(c.x, c.y - dy),
                            egui::pos2(c.x + dx, c.y + dy),
                            egui::pos2(c.x - dx, c.y + dy),
                        ],
                        SortDir::Desc => vec![
                            egui::pos2(c.x - dx, c.y - dy),
                            egui::pos2(c.x + dx, c.y - dy),
                            egui::pos2(c.x, c.y + dy),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Col {
        Name,
        Value,
    }

    #[test]
    fn cmp_opt_f64_keeps_missing_and_nan_at_bottom() {
        let mut vals = [None, Some(f64::NAN), Some(10.0), Some(2.0), Some(5.0)];
        vals.sort_by(|&a, &b| cmp_opt_f64(a, b, SortDir::Asc));
        assert_eq!(vals[0], Some(2.0));
        assert_eq!(vals[1], Some(5.0));
        assert_eq!(vals[2], Some(10.0));
        assert!(vals[3].is_none() || vals[3].is_some_and(f64::is_nan));
        assert!(vals[4].is_none() || vals[4].is_some_and(f64::is_nan));

        vals.sort_by(|&a, &b| cmp_opt_f64(a, b, SortDir::Desc));
        assert_eq!(vals[0], Some(10.0));
        assert_eq!(vals[1], Some(5.0));
        assert_eq!(vals[2], Some(2.0));
        assert!(vals[3].is_none() || vals[3].is_some_and(f64::is_nan));
        assert!(vals[4].is_none() || vals[4].is_some_and(f64::is_nan));
    }

    #[test]
    fn cmp_str_ci_case_insensitive_and_placeholders_last() {
        let mut items = ["None", "beta", "Alpha", "", "—", "gamma"];
        items.sort_by(|a, b| cmp_str_ci(a, b, SortDir::Asc));
        assert_eq!(&items[..3], &["Alpha", "beta", "gamma"]);

        items.sort_by(|a, b| cmp_str_ci(a, b, SortDir::Desc));
        assert_eq!(&items[..3], &["gamma", "beta", "Alpha"]);
    }

    #[test]
    fn cmp_str_ci_sorts_roi_numbers_naturally_in_both_directions() {
        let mut rois = [
            "ROI_10", "ROI_2", "ROI_0", "ROI_19", "ROI_1", "ROI_20", "ROI_3",
        ];
        rois.sort_by(|a, b| cmp_str_ci(a, b, SortDir::Asc));
        assert_eq!(
            rois,
            [
                "ROI_0", "ROI_1", "ROI_2", "ROI_3", "ROI_10", "ROI_19", "ROI_20"
            ]
        );

        rois.sort_by(|a, b| cmp_str_ci(a, b, SortDir::Desc));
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
        crate::app::install_craft_runtime(&ctx);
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
        let mut s = SortState::new(Col::Name, SortDir::Asc);
        assert_eq!(s.dir.arrow(), " ↑");

        s.toggle(Col::Name);
        assert_eq!(s, SortState::new(Col::Name, SortDir::Desc));
        assert_eq!(s.dir.arrow(), " ↓");

        s.toggle(Col::Value);
        assert_eq!(s, SortState::new(Col::Value, SortDir::Asc));
    }
}
