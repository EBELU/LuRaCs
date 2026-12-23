//! Interactive spectrogram ROI band rendering, drag/resize handling, and the
//! time-selector range strip.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Color32};

use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::{AppCommand, SpectrogramManager};
use luracs_domain::Edge;
use luracs_egui_kit::events::SpectrogramCommand;

use super::helpers::{compute_sg_roi_drag_bounds, hit_test_sg_rois};
use super::{
    EditRoiDialogState, MIN_SG_ROI_WIDTH, ROI_GRAB_PX, SgRoiInteraction, SgRoiPlot,
    SpectrogramScreen, TIME_SELECTOR_GRAB_PX,
};

#[derive(Clone, Copy)]
pub(super) struct RoiOverlayContext<'ctx> {
    pub(super) blocked_y_pixels: &'ctx [f32],
    pub(super) plot_kind: SgRoiPlot,
    pub(super) x_bounds: (f64, f64),
}

impl SpectrogramScreen {
    fn draw_roi_bands(
        &self,
        plot_kind: SgRoiPlot,
        spectrogram_manager: &SpectrogramManager,
        hit: Option<&(String, Option<Edge>)>,
        transform: &rsplot::Transform,
        ui: &egui::Ui,
    ) {
        let area = transform.area;
        let painter = ui.painter().with_clip_rect(area);
        let active_edge =
            if let SgRoiInteraction::DraggingEdge { tag, edge, .. } = &self.roi_interaction {
                Some((tag.as_str(), *edge))
            } else {
                None
            };
        let hovered_edge =
            hit.and_then(|(tag, edge)| edge.map(|edge_val| (tag.as_str(), edge_val)));

        let mut roi_tags: Vec<&String> = spectrogram_manager.roi_registry.keys().collect();
        roi_tags.sort();

        for tag in roi_tags {
            let Some(roi) = spectrogram_manager.roi_registry.get(tag) else {
                continue;
            };
            let (raw_lo, raw_hi) = self
                .roi_interaction
                .live_override_for(tag)
                .unwrap_or(roi.e_region);
            let px0 = transform.data_to_pixel(raw_lo.min(raw_hi), 0.0_f64).x;
            let px1 = transform.data_to_pixel(raw_lo.max(raw_hi), 0.0_f64).x;
            let x_range = (px0.min(px1), px0.max(px1));
            if x_range.1 < area.left() - ROI_GRAB_PX || x_range.0 > area.right() + ROI_GRAB_PX {
                continue;
            }

            let is_selected = self.selected_roi.as_deref() == Some(tag.as_str());
            let edge_highlights = (
                is_edge_highlighted(active_edge, hovered_edge, tag, Edge::Lower),
                is_edge_highlighted(active_edge, hovered_edge, tag, Edge::Upper),
            );
            draw_roi_band(
                &painter,
                area,
                plot_kind,
                x_range,
                is_selected,
                edge_highlights,
            );
            if plot_kind == SgRoiPlot::Bar && (x_range.1 - x_range.0) >= 36.0_f32 {
                draw_roi_band_label(&painter, area, x_range.0, tag, &roi.alias, ui.ctx());
            }
        }
    }

    fn draw_roi_creation_preview(&self, transform: &rsplot::Transform, ui: &egui::Ui) {
        let SgRoiInteraction::Creating {
            start_x, current_x, ..
        } = &self.roi_interaction
        else {
            return;
        };
        let area = transform.area;
        let painter = ui.painter().with_clip_rect(area);
        let px0 = transform.data_to_pixel(start_x.min(*current_x), 0.0_f64).x;
        let px1 = transform.data_to_pixel(start_x.max(*current_x), 0.0_f64).x;
        let preview_color = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .colors
            .accent
            .accent;
        let [red, green, blue, _] = preview_color.to_srgba_unmultiplied();
        let band = egui::Rect::from_min_max(
            egui::pos2(px0.min(px1), area.top()),
            egui::pos2(px0.max(px1), area.bottom()),
        );
        painter.rect_filled(
            band,
            0.0_f32,
            Color32::from_rgba_unmultiplied(red, green, blue, 56_u8),
        );
        let stroke = egui::Stroke::new(2.0_f32, preview_color);
        painter.line_segment(
            [
                egui::pos2(band.left(), area.top()),
                egui::pos2(band.left(), area.bottom()),
            ],
            stroke,
        );
        painter.line_segment(
            [
                egui::pos2(band.right(), area.top()),
                egui::pos2(band.right(), area.bottom()),
            ],
            stroke,
        );
    }

