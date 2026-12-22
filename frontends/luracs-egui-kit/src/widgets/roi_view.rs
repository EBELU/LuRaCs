//! Interactive ROI band overlay, drag/resize hit-testing, label staggering, and edit modal.

use std::collections::HashMap;
use std::fmt;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use craft_ui_widgets::display::Divider;
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, Color32, Rect, Stroke, Ui};
use iridium::{EmissionKind, NuclideId};

use super::plot_bounds::usize_to_f32;
use crate::chrome::{ModalOutcome, ModalShell};
use crate::theme_egui::{ToEguiColor as _, Tokens};
use crate::widgets::form_grid::{MISSING_VALUE, form_grid};
use luracs_core::{NuclideLibrary, RoiManager, RoiSettingsPatch};
use luracs_domain::{
    Edge, Emission, NuclideView, Roi, RoiEditDraft, RoiEvent, RoiInteraction, RoiViewState,
};
use luracs_numerics::{BkgType, FitType};

const GRAB_PX: f32 = 6.0_f32;
const MIN_ROI_WIDTH: f64 = 1e-3_f64;

/// Coordinate-mapping callbacks bridging `keV` data units and screen pixels for [`draw_rois`].
#[derive(Clone, Copy)]
pub struct RoiAxisMap<'axis> {
    /// Converts a screen X coordinate in pixels to energy in `keV`.
    pub px_to_x: &'axis dyn Fn(f32) -> f64,
    /// Converts an energy coordinate in `keV` to screen pixels.
    pub x_to_px: &'axis dyn Fn(f64) -> f32,
}

/// Read-only context and visibility configuration passed to [`draw_rois`].
#[derive(Clone, Copy)]
pub struct RoiOverlayInput<'ctx> {
    /// Whether pointer dragging, clicking, and editing are enabled.
    pub editable: bool,
    /// Nuclide reference library used by the ROI edit modal.
    pub nuclide_library: &'ctx NuclideLibrary,
    /// Spectrum name filter in tabbed mode, or `None` in combined mode.
    pub owned_spectrum: Option<&'ctx str>,
    /// Central ROI registry and selection state.
    pub roi_manager: &'ctx RoiManager,
}

struct PointerDispatchCtx<'ctx> {
    axis: &'ctx RoiAxisMap<'ctx>,
    commands: &'ctx mut Vec<luracs_core::AppCommand>,
    events: &'ctx mut Vec<RoiEvent>,
    is_visible: &'ctx dyn Fn(&Roi) -> bool,
    plot_area: Rect,
    plot_response: &'ctx egui::Response,
    roi_manager: &'ctx RoiManager,
    ui: &'ctx Ui,
    view: &'ctx mut RoiViewState,
}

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum NuclideChoice {
    Annihilation,
    None,
    Nuclide(NuclideId),
}

impl fmt::Debug for RoiAxisMap<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoiAxisMap").finish_non_exhaustive()
    }
}

impl fmt::Debug for RoiOverlayInput<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RoiOverlayInput")
            .field("editable", &self.editable)
            .field("owned_spectrum", &self.owned_spectrum)
            .finish_non_exhaustive()
    }
}

