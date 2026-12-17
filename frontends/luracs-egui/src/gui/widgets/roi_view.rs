//! Interactive ROI band overlay, drag/resize hit-testing, label staggering, and edit modal.

use std::collections::HashMap;

use eframe::egui::{self, Color32, Rect, Stroke, Ui};
use iridium::{EmissionKind, NuclideId};

use crate::gui::chrome::{ModalOutcome, ModalShell};
use crate::gui::widgets::form_grid::{MISSING_VALUE, form_grid};
use luracs_core::{NuclideLibrary, RoiManager, RoiSettingsPatch};
use luracs_domain::{
    Edge, Emission, NuclideView, Roi, RoiEditDraft, RoiEvent, RoiInteraction, RoiViewState,
};
use luracs_numerics::{BkgType, FitType};

const GRAB_PX: f32 = 6.0;

const MAX_NUCLIDE_COMBO_ITEMS: usize = 200;
const MIN_ROI_WIDTH: f64 = 1e-3;

fn apply_drag(
    roi_manager: &RoiManager,
    view: &RoiViewState,
    data_x: f64,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    match &view.interaction {
        RoiInteraction::DraggingEdge { tag, edge } => {
            if let Some(roi) = roi_manager.get_roi(tag) {
                let mut b = roi.roi_bound;
                match edge {
                    Edge::Lower => b.0 = data_x.min(b.1 - MIN_ROI_WIDTH),
                    Edge::Upper => b.1 = data_x.max(b.0 + MIN_ROI_WIDTH),
                }
                commands.push(luracs_core::AppCommand::SetRoiBoundRaw {
                    tag: tag.clone(),
                    bounds: b,
                    refit: false,
                });
            }
        }
        RoiInteraction::DraggingRegion {
            tag,
            grab_x,
            initial_bound,
        } => {
            let delta = data_x - grab_x;
            let width = initial_bound.1 - initial_bound.0;
            let new_lo = (initial_bound.0 + delta).max(0.0);
            commands.push(luracs_core::AppCommand::SetRoiBoundRaw {
                tag: tag.clone(),
                bounds: (new_lo, new_lo + width),
                refit: false,
            });
        }
        _ => {}
    }
}

fn best_emission_for_roi(nuclide: NuclideView<'_>, target_energy: f64) -> Option<Emission> {
    let id = nuclide.id();
    let emissions = nuclide.emissions();
    let pick_closest = |photon_only: bool| -> Option<Emission> {
        emissions
            .iter()
            .copied()
            .filter(|e| !photon_only || e.is_photon())
            .filter(|e| e.energy_kev.value.is_finite())
            .min_by(|a, b| {
                (a.energy_kev.value - target_energy)
                    .abs()
                    .total_cmp(&(b.energy_kev.value - target_energy).abs())
            })
            .map(|e| e.to_emission(id))
    };
    pick_closest(true)
        .or_else(|| pick_closest(false))
        .or_else(|| emissions.first().map(|e| e.to_emission(id)))
}

/// Draws and handles pointer interaction for all ROIs visible in `plot_area`.
#[allow(clippy::too_many_arguments)]
pub fn draw_rois(
    ui: &Ui,
    plot_response: &egui::Response,
    plot_area: Rect,
    roi_manager: &RoiManager,
    nuclide_library: &NuclideLibrary,
    owned_spectrum: Option<&str>,
    view: &mut RoiViewState,
    x_to_px: impl Fn(f64) -> f32,
    px_to_x: impl Fn(f32) -> f64,
    editable: bool,
    commands: &mut Vec<luracs_core::AppCommand>,
) -> Vec<RoiEvent> {
    let mut events = Vec::new();
    let painter = ui.painter_at(plot_area);
    let is_visible = |roi: &Roi| -> bool {
        owned_spectrum.is_none_or(|owned| roi.owner_spectrum.as_deref() == Some(owned))
    };

    if editable && view.interaction.is_active() {
        update_active_drag(
            plot_response,
            roi_manager,
            view,
            &px_to_x,
            &mut events,
            commands,
        );
    }

    let (hovered_tag, hovered_edge) = handle_roi_pointer(
        ui,
        plot_response,
        plot_area,
        roi_manager,
        &is_visible,
        view,
        &x_to_px,
        &px_to_x,
        editable,
        &mut events,
        commands,
    );

    render_roi_bands(
        &painter,
        plot_area,
        roi_manager,
        &is_visible,
        view,
        hovered_edge.as_ref(),
        &x_to_px,
    );

    if !view.interaction.is_active()
        && let Some(tag) = hovered_tag
        && let Some(roi) = roi_manager.get_roi(&tag)
    {
        render_roi_tooltip(plot_response, roi, editable);
    }

    if editable {
        render_roi_edit_modal(
            ui,
            roi_manager,
            nuclide_library,
            view,
            &mut events,
            commands,
        );
    }

    events
}

fn emission_energy_kev(em: &Emission) -> Option<f64> {
    em.energy_kev
        .as_ref()
        .map(|q| q.value.mean())
        .filter(|e| e.is_finite())
}

