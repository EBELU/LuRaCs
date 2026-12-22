//! ROI band painting, label truncation/staggering, creation preview, and hover tooltips.

use eframe::egui::{self, Color32, Rect, Stroke};
use iridium::NuclideId;
use luracs_core::RoiManager;
use luracs_domain::{Edge, Roi, RoiInteraction, RoiViewState};

use crate::theme_egui::{ToEguiColor as _, Tokens};
use crate::widgets::plot_bounds::usize_to_f32;

struct RoiBandRenderParams<'band> {
    active_edge: Option<(&'band str, Edge)>,
    hi_px: f32,
    hovered_edge: Option<&'band (String, Edge)>,
    is_selected: bool,
    lo_px: f32,
    plot_area: Rect,
    roi: &'band Roi,
    roi_manager: &'band RoiManager,
    tokens: &'band Tokens,
}

struct RoiLabelCandidate<'roi> {
    hi_px: f32,
    is_selected: bool,
    line_color: Color32,
    lo_px: f32,
    roi: &'roi Roi,
}

fn collect_visible_rois<'mgr, F: Fn(&Roi) -> bool>(
    roi_manager: &'mgr RoiManager,
    is_visible: &F,
    x_to_px: &dyn Fn(f64) -> f32,
) -> Vec<(&'mgr Roi, f32, f32)> {
    // Sort visible ROIs deterministically left-to-right so overlapping labels stagger
    // consistently without frame-to-frame flicker.
    let mut visible_rois: Vec<(&Roi, f32, f32)> = roi_manager
        .registry()
        .values()
        .filter(|roi| is_visible(roi))
        .map(|roi| {
            let (lo, hi) = roi.roi_bound;
            (roi, x_to_px(lo), x_to_px(hi))
        })
        .collect();
    visible_rois.sort_by(|(lhs, lhs_lo, lhs_hi), (rhs, rhs_lo, rhs_hi)| {
        lhs_lo
            .min(*lhs_hi)
            .total_cmp(&rhs_lo.min(*rhs_hi))
            .then_with(|| lhs.tag.cmp(&rhs.tag))
    });
    visible_rois
}

fn paint_creating_preview(
    painter: &egui::Painter,
    top: f32,
    bot: f32,
    start_x: f64,
    current_x: f64,
    x_to_px: &dyn Fn(f64) -> f32,
) {
    let (lo, hi) = (start_x.min(current_x), start_x.max(current_x));
    let lo_px = x_to_px(lo);
    let hi_px = x_to_px(hi);
    let preview_color = Color32::from_rgb(100_u8, 220_u8, 255_u8);
    painter.rect_filled(
        Rect::from_min_max(egui::pos2(lo_px, top), egui::pos2(hi_px, bot)),
        0.0_f32,
        preview_color.gamma_multiply(0.18_f32),
    );
    let preview_stroke = Stroke::new(1.5_f32, preview_color);
    painter.line_segment(
        [egui::pos2(lo_px, top), egui::pos2(lo_px, bot)],
        preview_stroke,
    );
    painter.line_segment(
        [egui::pos2(hi_px, top), egui::pos2(hi_px, bot)],
        preview_stroke,
    );
}

fn paint_roi_band(painter: &egui::Painter, params: &RoiBandRenderParams<'_>) -> Color32 {
    let top = params.plot_area.top();
    let bot = params.plot_area.bottom();
    let line_color = if params.tokens.dark_mode {
        if params.is_selected {
            Color32::YELLOW
        } else {
            Color32::from_rgb(255_u8, 200_u8, 0_u8)
        }
    } else if params.is_selected {
        params.tokens.colors.accent.strong
    } else {
        params.tokens.colors.status.warning
    };
    let base_width = if params.is_selected { 1.5_f32 } else { 1.0_f32 };

    let group_fill = params.roi_manager.get_roi_color(&params.roi.tag).to_egui();
    let fill_color = if params.is_selected || group_fill == Color32::TRANSPARENT {
        line_color.gamma_multiply(if params.is_selected {
            0.14_f32
        } else {
            0.07_f32
        })
    } else {
        group_fill
    };

    painter.rect_filled(
        Rect::from_min_max(egui::pos2(params.lo_px, top), egui::pos2(params.hi_px, bot)),
        0.0_f32,
        fill_color,
    );

    let highlight_color = Color32::from_rgb(100_u8, 220_u8, 255_u8);
    let lo_highlighted = params.roi.movable
        && (params.active_edge == Some((params.roi.tag.as_str(), Edge::Lower))
            || params
                .hovered_edge
                .is_some_and(|(tag, edge)| tag == &params.roi.tag && *edge == Edge::Lower));
    let hi_highlighted = params.roi.movable
        && (params.active_edge == Some((params.roi.tag.as_str(), Edge::Upper))
            || params
                .hovered_edge
                .is_some_and(|(tag, edge)| tag == &params.roi.tag && *edge == Edge::Upper));

    let lo_stroke = Stroke::new(
        if lo_highlighted { 2.5_f32 } else { base_width },
        if lo_highlighted {
            highlight_color
        } else {
            line_color
        },
    );
    let hi_stroke = Stroke::new(
        if hi_highlighted { 2.5_f32 } else { base_width },
        if hi_highlighted {
            highlight_color
        } else {
            line_color
        },
    );

    painter.line_segment(
        [egui::pos2(params.lo_px, top), egui::pos2(params.lo_px, bot)],
        lo_stroke,
    );
    painter.line_segment(
        [egui::pos2(params.hi_px, top), egui::pos2(params.hi_px, bot)],
        hi_stroke,
    );
    line_color
}