fn apply_drag(
    roi_manager: &RoiManager,
    view: &RoiViewState,
    data_x: f64,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    match &view.interaction {
        RoiInteraction::DraggingEdge { tag, edge } => {
            if let Some(roi) = roi_manager.get_roi(tag) {
                let mut bounds = roi.roi_bound;
                match edge {
                    Edge::Lower => bounds.0 = data_x.min(bounds.1 - MIN_ROI_WIDTH),
                    Edge::Upper => bounds.1 = data_x.max(bounds.0 + MIN_ROI_WIDTH),
                }
                commands.push(luracs_core::AppCommand::SetRoiBoundRaw {
                    tag: tag.clone(),
                    bounds,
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
            let new_lo = (initial_bound.0 + delta).max(0.0_f64);
            commands.push(luracs_core::AppCommand::SetRoiBoundRaw {
                tag: tag.clone(),
                bounds: (new_lo, new_lo + width),
                refit: false,
            });
        }
        RoiInteraction::Creating { .. } | RoiInteraction::Editing { .. } | RoiInteraction::Idle => {
        }
    }
}

fn apply_roi_modal_outcome(
    outcome: ModalOutcome,
    delete: bool,
    roi_manager: &RoiManager,
    view: &mut RoiViewState,
    events: &mut Vec<RoiEvent>,
    commands: &mut Vec<luracs_core::AppCommand>,
) {
    if delete {
        if let Some(draft) = view.edit_draft.take() {
            events.push(RoiEvent::DeleteRequested(draft.tag));
        }
        view.interaction = RoiInteraction::Idle;
    } else if outcome == ModalOutcome::Confirmed {
        let original_emission = view
            .edit_draft
            .as_ref()
            .and_then(|draft| roi_manager.get_roi(&draft.tag))
            .and_then(|roi| roi.emission.clone());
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
                    bkg_est_channels: Some(
                        usize::try_from(draft.bkg_est_channels.max(1_i32)).unwrap_or(1_usize),
                    ),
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

fn best_emission_for_roi(nuclide: NuclideView<'_>, target_energy: f64) -> Option<Emission> {
    let id = nuclide.id();
    let emissions = nuclide.emissions();
    let pick_closest = |photon_only: bool| -> Option<Emission> {
        emissions
            .iter()
            .copied()
            .filter(|em| !photon_only || em.is_photon())
            .filter(|em| em.energy_kev.value.is_finite())
            .min_by(|lhs, rhs| {
                (lhs.energy_kev.value - target_energy)
                    .abs()
                    .total_cmp(&(rhs.energy_kev.value - target_energy).abs())
            })
            .map(|em| em.to_emission(id))
    };
    pick_closest(true)
        .or_else(|| pick_closest(false))
        .or_else(|| emissions.first().map(|em| em.to_emission(id)))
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

/// Draws and handles pointer interaction for all ROIs visible in `plot_area`.
pub fn draw_rois(
    ui: &mut Ui,
    plot_response: &egui::Response,
    plot_area: Rect,
    input: &RoiOverlayInput<'_>,
    view: &mut RoiViewState,
    axis: &RoiAxisMap<'_>,
    commands: &mut Vec<luracs_core::AppCommand>,
) -> Vec<RoiEvent> {
    let mut events = Vec::new();
    let painter = ui.painter_at(plot_area);
    let is_visible = |roi: &Roi| -> bool {
        input
            .owned_spectrum
            .is_none_or(|owned| roi.owner_spectrum.as_deref() == Some(owned))
    };

    if input.editable && view.interaction.is_active() {
        update_active_drag(
            plot_response,
            input.roi_manager,
            view,
            axis.px_to_x,
            &mut events,
            commands,
        );
    }

    let (hovered_tag, hovered_edge) = handle_roi_pointer(
        input.editable,
        &mut PointerDispatchCtx {
            axis,
            commands,
            events: &mut events,
            is_visible: &is_visible,
            plot_area,
            plot_response,
            roi_manager: input.roi_manager,
            ui,
            view,
        },
    );

    render_roi_bands(
        &painter,
        plot_area,
        input.roi_manager,
        &is_visible,
        view,
        hovered_edge.as_ref(),
        axis.x_to_px,
    );

    if !view.interaction.is_active()
        && let Some(tag) = hovered_tag
        && let Some(roi) = input.roi_manager.get_roi(&tag)
    {
        render_roi_tooltip(plot_response, roi, input.editable);
    }

    if input.editable {
        render_roi_edit_modal(
            ui,
            input.roi_manager,
            input.nuclide_library,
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
        .map(|qty| qty.value.mean())
        .filter(|val| val.is_finite())
}

fn format_emission_label(em: &Emission) -> String {
    let energy =
        emission_energy_kev(em).map_or_else(|| "? keV".to_owned(), |val| format!("{val:.2} keV"));
    let intensity = em
        .intensity_percent
        .as_ref()
        .map(|qty| qty.value.mean())
        .filter(|val| val.is_finite());
    let kind = em.r#type.map(EmissionKind::symbol);

    match (intensity, kind) {
        (Some(pct), Some(sym)) => format!("{energy} ({pct:.2}%, {sym})"),
        (Some(pct), None) => format!("{energy} ({pct:.2}%)"),
        (None, Some(sym)) => format!("{energy} ({sym})"),
        (None, None) => energy,
    }
}

fn handle_roi_pointer(
    editable: bool,
    ctx: &mut PointerDispatchCtx<'_>,
) -> (Option<String>, Option<(String, Edge)>) {
    let mut hovered_tag: Option<String> = None;
    let mut hovered_edge: Option<(String, Edge)> = None;

    let Some(pointer) = ctx.plot_response.hover_pos() else {
        return (hovered_tag, hovered_edge);
    };
    if !ctx.plot_area.contains(pointer) {
        return (hovered_tag, hovered_edge);
    }

    let hit = hit_test_rois(
        ctx.roi_manager.registry(),
        &ctx.is_visible,
        ctx.axis.x_to_px,
        pointer.x,
    );
    if let Some((tag, edge_opt, _)) = &hit {
        hovered_tag = Some(tag.clone());
        if let Some(edge) = edge_opt {
            hovered_edge = Some((tag.clone(), *edge));
        }
    }

    if !editable {
        return (hovered_tag, hovered_edge);
    }

    update_cursor_icon(ctx.ui, &ctx.view.interaction, hit.as_ref());

    // INVARIANT: Hit-test against `press_origin` rather than `interact_pointer_pos`:
    // by the time `egui` crosses its ~6 px drag-hysteresis threshold, the current
    // pointer has often moved beyond `GRAB_PX` (6 px) from the ROI edge.
    if ctx
        .plot_response
        .drag_started_by(egui::PointerButton::Primary)
        && !ctx.view.interaction.is_active()
        && let Some(press_pos) = ctx
            .ui
            .input(|inp| inp.pointer.press_origin())
            .or_else(|| ctx.plot_response.interact_pointer_pos())
        && ctx.plot_area.contains(press_pos)
    {
        start_roi_drag(press_pos, ctx);
    }

    if ctx.plot_response.clicked_by(egui::PointerButton::Primary)
        && !ctx.view.interaction.is_active()
    {
        match &hit {
            Some((tag, _, _)) => {
                ctx.commands
                    .push(luracs_core::AppCommand::SelectRoi(Some(tag.clone())));
                ctx.events.push(RoiEvent::Selected(tag.clone()));
            }
            None => {
                if ctx.roi_manager.selected_roi().is_some() {
                    ctx.commands.push(luracs_core::AppCommand::SelectRoi(None));
                    ctx.events.push(RoiEvent::Deselected);
                }
            }
        }
    }

    if ctx.plot_response.secondary_clicked()
        && let Some((tag, _, _)) = &hit
        && let Some(roi) = ctx.roi_manager.get_roi(tag)
    {
        ctx.view.interaction = RoiInteraction::Editing { tag: tag.clone() };
        ctx.view.edit_draft = Some(RoiEditDraft::from_roi(roi));
    }

    (hovered_tag, hovered_edge)
}

/// Returns `(tag, edge_if_near_border, movable)`.
/// Edges take priority over interior hits so narrow ROIs remain resizable.
fn hit_test_rois<F: Fn(&Roi) -> bool>(
    registry: &HashMap<String, Roi>,
    is_visible: &F,
    x_to_px: &dyn Fn(f64) -> f32,
    px_x: f32,
) -> Option<(String, Option<Edge>, bool)> {
    let mut interior_hit: Option<(String, bool)> = None;

    for roi in registry.values().filter(|roi| is_visible(roi)) {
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

#[cfg(test)]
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
        .filter(|&ch| ch != '-' && ch != ' ')
        .collect();
    let q_compact: String = query_lower
        .chars()
        .filter(|&ch| ch != '-' && ch != ' ')
        .collect();
    compact.contains(&q_compact)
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

fn render_emission_selector_row(
    ui: &mut Ui,
    nuclide_library: &NuclideLibrary,
    draft: &mut RoiEditDraft,
) {
    ui.label("Emission:");
    let selected_nuclide_rec = draft
        .selected_nuclide
        .and_then(|id| nuclide_library.get_nuclide(id));
    let sorted_emissions = selected_nuclide_rec.map_or_else(Vec::new, sorted_emissions_for_nuclide);
    let mut emission_idx = draft
        .emission
        .as_ref()
        .and_then(|target| sorted_emissions.iter().position(|item| item == target));
    let mut emission_entries = vec![(None, "None".to_owned())];
    for (idx, emission) in sorted_emissions.iter().enumerate() {
        emission_entries.push((Some(idx), format_emission_label(emission)));
    }
    ui.add_enabled_ui(selected_nuclide_rec.is_some(), |ui| {
        let resp = crate::widgets::CraftSelect::pairs(
            "roi_edit_emission",
            &mut emission_idx,
            emission_entries,
        )
        .a11y_label("Emission")
        .unlisted_label(MISSING_VALUE)
        .width(180.0_f32)
        .show(ui);
        if resp.changed() {
            draft.emission = emission_idx.and_then(|idx| sorted_emissions.get(idx).cloned());
        }
    });
    ui.end_row();
}

fn render_nuclide_selector_row(
    ui: &mut Ui,
    nuclide_library: &NuclideLibrary,
    draft: &mut RoiEditDraft,
    target_energy: f64,
) {
    ui.label("Nuclide:");
    let is_annihilation = draft
        .emission
        .as_ref()
        .is_some_and(Emission::is_annihilation);
    let mut nuclide_choice = match draft.selected_nuclide {
        Some(id) => NuclideChoice::Nuclide(id),
        None if is_annihilation => NuclideChoice::Annihilation,
        None => NuclideChoice::None,
    };
    let mut nuclide_entries = vec![
        craft_ui_contract::contract::Entry::new(NuclideChoice::None, "None"),
        craft_ui_contract::contract::Entry::new(
            NuclideChoice::Annihilation,
            "Annihilation (511 keV)",
        ),
    ];
    let mut prioritized: Vec<NuclideId> = nuclide_library.selected().iter().copied().collect();
    prioritized.sort_by_key(|id| (id.a(), id.z()));
    if !prioritized.is_empty() {
        nuclide_entries.push(craft_ui_contract::contract::Entry::separator());
        for &id in &prioritized {
            nuclide_entries.push(craft_ui_contract::contract::Entry::new(
                NuclideChoice::Nuclide(id),
                id.to_name(),
            ));
        }
    }
    let mut added_sep = false;
    for id in nuclide_library.sorted_nuclide_ids(true) {
        if prioritized.contains(&id) {
            continue;
        }
        if !added_sep {
            nuclide_entries.push(craft_ui_contract::contract::Entry::separator());
            added_sep = true;
        }
        nuclide_entries.push(craft_ui_contract::contract::Entry::new(
            NuclideChoice::Nuclide(id),
            id.to_name(),
        ));
    }
    let resp =
        crate::widgets::CraftSelect::new("roi_edit_nuclide", &mut nuclide_choice, nuclide_entries)
            .a11y_label("Nuclide")
            .searchable()
            .width(180.0_f32)
            .popup_width(220.0_f32)
            .show(ui);
    if resp.changed() {
        match nuclide_choice {
            NuclideChoice::None => {
                draft.selected_nuclide = None;
                draft.emission = None;
            }
            NuclideChoice::Annihilation => {
                draft.selected_nuclide = None;
                draft.emission = Some(Emission::annihilation());
            }
            NuclideChoice::Nuclide(id) => {
                draft.selected_nuclide = Some(id);
                draft.emission = nuclide_library
                    .get_nuclide(id)
                    .and_then(|nuclide| best_emission_for_roi(nuclide, target_energy));
            }
        }
    }
    ui.end_row();
}

fn render_roi_bands<F: Fn(&Roi) -> bool>(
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

fn render_roi_edit_modal(
    ui: &mut Ui,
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
    let target_energy = roi_manager
        .get_roi(&draft.tag)
        .and_then(|roi| roi.fit.as_ref().map(luracs_numerics::Fit::mu))
        .filter(|val| val.is_finite())
        .unwrap_or_else(|| f64::midpoint(draft.roi_bound.0, draft.roi_bound.1));

    let outcome = ModalShell::new("edit_roi_modal", "Edit ROI")
        .max_width(480.0_f32)
        .primary_label("Apply")
        .cancel_label(Some("Cancel"))
        .show_with_footer_left(
            ui,
            |ui| render_roi_modal_body(ui, nuclide_library, draft, target_energy),
            |ui| {
                if Button::new("Delete")
                    .variant(Variant::look(Emphasis::Soft, Tone::Bad))
                    .show(ui)
                    .clicked()
                {
                    delete = true;
                }
            },
        );

    apply_roi_modal_outcome(outcome, delete, roi_manager, view, events, commands);
}

fn render_roi_modal_body(
    ui: &mut Ui,
    nuclide_library: &NuclideLibrary,
    draft: &mut RoiEditDraft,
    target_energy: f64,
) {
    ui.strong(&draft.tag);
    Divider::horizontal().show(ui);
    form_grid(ui, "roi_edit_grid", 2_usize, |ui| {
        ui.label("Alias:");
        TextField::new("Alias", Bind::bound(&mut draft.alias)).show(ui);
        ui.end_row();

        let em_scale =
            (crate::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5_f32).max(1.0_f32);
        ui.label("Lower bound:");
        crate::widgets::NumberField::new(&mut draft.roi_bound.0)
            .speed(0.5_f64)
            .suffix(" keV")
            .width(124.0_f32 * em_scale)
            .range(0.0_f64..=(draft.roi_bound.1 - MIN_ROI_WIDTH).max(0.0_f64))
            .show(ui);
        ui.end_row();

        ui.label("Upper bound:");
        crate::widgets::NumberField::new(&mut draft.roi_bound.1)
            .speed(0.5_f64)
            .suffix(" keV")
            .width(124.0_f32 * em_scale)
            .range((draft.roi_bound.0 + MIN_ROI_WIDTH)..=f64::MAX)
            .show(ui);
        ui.end_row();

        render_roi_model_and_bkg_rows(ui, draft, em_scale);
        render_nuclide_selector_row(ui, nuclide_library, draft, target_energy);
        render_emission_selector_row(ui, nuclide_library, draft);

        ui.label("Weighting:");
        crate::widgets::CraftSelect::pairs(
            "roi_edit_weighting",
            &mut draft.weighting,
            [
                (luracs_core::RoiWeighting::Unweighted, "Unweighted"),
                (luracs_core::RoiWeighting::PoissonSigma, "Poisson (σ)"),
                (luracs_core::RoiWeighting::PoissonCash, "Poisson (Cash)"),
            ],
        )
        .a11y_label("Weighting")
        .width(160.0_f32)
        .show(ui);
        ui.end_row();
    });

    Divider::horizontal().show(ui);
    Checkbox::new(Bind::bound(&mut draft.merge))
        .label("Merge overlapping ROIs")
        .show(ui);
    Checkbox::new(Bind::bound(&mut draft.movable))
        .label("Movable")
        .show(ui);
}

fn render_roi_model_and_bkg_rows(ui: &mut Ui, draft: &mut RoiEditDraft, em_scale: f32) {
    ui.label("Fit model:");
    crate::widgets::CraftSelect::pairs(
        "roi_edit_fit_type",
        &mut draft.fit_type,
        [
            (FitType::Gaussian, "Gaussian"),
            (FitType::SkewedGaussian, "Skewed Gaussian"),
            (FitType::Voigt, "Voigt"),
            (FitType::CrystalBall, "Crystal Ball"),
            (FitType::Hypermet, "Hypermet"),
            (FitType::None, "None"),
        ],
    )
    .a11y_label("Fit model")
    .width(160.0_f32)
    .show(ui);
    ui.end_row();

    ui.label("Background:");
    crate::widgets::CraftSelect::pairs(
        "roi_edit_bkg_type",
        &mut draft.bkg_type,
        [
            (BkgType::Linear, "Linear"),
            (BkgType::Quadratic, "Quadratic"),
            (BkgType::Stepped, "Stepped"),
            (BkgType::None, "None"),
        ],
    )
    .a11y_label("Background")
    .width(160.0_f32)
    .show(ui);
    ui.end_row();

    ui.label("Bkg channels:");
    crate::widgets::NumberField::new(&mut draft.bkg_est_channels)
        .range(1_i32..=64_i32)
        .suffix(" ch")
        .width(104.0_f32 * em_scale)
        .show(ui);
    ui.end_row();
}

fn render_roi_tooltip(plot_response: &egui::Response, roi: &Roi, editable: bool) {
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

fn roi_label_text(roi: &Roi) -> String {
    let trimmed = roi.alias.trim();
    if trimmed.is_empty() {
        format!("{:.1} - {:.1} keV", roi.roi_bound.0, roi.roi_bound.1)
    } else {
        trimmed.to_owned()
    }
}

fn sorted_emissions_for_nuclide(nuclide: NuclideView<'_>) -> Vec<Emission> {
    let id = nuclide.id();
    let mut list: Vec<Emission> = nuclide
        .emissions()
        .into_iter()
        .map(|em| em.to_emission(id))
        .collect();
    list.sort_by(|lhs, rhs| {
        let lhs_non_photon = usize::from(!lhs.is_photon());
        let rhs_non_photon = usize::from(!rhs.is_photon());
        let lhs_energy = emission_energy_kev(lhs).unwrap_or(f64::INFINITY);
        let rhs_energy = emission_energy_kev(rhs).unwrap_or(f64::INFINITY);
        lhs_non_photon
            .cmp(&rhs_non_photon)
            .then_with(|| lhs_energy.total_cmp(&rhs_energy))
    });
    list
}

fn start_roi_drag(press_pos: egui::Pos2, ctx: &mut PointerDispatchCtx<'_>) {
    if ctx.ui.input(|inp| inp.modifiers.shift) {
        let start_x = (ctx.axis.px_to_x)(press_pos.x);
        if start_x.is_finite() {
            let current_x = ctx
                .plot_response
                .interact_pointer_pos()
                .map_or(start_x, |pos| (ctx.axis.px_to_x)(pos.x))
                .clamp(0.0_f64, f64::MAX);
            ctx.view.interaction = RoiInteraction::Creating {
                start_x: start_x.max(0.0_f64),
                current_x: if current_x.is_finite() {
                    current_x
                } else {
                    start_x.max(0.0_f64)
                },
            };
        }
        return;
    }

    let start_hit = hit_test_rois(
        ctx.roi_manager.registry(),
        &ctx.is_visible,
        ctx.axis.x_to_px,
        press_pos.x,
    );
    match start_hit {
        Some((tag, Some(edge), true)) => {
            ctx.view.interaction = RoiInteraction::DraggingEdge { tag, edge };
            if let Some(cur_pos) = ctx.plot_response.interact_pointer_pos() {
                let data_x = (ctx.axis.px_to_x)(cur_pos.x);
                if data_x.is_finite() {
                    apply_drag(ctx.roi_manager, ctx.view, data_x, ctx.commands);
                }
            }
        }
        Some((tag, None, true)) => {
            let grab_x = (ctx.axis.px_to_x)(press_pos.x);
            if let (true, Some(roi)) = (grab_x.is_finite(), ctx.roi_manager.get_roi(&tag)) {
                ctx.view.interaction = RoiInteraction::DraggingRegion {
                    tag,
                    grab_x,
                    initial_bound: roi.roi_bound,
                };
                if let Some(cur_pos) = ctx.plot_response.interact_pointer_pos() {
                    let data_x = (ctx.axis.px_to_x)(cur_pos.x);
                    if data_x.is_finite() {
                        apply_drag(ctx.roi_manager, ctx.view, data_x, ctx.commands);
                    }
                }
            }
        }
        Some(_) => {} // ROI is locked (`movable == false`)
        None => {
            if ctx.roi_manager.selected_roi().is_some() {
                ctx.commands.push(luracs_core::AppCommand::SelectRoi(None));
                ctx.events.push(RoiEvent::Deselected);
            }
        }
    }
}

fn truncate_label_to_width<F: Fn(&str) -> f32>(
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

fn update_active_drag(
    plot_response: &egui::Response,
    roi_manager: &RoiManager,
    view: &mut RoiViewState,
    px_to_x: &dyn Fn(f32) -> f64,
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
    hit: Option<&(String, Option<Edge>, bool)>,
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
        RoiInteraction::Editing { .. } | RoiInteraction::Idle => match hit {
            Some((_, Some(_), true)) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            Some((_, None, true)) => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
            Some(_) | None => {}
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::plot_bounds::f64_to_f32;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    struct ModalHarnessState {
        commands: Vec<luracs_core::AppCommand>,
        events: Vec<RoiEvent>,
        lib: NuclideLibrary,
        mgr: RoiManager,
        view: RoiViewState,
    }

    fn apply_test_drag(mgr: &mut RoiManager, view: &RoiViewState, x_coord: f64) {
        let mut cmds = Vec::new();
        apply_drag(mgr, view, x_coord, &mut cmds);
        for cmd in cmds {
            if let luracs_core::AppCommand::SetRoiBoundRaw { tag, bounds, .. } = cmd {
                mgr.set_roi_bound_raw(&tag, bounds);
            }
        }
    }

    fn collect_shape_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn visit(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text_shape) => out.push(text_shape.galley.text().to_owned()),
                egui::Shape::Vec(items) => {
                    for item in items {
                        visit(item, out);
                    }
                }
                egui::Shape::Noop
                | egui::Shape::Circle(_)
                | egui::Shape::LineSegment { .. }
                | egui::Shape::Path(_)
                | egui::Shape::Rect(_)
                | egui::Shape::Mesh(_)
                | egui::Shape::QuadraticBezier(_)
                | egui::Shape::CubicBezier(_)
                | egui::Shape::Ellipse(_)
                | egui::Shape::PaintChunk(_)
                | egui::Shape::Band(_)
                | egui::Shape::Clear(_)
                | egui::Shape::Callback(_) => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in shapes {
            visit(&clipped.shape, &mut texts);
        }
        texts
    }

    fn count_line_strokes(shapes: &[egui::epaint::ClippedShape], stroke: Stroke) -> usize {
        shapes
            .iter()
            .filter(
                |clipped| matches!(&clipped.shape, egui::Shape::LineSegment { stroke: seg_stroke, .. } if *seg_stroke == stroke),
            )
            .count()
    }

    fn has_line_stroke(shapes: &[egui::epaint::ClippedShape], stroke: Stroke) -> bool {
        count_line_strokes(shapes, stroke) > 0_usize
    }

    fn has_rect_fill(shapes: &[egui::epaint::ClippedShape], color: Color32) -> bool {
        shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect_shape) => rect_shape.fill == color,
            egui::Shape::Noop
            | egui::Shape::Vec(_)
            | egui::Shape::Circle(_)
            | egui::Shape::LineSegment { .. }
            | egui::Shape::Path(_)
            | egui::Shape::Text(_)
            | egui::Shape::Mesh(_)
            | egui::Shape::QuadraticBezier(_)
            | egui::Shape::CubicBezier(_)
            | egui::Shape::Ellipse(_)
            | egui::Shape::PaintChunk(_)
            | egui::Shape::Band(_)
            | egui::Shape::Clear(_)
            | egui::Shape::Callback(_) => false,
        })
    }

    fn make_roi(tag: &str, lo: f64, hi: f64, movable: bool, owner: Option<&str>) -> Roi {
        Roi {
            tag: tag.to_owned(),
            alias: format!("Alias_{tag}"),
            spectrum: "s1".to_owned(),
            roi_bound: (lo, hi),
            region_bound: (lo - 5.0_f64, hi + 5.0_f64),
            fit_type: FitType::None,
            bkg_type: BkgType::None,
            bkg_est_channels: 2_i32,
            fit: None,
            roi_counts: 10.0_f64,
            live_time: 1.0_f64,
            emission: Some(Emission::annihilation()),
            meta: serde_json::Map::new(),
            merge: false,
            movable,
            weighting: luracs_core::RoiWeighting::Unweighted,
            owner_spectrum: owner.map(str::to_owned),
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
            let plot_area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0_f32, 300.0_f32));
            let resp = ui.allocate_rect(plot_area, egui::Sense::click_and_drag());
            let input = RoiOverlayInput {
                editable,
                nuclide_library: &nuclide_lib,
                owned_spectrum: owned,
                roi_manager: mgr,
            };
            let axis = RoiAxisMap {
                px_to_x: &f64::from,
                x_to_px: &f64_to_f32,
            };
            events = draw_rois(ui, &resp, plot_area, &input, view, &axis, &mut commands);
        });
        for cmd in commands {
            if let luracs_core::AppCommand::SelectRoi(Some(tag)) = cmd {
                mgr.select_roi(&tag);
            } else if matches!(cmd, luracs_core::AppCommand::SelectRoi(None)) {
                mgr.clear_selection();
            } else if let luracs_core::AppCommand::SetRoiBoundRaw { tag, bounds, .. } = cmd {
                mgr.set_roi_bound_raw(&tag, bounds);
            }
        }
        out.textures_delta.clear();
        (events, out)
    }

    fn assert_dragging_edge_and_locked_ro_blocking(
        ctx: &egui::Context,
        screen: Option<Rect>,
        mgr: &mut RoiManager,
        view: &mut RoiViewState,
        tag1: &str,
        hl_stroke: Stroke,
    ) {
        let (_, out_other) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(350.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert_eq!(
            out_other.platform_output.cursor_icon,
            egui::CursorIcon::Default
        );

        drop(run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(98.0_f32, 150.0_f32)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(98.0_f32, 150.0_f32),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        ));
        let (_, out_drag) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(105.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(matches!(
            view.interaction,
            RoiInteraction::DraggingEdge { .. }
        ));
        assert_eq!(
            out_drag.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal
        );
        assert!(has_line_stroke(&out_drag.shapes, hl_stroke));
        assert!(
            !collect_shape_texts(&out_drag.shapes)
                .iter()
                .any(|txt| txt.contains("Nuclide:"))
        );

        let bound_before = mgr.get_roi(tag1).unwrap().roi_bound;
        let (ev_ro, _) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(130.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            false,
        );
        assert!(ev_ro.is_empty());
        assert_eq!(mgr.get_roi(tag1).unwrap().roi_bound, bound_before);

        let (ev_rel, _) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(110.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(matches!(ev_rel.as_slice(), [RoiEvent::SettingsUpdated(tag)] if tag == tag1));
        assert!(!view.interaction.is_active());
    }

    fn assert_dragging_region_and_locked_edges(
        ctx: &egui::Context,
        screen: Option<Rect>,
        mgr: &mut RoiManager,
        view: &mut RoiViewState,
        hl_stroke: Stroke,
    ) {
        drop(run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(150.0_f32, 150.0_f32),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        ));
        drop(run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(165.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        ));
        assert!(matches!(
            view.interaction,
            RoiInteraction::DraggingRegion { .. }
        ));
        let (_, out_grab) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(170.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert_eq!(
            out_grab.platform_output.cursor_icon,
            egui::CursorIcon::Grabbing
        );
        drop(run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(165.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        ));

        let mut locked_spec = luracs_core::NewRoi::new(240.0_f64, 280.0_f64);
        locked_spec.owner_spectrum = Some("s1".to_owned());
        locked_spec.movable = false;
        let _locked_tag = mgr.add_roi(locked_spec);
        for edge_x in [240.0_f32, 280.0_f32] {
            let (_, out_locked) = run_draw_frame(
                ctx,
                egui::RawInput {
                    screen_rect: screen,
                    events: vec![egui::Event::PointerMoved(egui::pos2(edge_x, 150.0_f32))],
                    ..Default::default()
                },
                mgr,
                Some("s1"),
                view,
                true,
            );
            assert!(!has_line_stroke(&out_locked.shapes, hl_stroke));
        }
    }

    fn assert_fast_edge_drag(screen: Option<Rect>) {
        let mut mgr_fast = RoiManager::default();
        let tag_fast = mgr_fast.add_roi(luracs_core::NewRoi::new(100.0_f64, 200.0_f64));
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
                    egui::Event::PointerMoved(egui::pos2(99.0_f32, 150.0_f32)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(99.0_f32, 150.0_f32),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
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
                events: vec![egui::Event::PointerMoved(egui::pos2(80.0_f32, 150.0_f32))],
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
            (80.0_f64, 200.0_f64)
        );
    }

    fn assert_hover_edge_and_tooltip(
        ctx: &egui::Context,
        screen: Option<Rect>,
        mgr: &mut RoiManager,
        view: &mut RoiViewState,
        group_color: Color32,
        hl_stroke: Stroke,
    ) {
        let (ev_hover, out_hover) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                time: Some(1.0_f64),
                events: vec![egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(ev_hover.is_empty());
        assert_eq!(
            out_hover.platform_output.cursor_icon,
            egui::CursorIcon::Grab
        );
        assert!(has_rect_fill(&out_hover.shapes, group_color));
        assert!(!has_line_stroke(&out_hover.shapes, hl_stroke));

        let (_, out_tt) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                time: Some(2.0_f64),
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        let texts = collect_shape_texts(&out_tt.shapes);
        assert!(
            texts.iter().any(|txt| txt.contains("Nuclide:")),
            "texts={texts:?}"
        );

        let (_, out_lo) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(100.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert_eq!(
            out_lo.platform_output.cursor_icon,
            egui::CursorIcon::ResizeHorizontal
        );
        assert!(has_line_stroke(&out_lo.shapes, hl_stroke));

        let (_, out_hi) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(200.0_f32, 150.0_f32))],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(has_line_stroke(&out_hi.shapes, hl_stroke));
    }

    fn assert_modal_non_movable_and_escape(
        harness: &mut Harness<'_, ModalHarnessState>,
        tag: &str,
        original_roi: &Roi,
    ) {
        let before_rect = harness
            .get_by_role_and_label(egui::accesskit::Role::Heading, "Edit ROI")
            .rect();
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
        let drag_to = egui::pos2(start.x + 80.0_f32, start.y + 60.0_f32);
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
        let after_rect = harness
            .get_by_role_and_label(egui::accesskit::Role::Heading, "Edit ROI")
            .rect();
        assert!(
            (after_rect.min.x - before_rect.min.x).hypot(after_rect.min.y - before_rect.min.y)
                < 1.0_f32,
            "Edit ROI modal must be non-movable: before={before_rect:?}, after={after_rect:?}"
        );

        if let Some(draft) = harness.state_mut().view.edit_draft.as_mut() {
            draft.alias = "MutatedAlias".into();
            draft.roi_bound = (120.0_f64, 220.0_f64);
        }
        harness.get_by_label("Movable").click();
        harness.step();
        assert_eq!(
            harness
                .state()
                .view
                .edit_draft
                .as_ref()
                .map(|draft| draft.movable),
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
            harness.state().mgr.get_roi(tag).unwrap().alias,
            "OriginalAlias"
        );
        assert_eq!(
            harness.state().mgr.get_roi(tag).unwrap().roi_bound,
            (100.0_f64, 200.0_f64)
        );
        assert_eq!(
            harness.state().mgr.get_roi(tag).unwrap().movable,
            original_roi.movable
        );
    }

    fn assert_selection_and_deselection(
        ctx: &egui::Context,
        screen: Option<Rect>,
        mgr: &mut RoiManager,
        view: &mut RoiViewState,
        tag1: &str,
        group_color: Color32,
    ) {
        drop(run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(150.0_f32, 150.0_f32),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        ));
        let (ev_sel, _) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(150.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(matches!(ev_sel.as_slice(), [RoiEvent::Selected(tag)] if tag == tag1));
        assert_eq!(mgr.selected_roi(), Some(tag1));
        let (_, out_selected) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(!has_rect_fill(&out_selected.shapes, group_color));

        drop(run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(50.0_f32, 150.0_f32)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(50.0_f32, 150.0_f32),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        ));
        let (ev_desel, _) = run_draw_frame(
            ctx,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerButton {
                    pos: egui::pos2(50.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..Default::default()
            },
            mgr,
            Some("s1"),
            view,
            true,
        );
        assert!(matches!(ev_desel.as_slice(), [RoiEvent::Deselected]));
        assert!(mgr.selected_roi().is_none());
    }

    fn assert_shift_create_preview_and_emit(screen: Option<Rect>) {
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
                    egui::Event::PointerMoved(egui::pos2(120.0_f32, 150.0_f32)),
                    egui::Event::PointerButton {
                        pos: egui::pos2(120.0_f32, 150.0_f32),
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::default(),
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
            start_x: 120.0_f64,
            current_x: 150.0_f64,
        };
        let (_, out_creating) = run_draw_frame(
            &ctx_shift,
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::PointerMoved(egui::pos2(180.0_f32, 150.0_f32))],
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
                    pos: egui::pos2(180.0_f32, 150.0_f32),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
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
            [RoiEvent::CreateRequested { lo, hi }]
                if (*lo - 120.0_f64).abs() < 1e-6_f64 && (*hi - 180.0_f64).abs() < 1e-6_f64
        ));
    }

    #[test]
    fn draw_rois_active_edge_and_locked_roi() {
        let hl_stroke = Stroke::new(2.5_f32, Color32::from_rgb(100_u8, 220_u8, 255_u8));
        let screen = Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0_f32, 300.0_f32),
        ));

        // 1. Locked ROI (movable = false): hovering lower or upper edge must NOT highlight
        let mut mgr_locked = RoiManager::default();
        let mut spec_locked = luracs_core::NewRoi::new(50.0_f64, 150.0_f64);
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
        for edge_x in [50.0_f32, 150.0_f32] {
            let (_, out) = run_draw_frame(
                &ctx_locked,
                egui::RawInput {
                    screen_rect: screen,
                    events: vec![egui::Event::PointerMoved(egui::pos2(edge_x, 150.0_f32))],
                    ..Default::default()
                },
                &mut mgr_locked,
                None,
                &mut view_locked,
                true,
            );
            assert_eq!(count_line_strokes(&out.shapes, hl_stroke), 0_usize);
        }

        // 2. Active DraggingEdge while pointer is inside interior (no hovered_edge)
        let mut mgr = RoiManager::default();
        let tag = mgr.add_roi(luracs_core::NewRoi::new(100.0_f64, 200.0_f64));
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
                    events: vec![egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32))],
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
            assert_eq!(count_line_strokes(&out.shapes, hl_stroke), 1_usize);
        }

        assert_fast_edge_drag(screen);
        assert_shift_create_preview_and_emit(screen);
    }

    #[test]
    fn draw_rois_headless_egui() {
        let mut mgr = RoiManager::default();
        let mut spec1 = luracs_core::NewRoi::new(100.0_f64, 200.0_f64);
        spec1.owner_spectrum = Some("s1".to_owned());
        spec1.emission = Some(Emission::annihilation());
        let tag1 = mgr.add_roi(spec1);

        // Second ROI on another spectrum ("s2") to verify owned_spectrum filtering
        let mut spec2 = luracs_core::NewRoi::new(300.0_f64, 400.0_f64);
        spec2.owner_spectrum = Some("s2".to_owned());
        let _tag2 = mgr.add_roi(spec2);

        drop(mgr.calculate_roi_groups());
        let group_color = mgr.get_roi_color(&tag1).to_egui();
        assert_ne!(group_color, Color32::TRANSPARENT);

        let mut view = RoiViewState::default();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.interaction.tooltip_delay = 0.0_f32);
        let screen = Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0_f32, 300.0_f32),
        ));

        // Warm-up frame so egui registers `plot_area` for hover/click hit-testing
        drop(run_draw_frame(
            &ctx,
            egui::RawInput {
                screen_rect: screen,
                time: Some(0.0_f64),
                events: vec![egui::Event::PointerMoved(egui::pos2(150.0_f32, 150.0_f32))],
                ..Default::default()
            },
            &mut mgr,
            Some("s1"),
            &mut view,
            true,
        ));

        let hl_stroke = Stroke::new(2.5_f32, Color32::from_rgb(100_u8, 220_u8, 255_u8));
        assert_hover_edge_and_tooltip(&ctx, screen, &mut mgr, &mut view, group_color, hl_stroke);
        assert_selection_and_deselection(&ctx, screen, &mut mgr, &mut view, &tag1, group_color);
        assert_dragging_edge_and_locked_ro_blocking(
            &ctx, screen, &mut mgr, &mut view, &tag1, hl_stroke,
        );
        assert_dragging_region_and_locked_edges(&ctx, screen, &mut mgr, &mut view, hl_stroke);
    }

    #[test]
    fn edit_roi_modal_escape_cancels_without_mutating() {
        let mut mgr = RoiManager::default();
        let mut spec = luracs_core::NewRoi::new(100.0_f64, 200.0_f64);
        spec.alias = Some("OriginalAlias".into());
        let tag = mgr.add_roi(spec);
        let original_roi = mgr.get_roi(&tag).unwrap().clone();

        let view = RoiViewState {
            interaction: RoiInteraction::Editing { tag: tag.clone() },
            edit_draft: Some(RoiEditDraft::from_roi(&original_roi)),
            ..Default::default()
        };

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(800.0_f32, 600.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut ModalHarnessState| {
                    let plot_area =
                        Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0_f32, 600.0_f32));
                    let resp = ui.allocate_rect(plot_area, egui::Sense::click_and_drag());
                    let input = RoiOverlayInput {
                        editable: true,
                        nuclide_library: &state.lib,
                        owned_spectrum: None,
                        roi_manager: &state.mgr,
                    };
                    let axis = RoiAxisMap {
                        px_to_x: &f64::from,
                        x_to_px: &f64_to_f32,
                    };
                    let ev = draw_rois(
                        ui,
                        &resp,
                        plot_area,
                        &input,
                        &mut state.view,
                        &axis,
                        &mut state.commands,
                    );
                    state.events.extend(ev);
                },
                ModalHarnessState {
                    commands: Vec::new(),
                    events: Vec::new(),
                    lib: NuclideLibrary::empty(),
                    mgr,
                    view,
                },
            );

        harness.run();
        assert!(
            harness
                .query_by_role_and_label(egui::accesskit::Role::Dialog, "Edit ROI")
                .is_some()
        );

        assert_modal_non_movable_and_escape(&mut harness, &tag, &original_roi);
        verify_modal_reopen_resets_movable(&mut harness, tag, &original_roi);
    }

    #[test]
    fn hit_test_rois_and_apply_drag() {
        let mut reg = HashMap::new();
        reg.insert(
            "r1".to_owned(),
            make_roi("r1", 100.0_f64, 200.0_f64, true, Some("s1")),
        );
        reg.insert(
            "r2".to_owned(),
            make_roi("r2", 300.0_f64, 400.0_f64, false, Some("s2")),
        );

        let visible_s1 = |roi: &Roi| roi.owner_spectrum.as_deref() == Some("s1");

        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &f64_to_f32, 102.0_f32),
            Some(("r1".to_owned(), Some(Edge::Lower), true))
        );
        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &f64_to_f32, 198.0_f32),
            Some(("r1".to_owned(), Some(Edge::Upper), true))
        );
        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &f64_to_f32, 150.0_f32),
            Some(("r1".to_owned(), None, true))
        );
        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &f64_to_f32, 350.0_f32),
            None
        );
        assert_eq!(
            hit_test_rois(&reg, &visible_s1, &f64_to_f32, 50.0_f32),
            None
        );

        // Narrow ROI (both edges within GRAB_PX): closer edge wins
        let mut narrow = HashMap::new();
        narrow.insert(
            "n".to_owned(),
            make_roi("n", 100.0_f64, 104.0_f64, true, None),
        );
        assert_eq!(
            hit_test_rois(&narrow, &|_| true, &f64_to_f32, 103.5_f32),
            Some(("n".to_owned(), Some(Edge::Upper), true))
        );
        assert_eq!(
            hit_test_rois(&narrow, &|_| true, &f64_to_f32, 100.5_f32),
            Some(("n".to_owned(), Some(Edge::Lower), true))
        );

        let mut mgr = RoiManager::default();
        let mut spec = luracs_core::NewRoi::new(100.0_f64, 200.0_f64);
        spec.owner_spectrum = Some("s1".to_owned());
        spec.emission = Some(Emission::annihilation());
        let tag = mgr.add_roi(spec);

        let view_lo = RoiViewState {
            interaction: RoiInteraction::DraggingEdge {
                tag: tag.clone(),
                edge: Edge::Lower,
            },
            ..Default::default()
        };
        apply_test_drag(&mut mgr, &view_lo, 120.0_f64);
        assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (120.0_f64, 200.0_f64));

        let view_hi = RoiViewState {
            interaction: RoiInteraction::DraggingEdge {
                tag: tag.clone(),
                edge: Edge::Upper,
            },
            ..Default::default()
        };
        apply_test_drag(&mut mgr, &view_hi, 250.0_f64);
        assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (120.0_f64, 250.0_f64));

        let view_reg = RoiViewState {
            interaction: RoiInteraction::DraggingRegion {
                tag: tag.clone(),
                grab_x: 150.0_f64,
                initial_bound: (120.0_f64, 250.0_f64),
            },
            ..Default::default()
        };
        apply_test_drag(&mut mgr, &view_reg, 170.0_f64);
        assert_eq!(mgr.get_roi(&tag).unwrap().roi_bound, (140.0_f64, 270.0_f64));

        // Clamping to MIN_ROI_WIDTH (1e-3) on both edges
        apply_test_drag(&mut mgr, &view_lo, 500.0_f64);
        assert_eq!(
            mgr.get_roi(&tag).unwrap().roi_bound,
            (270.0_f64 - MIN_ROI_WIDTH, 270.0_f64)
        );
        apply_test_drag(&mut mgr, &view_hi, 10.0_f64);
        assert_eq!(
            mgr.get_roi(&tag).unwrap().roi_bound,
            (270.0_f64 - MIN_ROI_WIDTH, 270.0_f64)
        );
    }

    #[test]
    fn nuclide_and_emission_selector_helpers() {
        let cs137 = NuclideId::from_name("Cs-137").unwrap();
        assert!(nuclide_matches_filter(cs137, ""));
        assert!(nuclide_matches_filter(cs137, "cs-137"));
        assert!(nuclide_matches_filter(cs137, "cs137"));
        assert!(!nuclide_matches_filter(cs137, "co60"));

        let em_lo = Emission {
            parent_nuclide: Some(cs137),
            energy_kev: Some(luracs_numerics::Quantity::new(
                32.19_f64,
                0.01_f64,
                luracs_numerics::Unit("keV"),
            )),
            intensity_percent: Some(luracs_numerics::Quantity::new(
                5.6_f64,
                0.1_f64,
                luracs_numerics::Unit("%"),
            )),
            r#type: Some(EmissionKind::XRay),
        };
        let em_hi = Emission {
            parent_nuclide: Some(cs137),
            energy_kev: Some(luracs_numerics::Quantity::new(
                661.66_f64,
                0.01_f64,
                luracs_numerics::Unit("keV"),
            )),
            intensity_percent: Some(luracs_numerics::Quantity::new(
                85.1_f64,
                0.2_f64,
                luracs_numerics::Unit("%"),
            )),
            r#type: Some(EmissionKind::Gamma),
        };
        let nuc = luracs_domain::CustomNuclide {
            nuclide: cs137,
            element: cs137.element(),
            daughters: Vec::new(),
            half_life_s: iridium::Uncertain::new(9.47e8_f64, 1e6_f64),
            specific_activity_bq_per_g: iridium::Uncertain::new(3.2e12_f64, 0.0_f64),
            citation_ref: String::new(),
            emissions: vec![em_hi.clone(), em_lo.clone()],
        };
        let view = NuclideView::Custom(&nuc);

        let sorted = sorted_emissions_for_nuclide(view);
        assert_eq!(sorted.first(), Some(&em_lo));
        assert_eq!(sorted.get(1_usize), Some(&em_hi));

        let best = best_emission_for_roi(view, 660.0_f64).unwrap();
        assert_eq!(best, em_hi);

        let label = format_emission_label(&em_hi);
        assert!(label.contains("661.66 keV") && label.contains("85.10%") && label.contains('γ'));
    }

    #[test]
    fn place_roi_label_rect_stays_inside_plot_and_staggers_overlaps() {
        let plot_area = Rect::from_min_max(
            egui::pos2(10.0_f32, 20.0_f32),
            egui::pos2(210.0_f32, 120.0_f32),
        );
        let badge = egui::vec2(50.0_f32, 16.0_f32);

        let first = place_roi_label_rect(50.0_f32, 150.0_f32, plot_area, badge, &[]).unwrap();
        assert!(plot_area.contains_rect(first));
        assert!((first.center().x - 100.0_f32).abs() < 1e-3_f32);
        assert!((first.top() - 24.0_f32).abs() < 1e-3_f32);

        // Overlapping ROI at the same horizontal span staggers downward inside plot_area.
        let second = place_roi_label_rect(60.0_f32, 140.0_f32, plot_area, badge, &[first]).unwrap();
        assert!(plot_area.contains_rect(second));
        assert!(second.top() > first.bottom());

        // Non-overlapping ROI stays on the top row.
        let beside =
            place_roi_label_rect(155.0_f32, 210.0_f32, plot_area, badge, &[first]).unwrap();
        assert!(plot_area.contains_rect(beside));
        assert!((beside.top() - first.top()).abs() < 1e-3_f32);
    }

    #[test]
    fn roi_label_text_uses_alias_or_energy_range_fallback() {
        let mut mgr = RoiManager::default();
        let tag = mgr.add_roi(luracs_core::NewRoi::new(640.0_f64, 680.5_f64));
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
    fn truncate_label_to_width_handles_fit_ellipsis_utf8_and_narrow() {
        // Fixed 10 px per Unicode scalar value for deterministic testing.
        let measure = |text: &str| usize_to_f32(text.chars().count()) * 10.0_f32;

        assert_eq!(
            truncate_label_to_width("Cs-137", 60.0_f32, &measure),
            Some("Cs-137".to_owned())
        );
        assert_eq!(
            truncate_label_to_width("Cs-137 662 keV", 70.0_f32, &measure),
            Some("Cs-137…".to_owned())
        );
        // Trailing space before ellipsis is trimmed cleanly.
        assert_eq!(
            truncate_label_to_width("Cs-137 662", 80.0_f32, &measure),
            Some("Cs-137…".to_owned())
        );
        // Multi-byte UTF-8 characters truncate cleanly on char boundaries.
        assert_eq!(
            truncate_label_to_width("γ-peak", 40.0_f32, &measure),
            Some("γ-p…".to_owned())
        );
        // Too narrow for at least 1 character + ellipsis -> None.
        assert_eq!(truncate_label_to_width("Cs-137", 15.0_f32, &measure), None);
        assert_eq!(truncate_label_to_width("Cs-137", 0.0_f32, &measure), None);
    }

    fn verify_modal_reopen_resets_movable(
        harness: &mut Harness<'_, ModalHarnessState>,
        tag: String,
        original_roi: &Roi,
    ) {
        harness.state_mut().view.interaction = RoiInteraction::Editing { tag: tag.clone() };
        harness.state_mut().view.edit_draft = Some(RoiEditDraft::from_roi(original_roi));
        harness.run();
        assert_eq!(
            harness
                .state()
                .view
                .edit_draft
                .as_ref()
                .map(|draft| draft.movable),
            Some(true)
        );
        harness.get_by_label("Movable").click();
        harness.step();
        assert_eq!(
            harness
                .state()
                .view
                .edit_draft
                .as_ref()
                .map(|draft| draft.movable),
            Some(false)
        );

        // External clear (e.g., spectrum switch or ROI refresh).
        harness.state_mut().view.edit_draft = None;
        harness.state_mut().view.interaction = RoiInteraction::Idle;
        harness.step();

        // Re-open for the same tag: movable must be back to `original_roi.movable` (`true`).
        harness.state_mut().view.interaction = RoiInteraction::Editing { tag };
        harness.state_mut().view.edit_draft = Some(RoiEditDraft::from_roi(original_roi));
        harness.run();
        assert_eq!(
            harness
                .state()
                .view
                .edit_draft
                .as_ref()
                .map(|draft| draft.movable),
            Some(original_roi.movable),
            "re-opening edit_draft for the same tag after external clear must not leak stale movable state"
        );
    }
}