    fn draw_roi_readout_badge(&self, plot_kind: SgRoiPlot, area: egui::Rect, ui: &egui::Ui) {
        if self.roi_interaction.plot() != Some(plot_kind) {
            return;
        }
        let Some((lo, hi)) = self.roi_interaction.active_range() else {
            return;
        };
        let painter = ui.painter().with_clip_rect(area);
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let text = format!("{lo:.1} – {hi:.1} keV");
        let font = egui::FontId::monospace(tokens.typography.small);
        let galley = painter.layout_no_wrap(text, font, tokens.colors.text.primary);
        let pad = egui::vec2(6.0_f32, 3.0_f32);
        let box_size = egui::vec2(
            pad.x.mul_add(2.0_f32, galley.size().x),
            pad.y.mul_add(2.0_f32, galley.size().y),
        );
        let pos = egui::pos2(area.right() - box_size.x - 8.0_f32, area.top() + 8.0_f32);
        let bg_rect = egui::Rect::from_min_size(pos, box_size);
        let corner_radius =
            egui::CornerRadius::same(crate::f32_to_u8_clamped(tokens.shape.control_radius));
        painter.rect(
            bg_rect,
            corner_radius,
            tokens.colors.surface.panel,
            egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.border),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            egui::pos2(pos.x + pad.x, pos.y + pad.y),
            galley,
            tokens.colors.text.primary,
        );
    }

    fn finish_active_roi_drag(&mut self, commands: &mut Vec<SpectrogramCommand>) {
        match std::mem::replace(&mut self.roi_interaction, SgRoiInteraction::Idle) {
            SgRoiInteraction::Creating {
                start_x, current_x, ..
            } => {
                let lo = start_x.min(current_x);
                let hi = start_x.max(current_x);
                if hi - lo >= MIN_SG_ROI_WIDTH {
                    commands.push(SpectrogramCommand::AddRoi {
                        alias: None,
                        e_region: (lo, hi),
                    });
                }
            }
            SgRoiInteraction::DraggingEdge {
                tag,
                current_region,
                ..
            }
            | SgRoiInteraction::DraggingRegion {
                tag,
                current_region,
                ..
            } => {
                // Deferred full ROI recomputation fires once on drag stop.
                self.gui_actions
                    .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                        e_region: current_region,
                        recompute: true,
                        tag,
                    });
            }
            SgRoiInteraction::Idle => {}
        }
    }

    pub(super) fn handle_and_draw_rois(
        &mut self,
        ctx: RoiOverlayContext<'_>,
        spectrogram_manager: &SpectrogramManager,
        plot_resp: &rsplot::PlotResponse,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        let transform = &plot_resp.transform;
        let resp = &plot_resp.response;
        let area = transform.area;
        let x_limits = (
            ctx.x_bounds.0.min(ctx.x_bounds.1),
            ctx.x_bounds.0.max(ctx.x_bounds.1),
        );
        let x_to_px = |x_val: f64| transform.data_to_pixel(x_val, 0.0_f64).x;
        let px_to_x = |px: f32| transform.pixel_to_data(egui::pos2(px, area.center().y)).0;
        // NOTE: pointers within `TIME_SELECTOR_GRAB_PX` of a time-selector line
        // are yielded to the horizontal selector markers rather than ROI drags.
        let is_near_blocked_y = |py: f32| {
            ctx.blocked_y_pixels
                .iter()
                .any(|&blocked_y| (py - blocked_y).abs() <= TIME_SELECTOR_GRAB_PX)
        };

        if self.roi_interaction.plot() == Some(ctx.plot_kind) {
            if resp.dragged_by(egui::PointerButton::Primary)
                && let Some(pointer) = resp.interact_pointer_pos()
            {
                self.update_active_roi_drag(px_to_x(pointer.x), x_limits);
            }
            if resp.drag_stopped() || !ui.input(|input| input.pointer.primary_down()) {
                self.finish_active_roi_drag(commands);
            }
        }

        let hover_pos = resp.hover_pos().filter(|pos| area.contains(*pos));
        let hover_blocked = hover_pos.is_some_and(|pos| is_near_blocked_y(pos.y));
        let hit = if hover_blocked {
            None
        } else {
            hover_pos.and_then(|pos| {
                hit_test_sg_rois(
                    &spectrogram_manager.roi_registry,
                    &self.roi_interaction,
                    &x_to_px,
                    pos.x,
                )
            })
        };

        self.update_roi_hover_cursor(ctx.plot_kind, hover_blocked, hit.as_ref(), ui);

        if resp.drag_started_by(egui::PointerButton::Primary)
            && !self.roi_interaction.is_active()
            && let Some(press_pos) = ui
                .input(|input| input.pointer.press_origin())
                .or_else(|| resp.interact_pointer_pos())
            && area.contains(press_pos)
            && !is_near_blocked_y(press_pos.y)
        {
            self.start_roi_interaction(
                ctx.plot_kind,
                spectrogram_manager,
                plot_resp,
                press_pos,
                x_limits,
                ui,
            );
        }

        if resp.clicked_by(egui::PointerButton::Primary)
            && !self.roi_interaction.is_active()
            && !hover_blocked
        {
            self.selected_roi = hit.as_ref().map(|(tag, _)| tag.clone());
        }

        if resp.secondary_clicked()
            && let Some(pos) = resp.interact_pointer_pos().or(hover_pos)
            && area.contains(pos)
            && let Some((tag, _)) = hit_test_sg_rois(
                &spectrogram_manager.roi_registry,
                &self.roi_interaction,
                &x_to_px,
                pos.x,
            )
            && let Some(roi) = spectrogram_manager.get_roi(&tag)
        {
            self.selected_roi = Some(tag);
            self.edit_roi_dialog = Some(EditRoiDialogState::from_roi(roi));
        }

        self.draw_roi_bands(
            ctx.plot_kind,
            spectrogram_manager,
            hit.as_ref(),
            transform,
            ui,
        );
        self.draw_roi_creation_preview(transform, ui);
        self.draw_roi_readout_badge(ctx.plot_kind, area, ui);

        if !self.roi_interaction.is_active()
            && let Some((tag, _)) = hit.as_ref()
            && let Some(roi) = spectrogram_manager.get_roi(tag)
        {
            draw_roi_tooltip(resp, tag, roi);
        }
    }

    pub(super) fn render_time_selector(
        &mut self,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        ui: &mut egui::Ui,
    ) {
        let Some(name) = &self.selected_spectrogram else {
            return;
        };
        let Some(packet) = spectrogram_data.get(name) else {
            return;
        };
        let n_rows = packet.spectrogram.len();
        if n_rows == 0 {
            return;
        }

        // NumberField range matches half-open `[0, n_rows]`.
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .typography
            .body
            / 13.5_f32)
            .max(1.0_f32);
        let max_rows_f64 = crate::usize_to_f64(n_rows);
        ui.horizontal(|row_ui| {
            row_ui.label("Time selector:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.selector_range.0)
                .id_salt("sg_time_sel_start")
                .speed(0.2_f64)
                .range(0.0_f64..=max_rows_f64)
                .width(88.0_f32 * em)
                .show(row_ui);
            row_ui.label("→");
            luracs_egui_kit::widgets::NumberField::new(&mut self.selector_range.1)
                .id_salt("sg_time_sel_end")
                .speed(0.2_f64)
                .range(0.0_f64..=max_rows_f64)
                .width(88.0_f32 * em)
                .show(row_ui);
        });
    }

    fn start_roi_edge_drag(
        &mut self,
        plot_kind: SgRoiPlot,
        roi: &luracs_core::SpectrogramRoi,
        tag: String,
        edge: Edge,
        current_x: Option<f64>,
        x_limits: (f64, f64),
    ) {
        let initial = (
            roi.e_region.0.min(roi.e_region.1),
            roi.e_region.0.max(roi.e_region.1),
        );
        let next = current_x.map_or(initial, |x_val| {
            compute_sg_roi_drag_bounds(
                initial,
                Some(edge),
                0.0_f64,
                x_val.clamp(x_limits.0, x_limits.1),
                x_limits,
            )
        });
        self.selected_roi = Some(tag.clone());
        self.roi_interaction = SgRoiInteraction::DraggingEdge {
            current_region: next,
            edge,
            plot: plot_kind,
            tag: tag.clone(),
        };
        if next != initial {
            self.gui_actions
                .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                    e_region: next,
                    recompute: false,
                    tag,
                });
        }
    }

    fn start_roi_interaction(
        &mut self,
        plot_kind: SgRoiPlot,
        spectrogram_manager: &SpectrogramManager,
        plot_resp: &rsplot::PlotResponse,
        press_pos: egui::Pos2,
        x_limits: (f64, f64),
        ui: &egui::Ui,
    ) {
        let resp = &plot_resp.response;
        let transform = &plot_resp.transform;
        let area = transform.area;
        let x_to_px = |x_val: f64| transform.data_to_pixel(x_val, 0.0_f64).x;
        let px_to_x = |px: f32| transform.pixel_to_data(egui::pos2(px, area.center().y)).0;
        let current_x = resp
            .interact_pointer_pos()
            .map(|pos| px_to_x(pos.x))
            .filter(|x_val| x_val.is_finite());

        if ui.input(|input| input.modifiers.shift) {
            let start_x = px_to_x(press_pos.x);
            if start_x.is_finite() {
                let clamped_start = start_x.clamp(x_limits.0, x_limits.1);
                let cur =
                    current_x.map_or(clamped_start, |x_val| x_val.clamp(x_limits.0, x_limits.1));
                self.roi_interaction = SgRoiInteraction::Creating {
                    current_x: cur,
                    plot: plot_kind,
                    start_x: clamped_start,
                };
            }
            return;
        }

        let start_hit = hit_test_sg_rois(
            &spectrogram_manager.roi_registry,
            &self.roi_interaction,
            &x_to_px,
            press_pos.x,
        );
        match start_hit {
            Some((tag, Some(edge))) => {
                if let Some(roi) = spectrogram_manager.get_roi(&tag) {
                    self.start_roi_edge_drag(plot_kind, roi, tag, edge, current_x, x_limits);
                }
            }
            Some((tag, None)) => {
                let grab_x = px_to_x(press_pos.x);
                if grab_x.is_finite()
                    && let Some(roi) = spectrogram_manager.get_roi(&tag)
                {
                    self.start_roi_region_drag(
                        plot_kind,
                        roi,
                        tag,
                        grab_x.clamp(x_limits.0, x_limits.1),
                        current_x,
                        x_limits,
                    );
                }
            }
            None => {}
        }
    }

    fn start_roi_region_drag(
        &mut self,
        plot_kind: SgRoiPlot,
        roi: &luracs_core::SpectrogramRoi,
        tag: String,
        grab_x: f64,
        current_x: Option<f64>,
        x_limits: (f64, f64),
    ) {
        let initial = (
            roi.e_region.0.min(roi.e_region.1),
            roi.e_region.0.max(roi.e_region.1),
        );
        let next = current_x.map_or(initial, |x_val| {
            compute_sg_roi_drag_bounds(
                initial,
                None,
                grab_x,
                x_val.clamp(x_limits.0, x_limits.1),
                x_limits,
            )
        });
        self.selected_roi = Some(tag.clone());
        self.roi_interaction = SgRoiInteraction::DraggingRegion {
            current_region: next,
            grab_x,
            initial_region: initial,
            plot: plot_kind,
            tag: tag.clone(),
        };
        if next != initial {
            self.gui_actions
                .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                    e_region: next,
                    recompute: false,
                    tag,
                });
        }
    }

    fn update_active_roi_drag(&mut self, data_x: f64, x_limits: (f64, f64)) {
        if !data_x.is_finite() {
            return;
        }
        let clamped_x = data_x.clamp(x_limits.0, x_limits.1);
        match &mut self.roi_interaction {
            SgRoiInteraction::Creating { current_x, .. } => {
                *current_x = clamped_x;
            }
            SgRoiInteraction::DraggingEdge {
                tag,
                edge,
                current_region,
                ..
            } => {
                let next = compute_sg_roi_drag_bounds(
                    *current_region,
                    Some(*edge),
                    0.0_f64,
                    clamped_x,
                    x_limits,
                );
                *current_region = next;
                // NOTE: defer expensive ROI count recomputation (`recompute: false`)
                // until drag release so interactive dragging stays smooth.
                self.gui_actions
                    .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                        e_region: next,
                        recompute: false,
                        tag: tag.clone(),
                    });
            }
            SgRoiInteraction::DraggingRegion {
                tag,
                grab_x,
                initial_region,
                current_region,
                ..
            } => {
                let next =
                    compute_sg_roi_drag_bounds(*initial_region, None, *grab_x, clamped_x, x_limits);
                *current_region = next;
                // NOTE: defer expensive ROI count recomputation (`recompute: false`)
                // until drag release so interactive dragging stays smooth.
                self.gui_actions
                    .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                        e_region: next,
                        recompute: false,
                        tag: tag.clone(),
                    });
            }
            SgRoiInteraction::Idle => {}
        }
    }

    fn update_roi_hover_cursor(
        &self,
        plot_kind: SgRoiPlot,
        hover_blocked: bool,
        hit: Option<&(String, Option<Edge>)>,
        ui: &egui::Ui,
    ) {
        if self.roi_interaction.plot() == Some(plot_kind) {
            match self.roi_interaction {
                SgRoiInteraction::DraggingEdge { .. } => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                SgRoiInteraction::DraggingRegion { .. } => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                SgRoiInteraction::Creating { .. } => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                }
                SgRoiInteraction::Idle => {}
            }
        } else if !self.roi_interaction.is_active() && !hover_blocked {
            match hit {
                Some((_, Some(_))) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                Some((_, None)) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                None => {}
            }
        }
    }
}