fn paint_roi_labels(
    painter: &egui::Painter,
    plot_area: Rect,
    tokens: &Tokens,
    candidates: &[RoiLabelCandidate<'_>],
) {
    // Paint ROI labels in a second pass on top of all bands so adjacent fills/edges never
    // obscure text, truncating with ellipsis when narrow and staggering overlapping labels.
    let label_font = egui::FontId::proportional(tokens.typography.small);
    let badge_fill = tokens.colors.surface.panel.gamma_multiply(0.84_f32);
    let h_pad = 4.0_f32;
    let v_pad = 2.0_f32;
    let band_inset = 2.0_f32;
    let mut occupied_label_rects: Vec<Rect> = Vec::with_capacity(candidates.len());

    for candidate in candidates {
        let vis_lo = candidate.lo_px.min(candidate.hi_px).max(plot_area.left());
        let vis_hi = candidate.lo_px.max(candidate.hi_px).min(plot_area.right());
        let max_text_width = 2.0_f32.mul_add(-(h_pad + band_inset), vis_hi - vis_lo);
        if max_text_width <= 0.0_f32 {
            continue;
        }

        let raw_label = roi_label_text(candidate.roi);
        let measure = |text: &str| {
            painter
                .layout_no_wrap(
                    text.to_owned(),
                    label_font.clone(),
                    tokens.colors.text.primary,
                )
                .size()
                .x
        };
        let Some(display_label) = truncate_label_to_width(&raw_label, max_text_width, &measure)
        else {
            continue;
        };

        let text_color = if candidate.is_selected {
            tokens.colors.text.primary
        } else {
            candidate.line_color
        };
        let galley = painter.layout_no_wrap(display_label, label_font.clone(), text_color);
        let badge_size = egui::vec2(
            2.0_f32.mul_add(h_pad, galley.size().x),
            2.0_f32.mul_add(v_pad, galley.size().y),
        );

        let Some(badge_rect) =
            place_roi_label_rect(vis_lo, vis_hi, plot_area, badge_size, &occupied_label_rects)
        else {
            continue;
        };
        occupied_label_rects.push(badge_rect);

        let badge_stroke = if candidate.is_selected {
            Stroke::new(1.0_f32, candidate.line_color.gamma_multiply(0.75_f32))
        } else {
            Stroke::NONE
        };
        painter.rect(
            badge_rect,
            3.0_f32,
            badge_fill,
            badge_stroke,
            egui::StrokeKind::Inside,
        );
        painter.galley(
            egui::pos2(badge_rect.min.x + h_pad, badge_rect.min.y + v_pad),
            galley,
            text_color,
        );
    }
}

pub(super) fn place_roi_label_rect(
    vis_lo: f32,
    vis_hi: f32,
    plot_area: Rect,
    badge_size: egui::Vec2,
    occupied: &[Rect],
) -> Option<Rect> {
    const EDGE_MARGIN: f32 = 2.0;
    const TOP_MARGIN: f32 = 4.0;
    const ROW_GAP: f32 = 3.0;

    let min_x = plot_area.left() + EDGE_MARGIN;
    let max_x = plot_area.right() - EDGE_MARGIN - badge_size.x;
    if max_x < min_x {
        return None;
    }

    let center_x = f32::midpoint(vis_lo, vis_hi);
    let pos_x = 0.5_f32.mul_add(-badge_size.x, center_x).clamp(min_x, max_x);
    let row_step = badge_size.y + ROW_GAP;
    let max_y = plot_area.bottom() - TOP_MARGIN - badge_size.y;

    for row in 0_usize..=occupied.len() {
        let pos_y = usize_to_f32(row).mul_add(row_step, plot_area.top() + TOP_MARGIN);
        if pos_y > max_y {
            break;
        }
        let candidate = Rect::from_min_size(egui::pos2(pos_x, pos_y), badge_size);
        let overlaps = occupied.iter().any(|other| {
            candidate
                .expand2(egui::vec2(2.0_f32, 1.0_f32))
                .intersects(*other)
        });
        if !overlaps {
            return Some(candidate);
        }
    }

    None
}

pub(super) fn render_roi_bands<F: Fn(&Roi) -> bool>(
    painter: &egui::Painter,
    plot_area: Rect,
    roi_manager: &RoiManager,
    is_visible: &F,
    view: &RoiViewState,
    hovered_edge: Option<&(String, Edge)>,
    x_to_px: &dyn Fn(f64) -> f32,
) {
    let selected_tag = roi_manager.selected_roi();
    let active_edge = match &view.interaction {
        RoiInteraction::DraggingEdge { tag, edge } => Some((tag.as_str(), *edge)),
        RoiInteraction::Creating { .. }
        | RoiInteraction::DraggingRegion { .. }
        | RoiInteraction::Editing { .. }
        | RoiInteraction::Idle => None,
    };
    let tokens = crate::theme_egui::tokens_from_ctx(painter.ctx());
    let visible_rois = collect_visible_rois(roi_manager, is_visible, x_to_px);
    let mut label_candidates: Vec<RoiLabelCandidate<'_>> = Vec::with_capacity(visible_rois.len());

    for (roi, lo_px, hi_px) in visible_rois {
        let is_selected = selected_tag == Some(roi.tag.as_str());
        let line_color = paint_roi_band(
            painter,
            &RoiBandRenderParams {
                active_edge,
                hi_px,
                hovered_edge,
                is_selected,
                lo_px,
                plot_area,
                roi,
                roi_manager,
                tokens: &tokens,
            },
        );
        label_candidates.push(RoiLabelCandidate {
            hi_px,
            is_selected,
            line_color,
            lo_px,
            roi,
        });
    }

    paint_roi_labels(painter, plot_area, &tokens, &label_candidates);

    if let RoiInteraction::Creating { start_x, current_x } = &view.interaction {
        paint_creating_preview(
            painter,
            plot_area.top(),
            plot_area.bottom(),
            *start_x,
            *current_x,
            x_to_px,
        );
    }
}

pub(super) fn render_roi_tooltip(plot_response: &egui::Response, roi: &Roi, editable: bool) {
    let emission_line = roi.emission.as_ref().map_or_else(String::new, |em| {
        let nuclide = em
            .parent_nuclide
            .map_or_else(String::new, NuclideId::to_name);
        let energy = em
            .energy_kev
            .as_ref()
            .map_or_else(String::new, |qty| format!("{:.1} keV", qty.value.mean()));
        format!("Nuclide: {nuclide} {energy}").trim().to_owned()
    });

    egui::Tooltip::for_widget(plot_response)
        .at_pointer()
        .show(|ui| {
            let header = if roi.alias.is_empty() {
                format!("ROI: {:.1} - {:.1} keV", roi.roi_bound.0, roi.roi_bound.1)
            } else {
                format!(
                    "ROI: {} ({:.1} - {:.1} keV)",
                    roi.alias, roi.roi_bound.0, roi.roi_bound.1
                )
            };
            ui.label(header);
            if !emission_line.is_empty() {
                ui.label(emission_line);
            }
            if editable {
                if roi.movable {
                    ui.weak("Drag edges to resize • Drag inside to move • Right-click to edit");
                } else {
                    ui.weak("Position locked • Right-click to edit");
                }
            }
        });
}

pub(super) fn roi_label_text(roi: &Roi) -> String {
    let trimmed = roi.alias.trim();
    if trimmed.is_empty() {
        format!("{:.1} - {:.1} keV", roi.roi_bound.0, roi.roi_bound.1)
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn truncate_label_to_width<F: Fn(&str) -> f32>(
    label: &str,
    max_width: f32,
    measure: &F,
) -> Option<String> {
    if max_width <= 0.0_f32 || label.is_empty() {
        return None;
    }
    if measure(label) <= max_width {
        return Some(label.to_owned());
    }

    let boundaries: Vec<usize> = label
        .char_indices()
        .skip(1_usize)
        .map(|(idx, _)| idx)
        .chain(std::iter::once(label.len()))
        .collect();

    let mut lo = 0_usize;
    let mut hi = boundaries.len();
    let mut best: Option<String> = None;

    while lo < hi {
        let mid = usize::midpoint(lo, hi);
        let Some(&end) = boundaries.get(mid) else {
            break;
        };
        let Some(slice) = label.get(..end) else {
            break;
        };
        let prefix = slice.trim_end();
        if prefix.is_empty() {
            lo = mid.saturating_add(1_usize);
            continue;
        }
        let candidate = format!("{prefix}…");
        if measure(&candidate) <= max_width {
            best = Some(candidate);
            lo = mid.saturating_add(1_usize);
        } else {
            hi = mid;
        }
    }

    best
}
