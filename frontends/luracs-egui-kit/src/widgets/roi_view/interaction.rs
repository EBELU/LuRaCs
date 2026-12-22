//! Pointer hit-testing, drag/resize interaction, and cursor feedback for ROI overlays.

use std::collections::HashMap;

use eframe::egui::{self, Rect, Ui};
use luracs_core::RoiManager;
use luracs_domain::{Edge, Roi, RoiEditDraft, RoiEvent, RoiInteraction, RoiViewState};

use super::{MIN_ROI_WIDTH, RoiAxisMap};

const GRAB_PX: f32 = 6.0_f32;

pub(super) struct PointerDispatchCtx<'ctx> {
    pub(super) axis: &'ctx RoiAxisMap<'ctx>,
    pub(super) commands: &'ctx mut Vec<luracs_core::AppCommand>,
    pub(super) events: &'ctx mut Vec<RoiEvent>,
    pub(super) is_visible: &'ctx dyn Fn(&Roi) -> bool,
    pub(super) plot_area: Rect,
    pub(super) plot_response: &'ctx egui::Response,
    pub(super) roi_manager: &'ctx RoiManager,
    pub(super) ui: &'ctx Ui,
    pub(super) view: &'ctx mut RoiViewState,
}

pub(super) fn apply_drag(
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

pub(super) fn handle_roi_pointer(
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
pub(super) fn hit_test_rois<F: Fn(&Roi) -> bool>(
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

pub(super) fn update_active_drag(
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