fn format_emission_label(em: &Emission) -> String {
    let energy =
        emission_energy_kev(em).map_or_else(|| "? keV".to_string(), |e| format!("{e:.2} keV"));
    let intensity = em
        .intensity_percent
        .as_ref()
        .map(|q| q.value.mean())
        .filter(|v| v.is_finite());
    let kind = em.r#type.map(EmissionKind::symbol);

    match (intensity, kind) {
        (Some(i), Some(k)) => format!("{energy} ({i:.2}%, {k})"),
        (Some(i), None) => format!("{energy} ({i:.2}%)"),
        (None, Some(k)) => format!("{energy} ({k})"),
        (None, None) => energy,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_roi_pointer(
    ui: &Ui,
    plot_response: &egui::Response,
    plot_area: Rect,
    roi_manager: &RoiManager,
    is_visible: &impl Fn(&Roi) -> bool,
    view: &mut RoiViewState,
    x_to_px: &impl Fn(f64) -> f32,
    px_to_x: &impl Fn(f32) -> f64,
    editable: bool,
    events: &mut Vec<RoiEvent>,
    commands: &mut Vec<luracs_core::AppCommand>,
) -> (Option<String>, Option<(String, Edge)>) {
    let mut hovered_tag: Option<String> = None;
    let mut hovered_edge: Option<(String, Edge)> = None;

    let Some(pointer) = plot_response.hover_pos() else {
        return (hovered_tag, hovered_edge);
    };
    if !plot_area.contains(pointer) {
        return (hovered_tag, hovered_edge);
    }

    let hit = hit_test_rois(roi_manager.registry(), is_visible, x_to_px, pointer.x);
    if let Some((ref tag, edge_opt, _)) = hit {
        hovered_tag = Some(tag.clone());
        if let Some(edge) = edge_opt {
            hovered_edge = Some((tag.clone(), edge));
        }
    }

    if !editable {
        return (hovered_tag, hovered_edge);
    }

    update_cursor_icon(ui, &view.interaction, &hit);

    // INVARIANT: Hit-test against `press_origin` rather than `interact_pointer_pos`:
    // by the time `egui` crosses its ~6 px drag-hysteresis threshold, the current
    // pointer has often moved beyond `GRAB_PX` (6 px) from the ROI edge.
    if plot_response.drag_started_by(egui::PointerButton::Primary)
        && !view.interaction.is_active()
        && let Some(press_pos) = ui
            .input(|i| i.pointer.press_origin())
            .or_else(|| plot_response.interact_pointer_pos())
        && plot_area.contains(press_pos)
    {
        start_roi_drag(
            ui,
            plot_response,
            press_pos,
            roi_manager,
            is_visible,
            view,
            x_to_px,
            px_to_x,
            events,
            commands,
        );
    }

    if plot_response.clicked_by(egui::PointerButton::Primary) && !view.interaction.is_active() {
        match &hit {
            Some((tag, _, _)) => {
                commands.push(luracs_core::AppCommand::SelectRoi(Some(tag.clone())));
                events.push(RoiEvent::Selected(tag.clone()));
            }
            None => {
                if roi_manager.selected_roi().is_some() {
                    commands.push(luracs_core::AppCommand::SelectRoi(None));
                    events.push(RoiEvent::Deselected);
                }
            }
        }
    }

    if plot_response.secondary_clicked()
        && let Some((tag, _, _)) = &hit
        && let Some(roi) = roi_manager.get_roi(tag)
    {
        view.interaction = RoiInteraction::Editing { tag: tag.clone() };
        view.edit_draft = Some(RoiEditDraft::from_roi(roi));
    }

    (hovered_tag, hovered_edge)
}

/// Returns `(tag, edge_if_near_border, movable)`.
/// Edges take priority over interior hits so narrow ROIs remain resizable.
fn hit_test_rois(
    registry: &HashMap<String, Roi>,
    is_visible: &impl Fn(&Roi) -> bool,
    x_to_px: &impl Fn(f64) -> f32,
    px_x: f32,
) -> Option<(String, Option<Edge>, bool)> {
    let mut interior_hit: Option<(String, bool)> = None;

    for roi in registry.values().filter(|r| is_visible(r)) {
        let lo_px = x_to_px(roi.roi_bound.0);
        let hi_px = x_to_px(roi.roi_bound.1);

        let dist_lo = (px_x - lo_px).abs();
        let dist_hi = (px_x - hi_px).abs();
        if dist_lo <= GRAB_PX || dist_hi <= GRAB_PX {
            let edge = if dist_lo <= dist_hi {
                Edge::Lower
            } else {
                Edge::Upper
            };
            return Some((roi.tag.clone(), Some(edge), roi.movable));
        }
        if interior_hit.is_none() && px_x > lo_px && px_x < hi_px {
            interior_hit = Some((roi.tag.clone(), roi.movable));
        }
    }

    interior_hit.map(|(tag, movable)| (tag, None, movable))
}

fn nuclide_matches_filter(id: NuclideId, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let name_lower = id.to_name().to_lowercase();
    if name_lower.contains(query_lower) {
        return true;
    }
    let compact: String = name_lower
        .chars()
        .filter(|&c| c != '-' && c != ' ')
        .collect();
    let q_compact: String = query_lower
        .chars()
        .filter(|&c| c != '-' && c != ' ')
        .collect();
    compact.contains(&q_compact)
}

fn render_roi_bands(
    painter: &egui::Painter,
    plot_area: Rect,
    roi_manager: &RoiManager,
    is_visible: &impl Fn(&Roi) -> bool,
    view: &RoiViewState,
    hovered_edge: Option<&(String, Edge)>,
    x_to_px: &impl Fn(f64) -> f32,
) {
    let top = plot_area.top();
    let bot = plot_area.bottom();
    let selected_tag = roi_manager.selected_roi();
    let active_edge = match &view.interaction {
        RoiInteraction::DraggingEdge { tag, edge } => Some((tag.as_str(), *edge)),
        _ => None,
    };
    let tokens = crate::theme_egui::tokens_from_ctx(painter.ctx());

    // Sort visible ROIs deterministically left-to-right so overlapping labels stagger
    // consistently without frame-to-frame flicker.
    let mut visible_rois: Vec<(&Roi, f32, f32)> = roi_manager
        .registry()
        .values()
        .filter(|r| is_visible(r))
        .map(|roi| {
            let (lo, hi) = roi.roi_bound;
            (roi, x_to_px(lo), x_to_px(hi))
        })
        .collect();
    visible_rois.sort_by(|(a, a_lo, a_hi), (b, b_lo, b_hi)| {
        a_lo.min(*a_hi)
            .total_cmp(&b_lo.min(*b_hi))
            .then_with(|| a.tag.cmp(&b.tag))
    });

    let mut label_candidates: Vec<(&Roi, f32, f32, bool, Color32)> =
        Vec::with_capacity(visible_rois.len());

    for (roi, lo_px, hi_px) in visible_rois {
        let is_selected = selected_tag == Some(roi.tag.as_str());
        let line_color = if tokens.dark_mode {
            if is_selected {
                Color32::YELLOW
            } else {
                Color32::from_rgb(255, 200, 0)
            }
        } else if is_selected {
            tokens.colors.accent.strong
        } else {
            tokens.colors.status.warning
        };
        let base_width = if is_selected { 1.5 } else { 1.0 };

        use crate::theme_egui::ToEguiColor;
        let group_fill = roi_manager.get_roi_color(&roi.tag).to_egui();
        let fill_color = if is_selected || group_fill == Color32::TRANSPARENT {
            line_color.gamma_multiply(if is_selected { 0.14 } else { 0.07 })
        } else {
            group_fill
        };

        painter.rect_filled(
            Rect::from_min_max(egui::pos2(lo_px, top), egui::pos2(hi_px, bot)),
            0.0,
            fill_color,
        );

        let highlight_color = Color32::from_rgb(100, 220, 255);
        let lo_highlighted = roi.movable
            && (active_edge == Some((roi.tag.as_str(), Edge::Lower))
                || hovered_edge == Some(&(roi.tag.clone(), Edge::Lower)));
        let hi_highlighted = roi.movable
            && (active_edge == Some((roi.tag.as_str(), Edge::Upper))
                || hovered_edge == Some(&(roi.tag.clone(), Edge::Upper)));

        let lo_stroke = Stroke::new(
            if lo_highlighted { 2.5 } else { base_width },
            if lo_highlighted {
                highlight_color
            } else {
                line_color
            },
        );
        let hi_stroke = Stroke::new(
            if hi_highlighted { 2.5 } else { base_width },
            if hi_highlighted {
                highlight_color
            } else {
                line_color
            },
        );

        painter.line_segment([egui::pos2(lo_px, top), egui::pos2(lo_px, bot)], lo_stroke);
        painter.line_segment([egui::pos2(hi_px, top), egui::pos2(hi_px, bot)], hi_stroke);

        label_candidates.push((roi, lo_px, hi_px, is_selected, line_color));
    }

    // Paint ROI labels in a second pass on top of all bands so adjacent fills/edges never
    // obscure text, truncating with ellipsis when narrow and staggering overlapping labels.
    let label_font = egui::FontId::proportional(11.0);
    let badge_fill = tokens.colors.surface.panel.gamma_multiply(0.84);
    let h_pad = 4.0_f32;
    let v_pad = 2.0_f32;
    let band_inset = 2.0_f32;
    let mut occupied_label_rects: Vec<Rect> = Vec::with_capacity(label_candidates.len());

    for (roi, lo_px, hi_px, is_selected, line_color) in label_candidates {
        let vis_lo = lo_px.min(hi_px).max(plot_area.left());
        let vis_hi = lo_px.max(hi_px).min(plot_area.right());
        let max_text_width = 2.0_f32.mul_add(-(h_pad + band_inset), vis_hi - vis_lo);
        if max_text_width <= 0.0 {
            continue;
        }

        let raw_label = roi_label_text(roi);
        let measure = |s: &str| {
            painter
                .layout_no_wrap(s.to_owned(), label_font.clone(), Color32::WHITE)
                .size()
                .x
        };
        let Some(display_label) = truncate_label_to_width(&raw_label, max_text_width, &measure)
        else {
            continue;
        };

        let text_color = if is_selected {
            tokens.colors.text.primary
        } else {
            line_color
        };
        let galley = painter.layout_no_wrap(display_label, label_font.clone(), text_color);
        let badge_size = galley.size() + egui::vec2(2.0 * h_pad, 2.0 * v_pad);

        let Some(badge_rect) = place_roi_label_rect(
            vis_lo,
            vis_hi,
            plot_area,
            badge_size,
            &occupied_label_rects,
        ) else {
            continue;
        };
        occupied_label_rects.push(badge_rect);

        let badge_stroke = if is_selected {
            Stroke::new(1.0, line_color.gamma_multiply(0.75))
        } else {
            Stroke::NONE
        };
        painter.rect(
            badge_rect,
            3.0,
            badge_fill,
            badge_stroke,
            egui::StrokeKind::Inside,
        );
        painter.galley(
            badge_rect.min + egui::vec2(h_pad, v_pad),
            galley,
            text_color,
        );
    }

    if let RoiInteraction::Creating { start_x, current_x } = &view.interaction {
        let (lo, hi) = (start_x.min(*current_x), start_x.max(*current_x));
        let lo_px = x_to_px(lo);
        let hi_px = x_to_px(hi);
        let preview_color = Color32::from_rgb(100, 220, 255);
        painter.rect_filled(
            Rect::from_min_max(egui::pos2(lo_px, top), egui::pos2(hi_px, bot)),
            0.0,
            preview_color.gamma_multiply(0.18),
        );
        let preview_stroke = Stroke::new(1.5, preview_color);
        painter.line_segment(
            [egui::pos2(lo_px, top), egui::pos2(lo_px, bot)],
            preview_stroke,
        );
        painter.line_segment(
            [egui::pos2(hi_px, top), egui::pos2(hi_px, bot)],
            preview_stroke,
        );
    }
}

fn roi_label_text(roi: &Roi) -> String {
    let trimmed = roi.alias.trim();
    if trimmed.is_empty() {
        format!("{:.1} - {:.1} keV", roi.roi_bound.0, roi.roi_bound.1)
    } else {
        trimmed.to_owned()
    }
}

fn truncate_label_to_width(
    label: &str,
    max_width: f32,
    measure: &impl Fn(&str) -> f32,
) -> Option<String> {
    if max_width <= 0.0 || label.is_empty() {
        return None;
    }
    if measure(label) <= max_width {
        return Some(label.to_owned());
    }

    let boundaries: Vec<usize> = label
        .char_indices()
        .skip(1)
        .map(|(idx, _)| idx)
        .chain(std::iter::once(label.len()))
        .collect();

    let mut lo = 0_usize;
    let mut hi = boundaries.len();
    let mut best: Option<String> = None;

    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let prefix = label[..boundaries[mid]].trim_end();
        if prefix.is_empty() {
            lo = mid + 1;
            continue;
        }
        let candidate = format!("{prefix}…");
        if measure(&candidate) <= max_width {
            best = Some(candidate);
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }

    best
}

fn place_roi_label_rect(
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

    let center_x = 0.5 * (vis_lo + vis_hi);
    let x = 0.5_f32.mul_add(-badge_size.x, center_x).clamp(min_x, max_x);
    let row_step = badge_size.y + ROW_GAP;
    let max_y = plot_area.bottom() - TOP_MARGIN - badge_size.y;

    for row in 0..=occupied.len() {
        let y = (row as f32).mul_add(row_step, plot_area.top() + TOP_MARGIN);
        if y > max_y {
            break;
        }
        let candidate = Rect::from_min_size(egui::pos2(x, y), badge_size);
        let overlaps = occupied
            .iter()
            .any(|other| candidate.expand2(egui::vec2(2.0, 1.0)).intersects(*other));
        if !overlaps {
            return Some(candidate);
        }
    }

    None
}

fn render_roi_edit_modal(
    ui: &Ui,
    roi_manager: &RoiManager,
    nuclide_library: &NuclideLibrary,
    view: &mut RoiViewState,
    events: &mut Vec<RoiEvent>,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    let Some(draft) = view.edit_draft.as_mut() else {
        return;
    };

    let mut delete = false;

    let original_roi = roi_manager.get_roi(&draft.tag);
    let target_energy = original_roi
        .and_then(|r| r.fit.as_ref().map(luracs_numerics::Fit::mu))
        .filter(|v| v.is_finite())
        .unwrap_or(0.5 * (draft.roi_bound.0 + draft.roi_bound.1));

    let outcome = ModalShell::new("edit_roi_modal", "Edit ROI")
        .max_width(480.0)
        .primary_label("Apply")
        .cancel_label(Some("Cancel"))
        .show_with_footer_left(
            ui,
            |ui| {
                ui.strong(&draft.tag);
                crate::gui::widgets::Divider::horizontal().show(ui);
                form_grid(ui, "roi_edit_grid", 2, |ui| {
                    ui.label("Alias:");
                    ui.text_edit_singleline(&mut draft.alias);
                    ui.end_row();

                    let em = (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5)
                        .max(1.0);
                    ui.label("Lower bound:");
                    crate::gui::widgets::NumberField::new(&mut draft.roi_bound.0)
                        .speed(0.5)
                        .suffix(" keV")
                        .width(124.0 * em)
                        .range(0.0..=(draft.roi_bound.1 - MIN_ROI_WIDTH).max(0.0))
                        .show(ui);
                    ui.end_row();

                    ui.label("Upper bound:");
                    crate::gui::widgets::NumberField::new(&mut draft.roi_bound.1)
                        .speed(0.5)
                        .suffix(" keV")
                        .width(124.0 * em)
                        .range((draft.roi_bound.0 + MIN_ROI_WIDTH)..=f64::MAX)
                        .show(ui);
                    ui.end_row();

                    ui.label("Fit model:");
                    let fit_type_label = match draft.fit_type {
                        FitType::Gaussian => "Gaussian",
                        FitType::SkewedGaussian => "Skewed Gaussian",
                        FitType::None => "None",
                    };
                    crate::gui::widgets::CraftSelect::new("roi_edit_fit_type", fit_type_label)
                        .width(160.0)
                        .show(ui, |ui| {
                            crate::gui::widgets::CraftSelect::option_value(
                                ui,
                                &mut draft.fit_type,
                                FitType::Gaussian,
                                "Gaussian",
                            );
                            crate::gui::widgets::CraftSelect::option_value(
                                ui,
                                &mut draft.fit_type,
                                FitType::SkewedGaussian,
                                "Skewed Gaussian",
                            );
                            crate::gui::widgets::CraftSelect::option_value(
                                ui,
                                &mut draft.fit_type,
                                FitType::None,
                                "None",
                            );
                        });
                    ui.end_row();

                    ui.label("Background:");
                    crate::gui::widgets::CraftSelect::new(
                        "roi_edit_bkg_type",
                        format!("{:?}", draft.bkg_type),
                    )
                    .width(160.0)
                    .show(ui, |ui| {
                        crate::gui::widgets::CraftSelect::option_value(
                            ui,
                            &mut draft.bkg_type,
                            BkgType::Linear,
                            "Linear",
                        );
                        crate::gui::widgets::CraftSelect::option_value(
                            ui,
                            &mut draft.bkg_type,
                            BkgType::Quadratic,
                            "Quadratic",
                        );
                        crate::gui::widgets::CraftSelect::option_value(
                            ui,
                            &mut draft.bkg_type,
                            BkgType::Stepped,
                            "Stepped",
                        );
                        crate::gui::widgets::CraftSelect::option_value(
                            ui,
                            &mut draft.bkg_type,
                            BkgType::None,
                            "None",
                        );
                    });
                    ui.end_row();

                    ui.label("Bkg channels:");
                    crate::gui::widgets::NumberField::new(&mut draft.bkg_est_channels)
                        .range(1..=64)
                        .suffix(" ch")
                        .width(104.0 * em)
                        .show(ui);
                    ui.end_row();

                    ui.label("Nuclide:");
                    let is_annihilation = draft
                        .emission
                        .as_ref()
                        .is_some_and(Emission::is_annihilation);
                    let nuclide_label = draft.selected_nuclide.map_or_else(
                        || {
                            if is_annihilation {
                                "Annihilation (511 keV)".to_string()
                            } else {
                                "None".to_string()
                            }
                        },
                        NuclideId::to_name,
                    );
                    crate::gui::widgets::CraftSelect::new("roi_edit_nuclide", nuclide_label)
                        .width(180.0)
                        .popup_width(200.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.nuclide_filter)
                                    .hint_text("Filter nuclides...")
                                    .desired_width(180.0),
                            );
                            crate::gui::widgets::Divider::horizontal().show(ui);

                            let none_selected =
                                draft.selected_nuclide.is_none() && !is_annihilation;
                            if crate::gui::widgets::CraftSelect::option(ui, none_selected, "None")
                                .clicked()
                            {
                                draft.selected_nuclide = None;
                                draft.emission = None;
                                ui.close();
                            }
                            if crate::gui::widgets::CraftSelect::option(
                                ui,
                                is_annihilation,
                                "Annihilation (511 keV)",
                            )
                            .clicked()
                            {
                                draft.selected_nuclide = None;
                                draft.emission = Some(Emission::annihilation());
                                ui.close();
                            }

                            let query_lower = draft.nuclide_filter.trim().to_lowercase();

                            // Show Isotopics-selected nuclides first when present.
                            let mut prioritized: Vec<NuclideId> = nuclide_library
                                .selected()
                                .iter()
                                .copied()
                                .filter(|&id| nuclide_matches_filter(id, &query_lower))
                                .collect();
                            prioritized.sort_by_key(|id| (id.a(), id.z()));
                            if !prioritized.is_empty() {
                                crate::gui::widgets::Divider::horizontal().show(ui);
                                for id in &prioritized {
                                    let selected = draft.selected_nuclide == Some(*id);
                                    if crate::gui::widgets::CraftSelect::option(
                                        ui,
                                        selected,
                                        &id.to_name(),
                                    )
                                    .clicked()
                                    {
                                        draft.selected_nuclide = Some(*id);
                                        draft.emission = nuclide_library
                                            .get_nuclide(*id)
                                            .and_then(|n| best_emission_for_roi(n, target_energy));
                                        ui.close();
                                    }
                                }
                            }

                            let all_ids = nuclide_library.sorted_nuclide_ids(true);
                            let mut shown = 0usize;
                            let mut truncated = false;
                            let mut added_sep = false;
                            for id in all_ids {
                                if prioritized.contains(&id)
                                    || !nuclide_matches_filter(id, &query_lower)
                                {
                                    continue;
                                }
                                if shown >= MAX_NUCLIDE_COMBO_ITEMS {
                                    truncated = true;
                                    break;
                                }
                                if !added_sep {
                                    crate::gui::widgets::Divider::horizontal().show(ui);
                                    added_sep = true;
                                }
                                let selected = draft.selected_nuclide == Some(id);
                                if crate::gui::widgets::CraftSelect::option(ui, selected, &id.to_name())
                                    .clicked()
                                {
                                    draft.selected_nuclide = Some(id);
                                    draft.emission = nuclide_library
                                        .get_nuclide(id)
                                        .and_then(|n| best_emission_for_roi(n, target_energy));
                                    ui.close();
                                }
                                shown += 1;
                            }
                            if truncated {
                                crate::gui::widgets::Divider::horizontal().show(ui);
                                ui.weak("Type above to narrow results...");
                            }
                        });
                    ui.end_row();

                    ui.label("Emission:");
                    let selected_nuclide_rec = draft
                        .selected_nuclide
                        .and_then(|id| nuclide_library.get_nuclide(id));
                    let emission_label = draft.emission.as_ref().map_or_else(
                        || {
                            if selected_nuclide_rec.is_some() {
                                "None".to_string()
                            } else {
                                MISSING_VALUE.to_string()
                            }
                        },
                        format_emission_label,
                    );
                    ui.add_enabled_ui(selected_nuclide_rec.is_some(), |ui| {
                        crate::gui::widgets::CraftSelect::new("roi_edit_emission", emission_label)
                            .width(180.0)
                            .show(ui, |ui| {
                                if crate::gui::widgets::CraftSelect::option(
                                    ui,
                                    draft.emission.is_none(),
                                    "None",
                                )
                                .clicked()
                                {
                                    draft.emission = None;
                                    ui.close();
                                }
                                if let Some(nuc) = selected_nuclide_rec {
                                    for em in sorted_emissions_for_nuclide(nuc) {
                                        let is_sel = draft.emission.as_ref() == Some(&em);
                                        if crate::gui::widgets::CraftSelect::option(
                                            ui,
                                            is_sel,
                                            &format_emission_label(&em),
                                        )
                                        .clicked()
                                        {
                                            draft.emission = Some(em);
                                            ui.close();
                                        }
                                    }
                                }
                            });
                    });
                    ui.end_row();

                    ui.label("Weighting:");
                    let weight_label = match draft.weighting {
                        luracs_core::RoiWeighting::Unweighted => "Unweighted",
                        luracs_core::RoiWeighting::PoissonSigma => "Poisson (σ)",
                        luracs_core::RoiWeighting::PoissonCash => "Poisson (Cash)",
                    };
                    crate::gui::widgets::CraftSelect::new("roi_edit_weighting", weight_label)
                        .width(160.0)
                        .show(ui, |ui| {
                            crate::gui::widgets::CraftSelect::option_value(
                                ui,
                                &mut draft.weighting,
                                luracs_core::RoiWeighting::Unweighted,
                                "Unweighted",
                            );
                            crate::gui::widgets::CraftSelect::option_value(
                                ui,
                                &mut draft.weighting,
                                luracs_core::RoiWeighting::PoissonSigma,
                                "Poisson (σ)",
                            );
                            crate::gui::widgets::CraftSelect::option_value(
                                ui,
                                &mut draft.weighting,
                                luracs_core::RoiWeighting::PoissonCash,
                                "Poisson (Cash)",
                            );
                        });
                    ui.end_row();
                });

                crate::gui::widgets::Divider::horizontal().show(ui);
                ui.checkbox(&mut draft.merge, "Merge overlapping ROIs");
                ui.checkbox(&mut draft.movable, "Movable");
            },
            |ui| {
                if ui
                    .button(egui::RichText::new("Delete").color(ui.visuals().error_fg_color))
                    .clicked()
                {
                    delete = true;
                }
            },
        );

    if delete {
        if let Some(draft) = view.edit_draft.take() {
            events.push(RoiEvent::DeleteRequested(draft.tag));
        }
        view.interaction = RoiInteraction::Idle;
    } else if outcome == ModalOutcome::Confirmed {
        let original_emission = roi_manager
            .get_roi(&draft.tag)
            .and_then(|r| r.emission.clone());
        if let Some(draft) = view.edit_draft.take() {
            let lo = draft.roi_bound.0.min(draft.roi_bound.1 - MIN_ROI_WIDTH);
            let hi = draft.roi_bound.1.max(lo + MIN_ROI_WIDTH);
            commands.push(luracs_core::AppCommand::SetRoiBoundRaw {
                tag: draft.tag.clone(),
                bounds: (lo, hi),
                refit: false,
            });
            commands.push(luracs_core::AppCommand::UpdateRoiSettings {
                tag: draft.tag.clone(),
                patch: RoiSettingsPatch {
                    alias: Some(draft.alias),
                    fit_type: Some(draft.fit_type),
                    bkg_type: Some(draft.bkg_type),
                    bkg_est_channels: Some(draft.bkg_est_channels.max(1).cast_unsigned() as usize),
                    merge: Some(draft.merge),
                    movable: Some(draft.movable),
                    weighting: Some(draft.weighting),
                },
            });
            if draft.emission != original_emission {
                commands.push(luracs_core::AppCommand::SetRoiEmission {
                    tag: draft.tag.clone(),
                    emission: draft.emission,
                });
            }
            events.push(RoiEvent::SettingsUpdated(draft.tag));
        }
        view.interaction = RoiInteraction::Idle;
    } else if outcome == ModalOutcome::Cancelled {
        view.edit_draft = None;
        view.interaction = RoiInteraction::Idle;
    }
}

