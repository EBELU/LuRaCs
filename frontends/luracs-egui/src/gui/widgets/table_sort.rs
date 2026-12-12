//! Reusable Qt-style clickable column sorting state and header widget for `egui::Grid` tables.

use std::cmp::Ordering;

use eframe::egui;

/// Sort direction for a table column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortDir {
    #[default]
    Asc,
    Desc,
}

impl SortDir {
    /// Flip between ascending and descending.
    #[must_use]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }

    /// Apply this direction to a natural (ascending) [`Ordering`].
    #[must_use]
    pub const fn apply(self, ord: Ordering) -> Ordering {
        match self {
            Self::Asc => ord,
            Self::Desc => ord.reverse(),
        }
    }

    /// Visual arrow indicator suffix for the active sort column header.
    #[must_use]
    pub const fn arrow(self) -> &'static str {
        match self {
            Self::Asc => " ↑",
            Self::Desc => " ↓",
        }
    }
}

/// Active sort column and direction for a table with column key type `C`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortState<C> {
    pub column: C,
    pub dir: SortDir,
}

impl<C: Copy + PartialEq> SortState<C> {
    /// Create a new [`SortState`] with the given default column and direction.
    #[must_use]
    pub const fn new(column: C, dir: SortDir) -> Self {
        Self { column, dir }
    }

    /// Clicking the active column toggles its direction; clicking another column
    /// activates it in ascending order.
    pub fn toggle(&mut self, column: C) {
        if self.column == column {
            self.dir = self.dir.toggle();
        } else {
            self.column = column;
            self.dir = SortDir::Asc;
        }
    }

    /// Render a clickable, frameless bold column header cell with a vector
    /// up/down arrow painted beside the active sort column (font-independent).
    ///
    /// Returns `true` if the user clicked the header (updating `self`).
    pub fn header(&mut self, ui: &mut egui::Ui, column: C, label: &str) -> bool {
        let is_active = self.column == column;
        let clicked = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let resp = ui
                    .add(egui::Button::new(egui::RichText::new(label).strong()).frame(false))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if is_active {
                    let (rect, arrow_resp) =
                        ui.allocate_exact_size(egui::vec2(8.0, 10.0), egui::Sense::click());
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
                    resp.clicked() || arrow_resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                } else {
                    resp.clicked()
                }
            })
            .inner;
        if clicked {
            self.toggle(column);
            true
        } else {
            false
        }
    }
}

/// Compare two optional finite `f64` values, always placing `None` and non-finite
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

/// Compare two optional `i64` values (e.g. timestamps), always placing `None` at the bottom.
#[must_use]
pub fn cmp_opt_i64(a: Option<i64>, b: Option<i64>, dir: SortDir) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => dir.apply(va.cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compare two optional `usize` values, always placing `None` at the bottom.
#[must_use]
pub fn cmp_opt_usize(a: Option<usize>, b: Option<usize>, dir: SortDir) -> Ordering {
    match (a, b) {
        (Some(va), Some(vb)) => dir.apply(va.cmp(&vb)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compare two strings case-insensitively, always placing empty / placeholder `"—"` / `"None"`
/// strings at the bottom when `empty_last` is `true`.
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
            let ord = a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b));
            dir.apply(ord)
        }
    }
}

/// Compare two booleans (`false < true` in ascending order).
#[must_use]
pub fn cmp_bool(a: bool, b: bool, dir: SortDir) -> Ordering {
    dir.apply(a.cmp(&b))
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
    fn sort_state_toggle_switches_column_and_direction() {
        let mut s = SortState::new(Col::Name, SortDir::Asc);
        assert_eq!(s.dir.arrow(), " ↑");

        s.toggle(Col::Name);
        assert_eq!(s, SortState::new(Col::Name, SortDir::Desc));
        assert_eq!(s.dir.arrow(), " ↓");

        s.toggle(Col::Value);
        assert_eq!(s, SortState::new(Col::Value, SortDir::Asc));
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
}