fn draw_roi_band(
    painter: &egui::Painter,
    area: egui::Rect,
    plot_kind: SgRoiPlot,
    x_range: (f32, f32),
    is_selected: bool,
    edge_highlights: (bool, bool),
) {
    let fill_alpha = match (plot_kind, is_selected) {
        (SgRoiPlot::Bar, true) => 70,
        (SgRoiPlot::Bar, false) => 42,
        (SgRoiPlot::Waterfall, true) => 48,
        (SgRoiPlot::Waterfall, false) => 24,
    };
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(painter.ctx());
    let base_rgb = if is_selected {
        tokens.colors.accent.strong
    } else {
        tokens.colors.accent.accent
    };
    let [red, green, blue, _] = base_rgb.to_srgba_unmultiplied();
    let fill_color = Color32::from_rgba_unmultiplied(red, green, blue, fill_alpha);
    let highlight_color = tokens.colors.accent.strong;
    let lo_stroke = roi_edge_stroke(edge_highlights.0, base_rgb, highlight_color);
    let hi_stroke = roi_edge_stroke(edge_highlights.1, base_rgb, highlight_color);

    let (x_min, x_max) = x_range;
    let rect = egui::Rect::from_min_max(
        egui::pos2(x_min, area.top()),
        egui::pos2(x_max, area.bottom()),
    );
    painter.rect_filled(rect, 0.0_f32, fill_color);
    painter.line_segment(
        [
            egui::pos2(x_min, area.top()),
            egui::pos2(x_min, area.bottom()),
        ],
        lo_stroke,
    );
    painter.line_segment(
        [
            egui::pos2(x_max, area.top()),
            egui::pos2(x_max, area.bottom()),
        ],
        hi_stroke,
    );
}