fn render_roi_tooltip(plot_response: &egui::Response, roi: &Roi, editable: bool) {
    let emission_line = roi
        .emission
        .as_ref()
        .map(|e| {
            let nuclide = e
                .parent_nuclide
                .as_ref()
                .map(|n| n.to_name())
                .unwrap_or_default();
            let energy = e
                .energy_kev
                .as_ref()
                .map(|q| format!("{:.1} keV", q.value.mean()))
                .unwrap_or_default();
            format!("Nuclide: {nuclide} {energy}").trim().to_string()
        })
        .unwrap_or_default();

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

fn sorted_emissions_for_nuclide(nuclide: NuclideView<'_>) -> Vec<Emission> {
    let id = nuclide.id();
    let mut list: Vec<Emission> = nuclide
        .emissions()
        .into_iter()
        .map(|e| e.to_emission(id))
        .collect();
    list.sort_by(|a, b| {
        let pa = usize::from(!a.is_photon());
        let pb = usize::from(!b.is_photon());
        let ea = emission_energy_kev(a).unwrap_or(f64::INFINITY);
        let eb = emission_energy_kev(b).unwrap_or(f64::INFINITY);
        pa.cmp(&pb).then_with(|| ea.total_cmp(&eb))
    });
    list
}

#[allow(clippy::too_many_arguments)]
fn start_roi_drag(
    ui: &Ui,
    plot_response: &egui::Response,
    press_pos: egui::Pos2,
    roi_manager: &RoiManager,
    is_visible: &impl Fn(&Roi) -> bool,
    view: &mut RoiViewState,
    x_to_px: &impl Fn(f64) -> f32,
    px_to_x: &impl Fn(f32) -> f64,
    events: &mut Vec<RoiEvent>,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    if ui.input(|i| i.modifiers.shift) {
        let start_x = px_to_x(press_pos.x);
        if start_x.is_finite() {
            let current_x = plot_response
                .interact_pointer_pos()
                .map_or(start_x, |p| px_to_x(p.x))
                .clamp(0.0, f64::MAX);
            view.interaction = RoiInteraction::Creating {
                start_x: start_x.max(0.0),
                current_x: if current_x.is_finite() {
                    current_x
                } else {
                    start_x.max(0.0)
                },
            };
        }
        return;
    }

    let start_hit = hit_test_rois(roi_manager.registry(), is_visible, x_to_px, press_pos.x);
    match start_hit {
        Some((tag, Some(edge), true)) => {
            view.interaction = RoiInteraction::DraggingEdge { tag, edge };
            if let Some(cur_pos) = plot_response.interact_pointer_pos() {
                let data_x = px_to_x(cur_pos.x);
                if data_x.is_finite() {
                    apply_drag(roi_manager, view, data_x, commands);
                }
            }
        }
        Some((tag, None, true)) => {
            let grab_x = px_to_x(press_pos.x);
            if let (true, Some(roi)) = (grab_x.is_finite(), roi_manager.get_roi(&tag)) {
                view.interaction = RoiInteraction::DraggingRegion {
                    tag,
                    grab_x,
                    initial_bound: roi.roi_bound,
                };
                if let Some(cur_pos) = plot_response.interact_pointer_pos() {
                    let data_x = px_to_x(cur_pos.x);
                    if data_x.is_finite() {
                        apply_drag(roi_manager, view, data_x, commands);
                    }
                }
            }
        }
        Some(_) => {} // ROI is locked (`movable == false`)
        None => {
            if roi_manager.selected_roi().is_some() {
                commands.push(luracs_core::AppCommand::SelectRoi(None));
                events.push(RoiEvent::Deselected);
            }
        }
    }
}

fn update_active_drag(
    plot_response: &egui::Response,
    roi_manager: &RoiManager,
    view: &mut RoiViewState,
    px_to_x: &impl Fn(f32) -> f64,
    events: &mut Vec<RoiEvent>,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    if plot_response.dragged_by(egui::PointerButton::Primary)
        && let Some(pointer) = plot_response.interact_pointer_pos()
    {
        let data_x = px_to_x(pointer.x);
        if data_x.is_finite() {
            if let RoiInteraction::Creating { current_x, .. } = &mut view.interaction {
                *current_x = data_x;
            } else {
                apply_drag(roi_manager, view, data_x, commands);
            }
        }
    }

    if plot_response.drag_stopped() {
        match &view.interaction {
            RoiInteraction::DraggingEdge { tag, .. }
            | RoiInteraction::DraggingRegion { tag, .. } => {
                events.push(RoiEvent::SettingsUpdated(tag.clone()));
            }
            RoiInteraction::Creating { start_x, current_x } => {
                let (lo, hi) = (start_x.min(*current_x), start_x.max(*current_x));
                if hi - lo >= MIN_ROI_WIDTH {
                    events.push(RoiEvent::CreateRequested { lo, hi });
                }
            }
            RoiInteraction::Idle | RoiInteraction::Editing { .. } => {}
        }
        view.interaction = RoiInteraction::Idle;
    }
}

fn update_cursor_icon(
    ui: &Ui,
    interaction: &RoiInteraction,
    hit: &Option<(String, Option<Edge>, bool)>,
) {
    match interaction {
        RoiInteraction::DraggingEdge { .. } => {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        RoiInteraction::DraggingRegion { .. } => {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        RoiInteraction::Creating { .. } => {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        _ => match hit {
            Some((_, Some(_), true)) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            Some((_, None, true)) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            _ => {}
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_shape_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        let mut texts = Vec::new();
        fn visit(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => {
                    for s in v {
                        visit(s, out);
                    }
                }
                _ => {}
            }
        }
        for cs in shapes {
            visit(&cs.shape, &mut texts);
        }
        texts
    }

    fn count_line_strokes(shapes: &[egui::epaint::ClippedShape], stroke: Stroke) -> usize {
        shapes
            .iter()
            .filter(|cs| matches!(&cs.shape, egui::Shape::LineSegment { stroke: s, .. } if *s == stroke))
            .count()
    }

    #[test]
    fn edit_roi_modal_escape_cancels_without_mutating() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        let mut mgr = RoiManager::default();
        let mut spec = luracs_core::NewRoi::new(100.0, 200.0);
        spec.alias = Some("OriginalAlias".into());
        let tag = mgr.add_roi(spec);
        let original_roi = mgr.get_roi(&tag).unwrap().clone();

        let view = RoiViewState {
            interaction: RoiInteraction::Editing { tag: tag.clone() },
            edit_draft: Some(RoiEditDraft::from_roi(&original_roi)),
            ..Default::default()
        };

        struct State {
            mgr: RoiManager,
            lib: NuclideLibrary,
            view: RoiViewState,
            events: Vec<RoiEvent>,
            commands: Vec<luracs_core::AppCommand>,
        }

        let mut harness = Harness::builder().with_context_setup(crate::app::install_craft_runtime)
            .with_size(egui::vec2(800.0, 600.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    let plot_area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
                    let resp = ui.allocate_rect(plot_area, egui::Sense::click_and_drag());
                    let ev = draw_rois(
                        ui,
                        &resp,
                        plot_area,
                        &state.mgr,
                        &state.lib,
                        None,
                        &mut state.view,
                        |x| x as f32,
                        f64::from,
                        true,
                        &mut state.commands,
                    );
                    state.events.extend(ev);
                },
                State {
                    mgr,
                    lib: NuclideLibrary::empty(),
                    view,
                    events: Vec::new(),
                    commands: Vec::new(),
                },
            );

        harness.run();
        assert!(harness.query_by_label("Edit ROI").is_some());

        // Attempt to drag the modal title bar; modal must remain non-movable.
        let before_rect = harness.get_by_label("Edit ROI").rect();
        let start = before_rect.center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(start));
        harness.input_mut().events.push(egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
        let drag_to = start + egui::vec2(80.0, 60.0);
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(drag_to));
        harness.step();
        harness.input_mut().events.push(egui::Event::PointerButton {
            pos: drag_to,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
        let after_rect = harness.get_by_label("Edit ROI").rect();
        assert!(
            (after_rect.min - before_rect.min).length() < 1.0,
            "Edit ROI modal must be non-movable: before={before_rect:?}, after={after_rect:?}"
        );

        // Mutate draft fields (including Movable checkbox) then press Escape.
        if let Some(draft) = harness.state_mut().view.edit_draft.as_mut() {
            draft.alias = "MutatedAlias".into();
            draft.roi_bound = (120.0, 220.0);
        }
        harness.get_by_label("Movable").click();
        harness.step();
        assert_eq!(
            harness.state().view.edit_draft.as_ref().map(|d| d.movable),
            Some(false),
            "clicking Movable must stage the toggled value directly on RoiEditDraft"
        );
        harness.key_press(egui::Key::Escape);
        harness.step();

        assert!(
            harness.state().view.edit_draft.is_none(),
            "Escape should close Edit ROI modal"
        );
        assert!(
            harness.state().commands.is_empty(),
            "Escape must not emit mutating commands: {:?}",
            harness.state().commands
        );
        assert!(
            harness.state().events.is_empty(),
            "Escape must not emit ROI events: {:?}",
            harness.state().events
        );
        assert_eq!(
            harness.state().mgr.get_roi(&tag).unwrap().alias,
            "OriginalAlias"
        );
        assert_eq!(
            harness.state().mgr.get_roi(&tag).unwrap().roi_bound,
            (100.0, 200.0)
        );
        assert_eq!(
            harness.state().mgr.get_roi(&tag).unwrap().movable,
            original_roi.movable
        );

        // Re-open the modal for the same tag, toggle Movable, clear `edit_draft` externally
        // (bypassing the Cancel/Apply buttons), then re-open again: `draft.movable` must
        // reset cleanly to the ROI's actual `movable` flag without stale ctx.data leaks.
        harness.state_mut().view.interaction = RoiInteraction::Editing { tag: tag.clone() };
        harness.state_mut().view.edit_draft = Some(RoiEditDraft::from_roi(&original_roi));
        harness.run();
        assert_eq!(
            harness.state().view.edit_draft.as_ref().map(|d| d.movable),
            Some(true)
        );
        harness.get_by_label("Movable").click();
        harness.step();
        assert_eq!(
            harness.state().view.edit_draft.as_ref().map(|d| d.movable),
            Some(false)
        );

        // External clear (e.g., spectrum switch or ROI refresh).
        harness.state_mut().view.edit_draft = None;
        harness.state_mut().view.interaction = RoiInteraction::Idle;
        harness.step();

        // Re-open for the same tag: movable must be back to `original_roi.movable` (`true`).
        harness.state_mut().view.interaction = RoiInteraction::Editing { tag };
        harness.state_mut().view.edit_draft = Some(RoiEditDraft::from_roi(&original_roi));
        harness.run();
        assert_eq!(
            harness.state().view.edit_draft.as_ref().map(|d| d.movable),
            Some(original_roi.movable),
            "re-opening edit_draft for the same tag after external clear must not leak stale movable state"
        );
    }

    fn has_line_stroke(shapes: &[egui::epaint::ClippedShape], stroke: Stroke) -> bool {
        count_line_strokes(shapes, stroke) > 0
    }

    fn has_rect_fill(shapes: &[egui::epaint::ClippedShape], color: Color32) -> bool {
        shapes.iter().any(|cs| match &cs.shape {
            egui::Shape::Rect(r) => r.fill == color,
            _ => false,
        })
    }

    fn make_roi(tag: &str, lo: f64, hi: f64, movable: bool, owner: Option<&str>) -> Roi {
        Roi {
            tag: tag.to_string(),
            alias: format!("Alias_{tag}"),
            spectrum: "s1".to_string(),
            roi_bound: (lo, hi),
            region_bound: (lo - 5.0, hi + 5.0),
            fit_type: FitType::None,
            bkg_type: BkgType::None,
            bkg_est_channels: 2,
            fit: None,
            roi_counts: 10.0,
            live_time: 1.0,
            emission: Some(Emission::annihilation()),
            meta: serde_json::Map::new(),
            merge: false,
            movable,
            weighting: luracs_core::RoiWeighting::Unweighted,
            owner_spectrum: owner.map(str::to_string),
        }
    }

    fn run_draw_frame(
        ctx: &egui::Context,
        raw_input: egui::RawInput,
        mgr: &mut RoiManager,
        owned: Option<&str>,
        view: &mut RoiViewState,
        editable: bool,
    ) -> (Vec<RoiEvent>, egui::FullOutput) {
        let mut events = Vec::new();
        let mut commands = Vec::new();
        let nuclide_lib = NuclideLibrary::empty();
        let mut out = ctx.run_ui(raw_input, |ui| {
            let plot_area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));
            let resp = ui.allocate_rect(plot_area, egui::Sense::click_and_drag());
            events = draw_rois(
                ui,
                &resp,
                plot_area,
                mgr,
                &nuclide_lib,
                owned,
                view,
                |x| x as f32,
                f64::from,
                editable,
                &mut commands,
            );
        });
        for cmd in commands {
            match cmd {
                luracs_core::AppCommand::SelectRoi(Some(tag)) => mgr.select_roi(&tag),
                luracs_core::AppCommand::SelectRoi(None) => mgr.clear_selection(),
                luracs_core::AppCommand::SetRoiBoundRaw { tag, bounds, .. } => {
                    mgr.set_roi_bound_raw(&tag, bounds);
                }
                _ => {}
            }
        }
        out.textures_delta.clear();
        (events, out)
    }

    #[test]
    fn test_draw_rois_active_edge_and_locked_roi() {
        let hl_stroke = Stroke::new(2.5, Color32::from_rgb(100, 220, 255));
        let screen = Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0, 300.0),
        ));

        // 1. Locked ROI (movable = false): hovering lower or upper edge must NOT highlight
        let mut mgr_locked = RoiManager::default();
        let mut spec_locked = luracs_core::NewRoi::new(50.0, 150.0);
        spec_locked.movable = false;
        mgr_locked.add_roi(spec_locked);
        let mut view_locked = RoiViewState::default();
        let ctx_locked = egui::Context::default();
        drop(run_draw_frame(
            &ctx_locked,
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            &mut mgr_locked,
            None,
            &mut view_locked,
            true,
        ));
        for edge_x in [50.0, 150.0] {
            let (_, out) = run_draw_frame(
                &ctx_locked,
                egui::RawInput {
                    screen_rect: screen,
                    events: vec![egui::Event::PointerMoved(egui::pos2(edge_x, 150.0))],
                    ..Default::default()
                },
                &mut mgr_locked,
                None,
                &mut view_locked,
                true,
            );
            assert_eq!(count_line_strokes(&out.shapes, hl_stroke), 0);
        }

        // 2. Active DraggingEdge while pointer is inside interior (no hovered_edge):
        //    must set ResizeHorizontal cursor and highlight ONLY the dragged edge.
        let mut mgr = RoiManager::default();
        let tag = mgr.add_roi(luracs_core::NewRoi::new(100.0, 200.0));
        let ctx = egui::Context::default();
        let mut view = RoiViewState::default();
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            &mut mgr,
            None,
            &mut view,
            true,
        ));

        for edge in [Edge::Lower, Edge::Upper] {
            view.interaction = RoiInteraction::DraggingEdge {
                tag: tag.clone(),
                edge,
            };
            let (_, out) = run_draw_frame(
                &ctx,
                egui::RawInput {
                    screen_rect: screen,
                    events: vec![egui::Event::PointerMoved(egui::pos2(150.0, 150.0))],
                    ..Default::default()
                },
                &mut mgr,
                None,
                &mut view,
                true,
            );
            assert_eq!(
                out.platform_output.cursor_icon,
                egui::CursorIcon::ResizeHorizontal
            );
            assert_eq!(count_line_strokes(&out.shapes, hl_stroke), 1);
        }
        // 3. Fast outward edge drag (> GRAB_PX in one step) still catches edge via press_origin
        let mut mgr_fast = RoiManager::default();
        let tag_fast = mgr_fast.add_roi(luracs_core::NewRoi::new(100.0, 200.0));
        let ctx_fast = egui::Context::default();
        let mut view_fast = RoiViewState::default();
        drop(run_draw_frame(
            &ctx_fast,
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            &mut mgr_fast,
            None,
            &mut view_fast,
            true,
        ));
        drop(run_draw_frame(
            &ctx_fast,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(99.0, 150.0)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(99.0, 150.0),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            &mut mgr_fast,
            None,
            &mut view_fast,
            true,
        ));
        // Move 19px left in a single frame (well past GRAB_PX = 6px)
        drop(run_draw_frame(
            &ctx_fast,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(80.0, 150.0))],
                ..Default::default()
            },
            &mut mgr_fast,
            None,
            &mut view_fast,
            true,
        ));
        assert!(matches!(
            view_fast.interaction,
            RoiInteraction::DraggingEdge {
                edge: Edge::Lower,
                ..
            }
        ));
        assert_eq!(
            mgr_fast.get_roi(&tag_fast).unwrap().roi_bound,
            (80.0, 200.0)
        );

        // 4. Shift+drag state (`Creating`) renders preview and emits `CreateRequested` on release
        let mut mgr_shift = RoiManager::default();
        let ctx_shift = egui::Context::default();
        let mut view_shift = RoiViewState::default();
        drop(run_draw_frame(
            &ctx_shift,
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            &mut mgr_shift,
            None,
            &mut view_shift,
            true,
        ));
        drop(run_draw_frame(
            &ctx_shift,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(120.0, 150.0)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(120.0, 150.0),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            &mut mgr_shift,
            None,
            &mut view_shift,
            true,
        ));
        view_shift.interaction = RoiInteraction::Creating {
            start_x: 120.0,
            current_x: 150.0,
        };
        let (_, out_creating) = run_draw_frame(
            &ctx_shift,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(180.0, 150.0))],
                ..Default::default()
            },
            &mut mgr_shift,
            None,
            &mut view_shift,
            true,
        );
        assert_eq!(
            out_creating.platform_output.cursor_icon,
            egui::CursorIcon::Crosshair
        );
        let (ev_shift, _) = run_draw_frame(
            &ctx_shift,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(180.0, 150.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            },
            &mut mgr_shift,
            None,
            &mut view_shift,
            true,
        );
        assert!(matches!(
            ev_shift.as_slice(),
            [RoiEvent::CreateRequested { lo, hi }] if (*lo - 120.0).abs() < 1e-6 && (*hi - 180.0).abs() < 1e-6
        ));
    }

    #[test]
    fn test_draw_rois_headless_egui() {
        let mut mgr = RoiManager::default();
        let mut spec1 = luracs_core::NewRoi::new(100.0, 200.0);
        spec1.owner_spectrum = Some("s1".to_string());
        spec1.emission = Some(Emission::annihilation());
        let tag1 = mgr.add_roi(spec1);

        // Second ROI on another spectrum ("s2") to verify owned_spectrum filtering
        let mut spec2 = luracs_core::NewRoi::new(300.0, 400.0);
        spec2.owner_spectrum = Some("s2".to_string());
        let _tag2 = mgr.add_roi(spec2);

        // Put tag1 into a 1-element group so get_roi_color returns non-transparent blue tint
        mgr.calculate_roi_groups();
        use crate::theme_egui::ToEguiColor;
        let group_color = mgr.get_roi_color(&tag1).to_egui();
        assert_ne!(group_color, Color32::TRANSPARENT);

        let mut view = RoiViewState::default();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.tooltip_delay = 0.0);
        let screen = Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0, 300.0),
        ));

        // Warm-up frame so egui registers `plot_area` for hover/click hit-testing
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                time: Some(0.0),
                events: vec![egui::Event::PointerMoved(egui::pos2(150.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        ));

        // 1. Hover interior of unselected grouped ROI -> Grab cursor, group_color fill, tooltip with Nuclide
        let (ev, out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                time: Some(1.0),
                events: vec![egui::Event::PointerMoved(egui::pos2(150.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(ev.is_empty());
        assert_eq!(out.platform_output.cursor_icon, egui::CursorIcon::Grab);
        assert!(has_rect_fill(&out.shapes, group_color));
        let hl_stroke = Stroke::new(2.5, Color32::from_rgb(100, 220, 255));
        assert!(!has_line_stroke(&out.shapes, hl_stroke));
        // Stationary frame so tooltip opens
        let (_, out_tt) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                time: Some(2.0),
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        let texts = collect_shape_texts(&out_tt.shapes);
        assert!(
            texts.iter().any(|t| t.contains("Nuclide:")),
            "texts={texts:?}"
        );

        // 2. Hover lower edge -> ResizeHorizontal cursor & highlighted lower stroke
        let (_, out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(100.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert_eq!(
            out.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal
        );
        assert!(has_line_stroke(&out.shapes, hl_stroke));

        // 3. Hover upper edge -> highlighted upper stroke
        let (_, out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(200.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(has_line_stroke(&out.shapes, hl_stroke));

        // 4. Primary click on interior -> Selected event & selected fill (YELLOW tint, not group_color)
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(150.0, 150.0)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(150.0, 150.0),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        ));
        let (ev, _out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(150.0, 150.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(matches!(ev.as_slice(), [RoiEvent::Selected(t)] if t == &tag1));
        assert_eq!(mgr.selected_roi(), Some(tag1.as_str()));
        let (_, out_selected) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(!has_rect_fill(&out_selected.shapes, group_color));

        // 4b. Primary click on empty space -> Deselected event & selection cleared
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(50.0, 150.0)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(50.0, 150.0),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        ));
        let (ev_desel, _) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(50.0, 150.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(matches!(ev_desel.as_slice(), [RoiEvent::Deselected]));
        assert!(mgr.selected_roi().is_none());

        // 5. Hovering "s2" ROI at x=350 must NOT hit when owned_spectrum = Some("s1")
        let (_, out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(350.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert_eq!(out.platform_output.cursor_icon, egui::CursorIcon::Default);

        // 6. DraggingEdge: cursor ResizeHorizontal, tooltip suppressed, editable=false blocks drag, release emits SettingsUpdated
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(98.0, 150.0)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(98.0, 150.0),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        ));
        let (_, out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(105.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(matches!(
            view.interaction,
            RoiInteraction::DraggingEdge { .. }
        ));
        assert_eq!(
            out.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal
        );
        assert!(has_line_stroke(&out.shapes, hl_stroke));
        assert!(
            !collect_shape_texts(&out.shapes)
                .iter()
                .any(|t| t.contains("Nuclide:"))
        );

        // With editable=false, active drag must NOT mutate bounds or stop interaction
        let bound_before = mgr.get_roi(&tag1).unwrap().roi_bound;
        let (ev_ro, _) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(130.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            false,
        );
        assert!(ev_ro.is_empty());
        assert_eq!(mgr.get_roi(&tag1).unwrap().roi_bound, bound_before);

        // Release drag -> SettingsUpdated
        let (ev, _) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(110.0, 150.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(matches!(ev.as_slice(), [RoiEvent::SettingsUpdated(t)] if t == &tag1));
        assert!(!view.interaction.is_active());

        // 7. DraggingRegion -> Grabbing cursor
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(150.0, 150.0)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(150.0, 150.0),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        ));
        let (_, _) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(165.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert!(matches!(
            view.interaction,
            RoiInteraction::DraggingRegion { .. }
        ));
        let (_, out) = run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(170.0, 150.0))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        );
        assert_eq!(out.platform_output.cursor_icon, egui::CursorIcon::Grabbing);
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(165.0, 150.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        ));

        // 8. Non-movable ROI edge hover must NOT highlight either edge
        let mut locked_spec = luracs_core::NewRoi::new(240.0, 280.0);
        locked_spec.owner_spectrum = Some("s1".to_string());
        locked_spec.movable = false;
        let _locked_tag = mgr.add_roi(locked_spec);
        for edge_x in [240.0, 280.0] {
            let (_, out) = run_draw_frame(
                &ctx,
                egui::RawInput {
                    screen_rect: screen,
                    events: vec![egui::Event::PointerMoved(egui::pos2(edge_x, 150.0))],
                    ..Default::default()
                },
                &mut mgr,
                Some("s1"),
                &mut view,
                true,
            );
            assert!(!has_line_stroke(&out.shapes, hl_stroke));
        }
    }

    #[test]
    fn test_hit_test_rois_and_apply_drag() {
        let mut reg = HashMap::new();
        reg.insert(
            "r1".to_string(),
            make_roi("r1", 100.0, 200.0, true, Some("s1")),
        );
        reg.insert(
            "r2".to_string(),
            make_roi("r2", 300.0, 400.0, false, Some("s2")),
        );

        let visible_s1 = |r: &Roi| r.owner_spectrum.as_deref() == Some("s1");
        let x_to_px = |x: f64| x as f32;

        // Lower edge hit
        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &x_to_px, 102.0),
            Some(("r1".to_string(), Some(Edge::Lower), true))
        );
        // Upper edge hit
        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &x_to_px, 198.0),
            Some(("r1".to_string(), Some(Edge::Upper), true))
        );
        // Interior hit
        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &x_to_px, 150.0),
            Some(("r1".to_string(), None, true))
        );
        // Filtered out ROI not hit
        assert_eq!(hit_test_rois(&reg, &visible_s1, &x_to_px, 350.0), None);
        // Miss
        assert_eq!(hit_test_rois(&reg, &visible_s1, &x_to_px, 50.0), None);

        // Narrow ROI (both edges within GRAB_PX): closer edge wins
        let mut narrow = HashMap::new();
        narrow.insert("n".to_string(), make_roi("n", 100.0, 104.0, true, None));
        assert_eq!(
            hit_test_rois(&narrow, &|_| true, &x_to_px, 103.5),
            Some(("n".to_string(), Some(Edge::Upper), true))
        );
        assert_eq!(
            hit_test_rois(&narrow, &|_| true, &x_to_px, 100.5),
            Some(("n".to_string(), Some(Edge::Lower), true))
        );

        // apply_drag tests
        let mut mgr = RoiManager::default();
        let mut spec = luracs_core::NewRoi::new(100.0, 200.0);
        spec.owner_spectrum = Some("s1".to_string());
        spec.emission = Some(Emission::annihilation());
        let tag = mgr.add_roi(spec);

        fn apply_test_drag(mgr: &mut RoiManager, view: &RoiViewState, x: f64) {
            let mut cmds = Vec::new();
            apply_drag(mgr, view, x, &mut cmds);
            for cmd in cmds {
                if let luracs_core::AppCommand::SetRoiBoundRaw { tag, bounds, .. } = cmd {
                    mgr.set_roi_bound_raw(&tag, bounds);
                }
            }
        }

        let view_lo = RoiViewState {
            interaction: RoiInteraction::DraggingEdge {
                tag: tag.clone(),
                edge: Edge::Lower,
            },
            ..Default::default()
        };
        apply_test_drag(&mut mgr, &view_lo, 120.0);
        assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (120.0, 200.0));

        let view_hi = RoiViewState {
            interaction: RoiInteraction::DraggingEdge {
                tag: tag.clone(),
                edge: Edge::Upper,
            },
            ..Default::default()
        };
        apply_test_drag(&mut mgr, &view_hi, 250.0);
        assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (120.0, 250.0));

        let view_reg = RoiViewState {
            interaction: RoiInteraction::DraggingRegion {
                tag: tag.clone(),
                grab_x: 150.0,
                initial_bound: (120.0, 250.0),
            },
            ..Default::default()
        };
        apply_test_drag(&mut mgr, &view_reg, 170.0);
        assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (140.0, 270.0));

        // Clamping to MIN_ROI_WIDTH (1e-3) on both edges
        apply_test_drag(&mut mgr, &view_lo, 500.0);
        assert_eq!(
            mgr.get_roi(&tag).unwrap().roi_bound,
            (270.0 - MIN_ROI_WIDTH, 270.0)
        );
        apply_test_drag(&mut mgr, &view_hi, 10.0);
        assert_eq!(
            mgr.get_roi(&tag).unwrap().roi_bound,
            (270.0 - MIN_ROI_WIDTH, 270.0)
        );
    }

    #[test]
    fn test_nuclide_and_emission_selector_helpers() {
        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        assert!(nuclide_matches_filter(cs137, ""));
        assert!(nuclide_matches_filter(cs137, "cs-137"));
        assert!(nuclide_matches_filter(cs137, "cs137"));
        assert!(!nuclide_matches_filter(cs137, "co60"));

        let em_lo = Emission {
            parent_nuclide: Some(cs137),
            energy_kev: Some(luracs_numerics::Quantity::new(
                32.19,
                0.01,
                luracs_numerics::Unit("keV"),
            )),
            intensity_percent: Some(luracs_numerics::Quantity::new(
                5.6,
                0.1,
                luracs_numerics::Unit("%"),
            )),
            r#type: Some(EmissionKind::XRay),
        };
        let em_hi = Emission {
            parent_nuclide: Some(cs137),
            energy_kev: Some(luracs_numerics::Quantity::new(
                661.66,
                0.01,
                luracs_numerics::Unit("keV"),
            )),
            intensity_percent: Some(luracs_numerics::Quantity::new(
                85.1,
                0.2,
                luracs_numerics::Unit("%"),
            )),
            r#type: Some(EmissionKind::Gamma),
        };
        let nuc = luracs_domain::CustomNuclide {
            nuclide: cs137,
            element: cs137.element(),
            daughters: Vec::new(),
            half_life_s: iridium::Uncertain::new(9.47e8, 1e6),
            specific_activity_bq_per_g: iridium::Uncertain::new(3.2e12, 0.0),
            citation_ref: String::new(),
            emissions: vec![em_hi.clone(), em_lo.clone()],
        };
        let view = NuclideView::Custom(&nuc);

        let sorted = sorted_emissions_for_nuclide(view);
        assert_eq!(sorted[0], em_lo);
        assert_eq!(sorted[1], em_hi);

        let best = best_emission_for_roi(view, 660.0).unwrap();
        assert_eq!(best, em_hi);

        let label = format_emission_label(&em_hi);
        assert!(label.contains("661.66 keV") && label.contains("85.10%") && label.contains('γ'));
    }

    #[test]
    fn test_roi_label_text_uses_alias_or_energy_range_fallback() {
        let mut mgr = RoiManager::default();
        let tag = mgr.add_roi(luracs_core::NewRoi::new(640.0, 680.5));
        let mut roi = mgr.get_roi(&tag).unwrap().clone();
        assert_eq!(roi_label_text(&roi), roi.alias);

        roi.alias.clear();
        assert_eq!(roi_label_text(&roi), "640.0 - 680.5 keV");

        roi.alias = "   ".to_owned();
        assert_eq!(roi_label_text(&roi), "640.0 - 680.5 keV");

        roi.alias = "  Cs-137  ".to_owned();
        assert_eq!(roi_label_text(&roi), "Cs-137");
    }

    #[test]
    fn test_truncate_label_to_width_handles_fit_ellipsis_utf8_and_narrow() {
        // Fixed 10 px per Unicode scalar value for deterministic testing.
        let measure = |s: &str| (s.chars().count() as f32) * 10.0;

        assert_eq!(
            truncate_label_to_width("Cs-137", 60.0, &measure),
            Some("Cs-137".to_owned())
        );
        assert_eq!(
            truncate_label_to_width("Cs-137 662 keV", 70.0, &measure),
            Some("Cs-137…".to_owned())
        );
        // Trailing space before ellipsis is trimmed cleanly.
        assert_eq!(
            truncate_label_to_width("Cs-137 662", 80.0, &measure),
            Some("Cs-137…".to_owned())
        );
        // Multi-byte UTF-8 characters truncate cleanly on char boundaries.
        assert_eq!(
            truncate_label_to_width("γ-peak", 40.0, &measure),
            Some("γ-p…".to_owned())
        );
        // Too narrow for at least 1 character + ellipsis -> None.
        assert_eq!(truncate_label_to_width("Cs-137", 15.0, &measure), None);
        assert_eq!(truncate_label_to_width("Cs-137", 0.0, &measure), None);
    }

    #[test]
    fn test_place_roi_label_rect_stays_inside_plot_and_staggers_overlaps() {
        let plot_area = Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(210.0, 120.0));
        let badge = egui::vec2(50.0, 16.0);

        let first = place_roi_label_rect(50.0, 150.0, plot_area, badge, &[]).unwrap();
        assert!(plot_area.contains_rect(first));
        assert!((first.center().x - 100.0).abs() < 1e-3);
        assert!((first.top() - 24.0).abs() < 1e-3);

        // Overlapping ROI at the same horizontal span staggers downward inside plot_area.
        let second = place_roi_label_rect(60.0, 140.0, plot_area, badge, &[first]).unwrap();
        assert!(plot_area.contains_rect(second));
        assert!(second.top() > first.bottom());

        // Non-overlapping ROI stays on the top row.
        let beside = place_roi_label_rect(155.0, 210.0, plot_area, badge, &[first]).unwrap();
        assert!(plot_area.contains_rect(beside));
        assert!((beside.top() - first.top()).abs() < 1e-3);
    }
}