fn draw_roi_band_label(
    painter: &egui::Painter,
    area: egui::Rect,
    x_min: f32,
    tag: &str,
    alias: &str,
    ctx: &egui::Context,
) {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ctx);
    let label = if alias.is_empty() { tag } else { alias };
    painter.text(
        egui::pos2(x_min.max(area.left()) + 4.0_f32, area.top() + 4.0_f32),
        egui::Align2::LEFT_TOP,
        label,
        egui::FontId::proportional(tokens.typography.small),
        tokens.colors.text.primary,
    );
}

fn draw_roi_tooltip(resp: &egui::Response, tag: &str, roi: &luracs_core::SpectrogramRoi) {
    let e_lo = roi.e_region.0.min(roi.e_region.1);
    let e_hi = roi.e_region.0.max(roi.e_region.1);
    let title = if roi.alias.is_empty() {
        tag
    } else {
        roi.alias.as_str()
    };
    egui::Tooltip::for_widget(resp).at_pointer().show(|tip_ui| {
        tip_ui.label(format!("{title} ({e_lo:.1} – {e_hi:.1} keV)"));
        if let Some(em) = &roi.emission {
            let nuclide = match em.parent_nuclide {
                Some(nuclide_id) => nuclide_id.to_name(),
                None => String::new(),
            };
            let energy = em
                .energy_kev
                .as_ref()
                .map_or_else(String::new, |qty| format!("{:.1} keV", qty.value.mean()));
            let line = format!("Nuclide: {nuclide} {energy}").trim().to_owned();
            if !line.is_empty() {
                tip_ui.label(line);
            }
        }
        tip_ui.weak("Drag edges to resize • Drag inside to move • Right-click to edit");
    });
}

fn is_edge_highlighted(
    active_edge: Option<(&str, Edge)>,
    hovered_edge: Option<(&str, Edge)>,
    tag: &str,
    edge: Edge,
) -> bool {
    let target = Some((tag, edge));
    active_edge == target || hovered_edge == target
}

fn roi_edge_stroke(
    highlighted: bool,
    base_rgb: Color32,
    highlight_color: Color32,
) -> egui::Stroke {
    if highlighted {
        egui::Stroke::new(3.0_f32, highlight_color)
    } else {
        egui::Stroke::new(2.0_f32, base_rgb)
    }
}
