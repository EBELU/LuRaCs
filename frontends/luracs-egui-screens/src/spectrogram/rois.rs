//! Interactive spectrogram ROI band rendering, drag/resize handling, and the
//! time-selector range strip.

use std::collections::HashMap;
use std::sync::Arc;

use luracs_egui_kit::events::SpectrogramCommand;
use eframe::egui::{self, Color32};

use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_core::{AppCommand, SpectrogramManager};
use luracs_domain::Edge;

use super::helpers::{compute_sg_roi_drag_bounds, hit_test_sg_rois};
use super::{
    EditRoiDialogState, MIN_SG_ROI_WIDTH, ROI_GRAB_PX, SgRoiInteraction, SgRoiPlot,
    SpectrogramScreen, TIME_SELECTOR_GRAB_PX,
};

impl SpectrogramScreen {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_and_draw_rois(
        &mut self,
        plot_kind: SgRoiPlot,
        spectrogram_manager: &SpectrogramManager,
        plot_resp: &rsplot::PlotResponse,
        x_bounds: (f64, f64),
        blocked_y_pixels: &[f32],
        commands: &mut Vec<SpectrogramCommand>,
        ui: &egui::Ui,
    ) {
        let transform = &plot_resp.transform;
        let resp = &plot_resp.response;
        let area = transform.area;
        let (x_lim_lo, x_lim_hi) = (x_bounds.0.min(x_bounds.1), x_bounds.0.max(x_bounds.1));
        let clamp_x = |x: f64| x.clamp(x_lim_lo, x_lim_hi);
        let x_to_px = |x: f64| transform.data_to_pixel(x, 0.0).x;
        let px_to_x = |px: f32| transform.pixel_to_data(egui::pos2(px, area.center().y)).0;
        // NOTE: pointers within `TIME_SELECTOR_GRAB_PX` of a time-selector line
        // are yielded to the horizontal selector markers rather than ROI drags.
        let is_near_blocked_y = |py: f32| {
            blocked_y_pixels
                .iter()
                .any(|&by| (py - by).abs() <= TIME_SELECTOR_GRAB_PX)
        };

        // Continue or finish an active drag started on this plot.
        if self.roi_interaction.plot() == Some(plot_kind) {
            if resp.dragged_by(egui::PointerButton::Primary)
                && let Some(pointer) = resp.interact_pointer_pos()
            {
                let data_x = px_to_x(pointer.x);
                if data_x.is_finite() {
                    let cx = clamp_x(data_x);
                    match &mut self.roi_interaction {
                        SgRoiInteraction::Creating { current_x, .. } => {
                            *current_x = cx;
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
                                0.0,
                                cx,
                                (x_lim_lo, x_lim_hi),
                            );
                            *current_region = next;
                            // NOTE: defer expensive ROI count recomputation (`recompute: false`)
                            // until drag release so interactive dragging stays smooth.
                            self.gui_actions
                                .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                                    tag: tag.clone(),
                                    e_region: next,
                                    recompute: false,
                                });
                        }
                        SgRoiInteraction::DraggingRegion {
                            tag,
                            grab_x,
                            initial_region,
                            current_region,
                            ..
                        } => {
                            let next = compute_sg_roi_drag_bounds(
                                *initial_region,
                                None,
                                *grab_x,
                                cx,
                                (x_lim_lo, x_lim_hi),
                            );
                            *current_region = next;
                            // NOTE: defer expensive ROI count recomputation (`recompute: false`)
                            // until drag release so interactive dragging stays smooth.
                            self.gui_actions
                                .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                                    tag: tag.clone(),
                                    e_region: next,
                                    recompute: false,
                                });
                        }
                        SgRoiInteraction::Idle => {}
                    }
                }
            }

            if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                match std::mem::replace(&mut self.roi_interaction, SgRoiInteraction::Idle) {
                    SgRoiInteraction::Creating {
                        start_x, current_x, ..
                    } => {
                        let lo = start_x.min(current_x);
                        let hi = start_x.max(current_x);
                        if hi - lo >= MIN_SG_ROI_WIDTH {
                            commands.push(SpectrogramCommand::AddRoi {
                                e_region: (lo, hi),
                                alias: None,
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
                                tag,
                                e_region: current_region,
                                recompute: true,
                            });
                    }
                    SgRoiInteraction::Idle => {}
                }
            }
        }

        let hover_pos = resp.hover_pos().filter(|p| area.contains(*p));
        let hover_blocked = hover_pos.is_some_and(|p| is_near_blocked_y(p.y));
        let hit = if hover_blocked {
            None
        } else {
            hover_pos.and_then(|p| {
                hit_test_sg_rois(
                    &spectrogram_manager.roi_registry,
                    &self.roi_interaction,
                    &x_to_px,
                    p.x,
                )
            })
        };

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
            match &hit {
                Some((_, Some(_))) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                Some((_, None)) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                }
                None => {}
            }
        }

        if resp.drag_started_by(egui::PointerButton::Primary)
            && !self.roi_interaction.is_active()
            && let Some(press_pos) = ui
                .input(|i| i.pointer.press_origin())
                .or_else(|| resp.interact_pointer_pos())
            && area.contains(press_pos)
            && !is_near_blocked_y(press_pos.y)
        {
            if ui.input(|i| i.modifiers.shift) {
                let start_x = px_to_x(press_pos.x);
                if start_x.is_finite() {
                    let sx = clamp_x(start_x);
                    let current_x = resp
                        .interact_pointer_pos()
                        .map(|p| px_to_x(p.x))
                        .filter(|x| x.is_finite())
                        .map_or(sx, clamp_x);
                    self.roi_interaction = SgRoiInteraction::Creating {
                        plot: plot_kind,
                        start_x: sx,
                        current_x,
                    };
                }
            } else {
                let start_hit = hit_test_sg_rois(
                    &spectrogram_manager.roi_registry,
                    &self.roi_interaction,
                    &x_to_px,
                    press_pos.x,
                );
                match start_hit {
                    Some((tag, Some(edge))) => {
                        if let Some(roi) = spectrogram_manager.get_roi(&tag) {
                            let initial = (
                                roi.e_region.0.min(roi.e_region.1),
                                roi.e_region.0.max(roi.e_region.1),
                            );
                            let next = resp
                                .interact_pointer_pos()
                                .map(|p| px_to_x(p.x))
                                .filter(|x| x.is_finite())
                                .map_or(initial, |x| {
                                    compute_sg_roi_drag_bounds(
                                        initial,
                                        Some(edge),
                                        0.0,
                                        clamp_x(x),
                                        (x_lim_lo, x_lim_hi),
                                    )
                                });
                            self.selected_roi = Some(tag.clone());
                            self.roi_interaction = SgRoiInteraction::DraggingEdge {
                                plot: plot_kind,
                                tag: tag.clone(),
                                edge,
                                current_region: next,
                            };
                            if next != initial {
                                self.gui_actions
                                    .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                                        tag,
                                        e_region: next,
                                        recompute: false,
                                    });
                            }
                        }
                    }
                    Some((tag, None)) => {
                        let grab_x = px_to_x(press_pos.x);
                        if grab_x.is_finite()
                            && let Some(roi) = spectrogram_manager.get_roi(&tag)
                        {
                            let gx = clamp_x(grab_x);
                            let initial = (
                                roi.e_region.0.min(roi.e_region.1),
                                roi.e_region.0.max(roi.e_region.1),
                            );
                            let next = resp
                                .interact_pointer_pos()
                                .map(|p| px_to_x(p.x))
                                .filter(|x| x.is_finite())
                                .map_or(initial, |x| {
                                    compute_sg_roi_drag_bounds(
                                        initial,
                                        None,
                                        gx,
                                        clamp_x(x),
                                        (x_lim_lo, x_lim_hi),
                                    )
                                });
                            self.selected_roi = Some(tag.clone());
                            self.roi_interaction = SgRoiInteraction::DraggingRegion {
                                plot: plot_kind,
                                tag: tag.clone(),
                                grab_x: gx,
                                initial_region: initial,
                                current_region: next,
                            };
                            if next != initial {
                                self.gui_actions
                                    .push_cmd(AppCommand::UpdateSpectrogramRoiBounds {
                                        tag,
                                        e_region: next,
                                        recompute: false,
                                    });
                            }
                        }
                    }
                    None => {}
                }
            }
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

        let painter = ui.painter().with_clip_rect(area);
        let active_edge = match &self.roi_interaction {
            SgRoiInteraction::DraggingEdge { tag, edge, .. } => Some((tag.as_str(), *edge)),
            _ => None,
        };
        let hovered_edge = hit
            .as_ref()
            .and_then(|(tag, edge)| edge.map(|e| (tag.as_str(), e)));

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
            let e_lo = raw_lo.min(raw_hi);
            let e_hi = raw_lo.max(raw_hi);
            let px0 = x_to_px(e_lo);
            let px1 = x_to_px(e_hi);
            let x_min = px0.min(px1);
            let x_max = px0.max(px1);
            if x_max < area.left() - ROI_GRAB_PX || x_min > area.right() + ROI_GRAB_PX {
                continue;
            }

            let is_selected = self.selected_roi.as_deref() == Some(tag.as_str());
            let fill_alpha = match (plot_kind, is_selected) {
                (SgRoiPlot::Bar, true) => 70,
                (SgRoiPlot::Bar, false) => 42,
                (SgRoiPlot::Waterfall, true) => 48,
                (SgRoiPlot::Waterfall, false) => 24,
            };
            let base_rgb = if is_selected {
                Color32::from_rgb(80, 170, 255)
            } else {
                Color32::from_rgb(40, 110, 255)
            };
            let fill_color = Color32::from_rgba_unmultiplied(
                base_rgb.r(),
                base_rgb.g(),
                base_rgb.b(),
                fill_alpha,
            );
            let highlight_color = Color32::from_rgb(100, 220, 255);

            let lo_hl = active_edge == Some((tag.as_str(), Edge::Lower))
                || hovered_edge == Some((tag.as_str(), Edge::Lower));
            let hi_hl = active_edge == Some((tag.as_str(), Edge::Upper))
                || hovered_edge == Some((tag.as_str(), Edge::Upper));

            let lo_stroke = egui::Stroke::new(
                if lo_hl { 3.0 } else { 2.0 },
                if lo_hl { highlight_color } else { base_rgb },
            );
            let hi_stroke = egui::Stroke::new(
                if hi_hl { 3.0 } else { 2.0 },
                if hi_hl { highlight_color } else { base_rgb },
            );

            let rect = egui::Rect::from_min_max(
                egui::pos2(x_min, area.top()),
                egui::pos2(x_max, area.bottom()),
            );
            painter.rect_filled(rect, 0.0, fill_color);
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

            if plot_kind == SgRoiPlot::Bar && (x_max - x_min) >= 36.0 {
                let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
                let label = if roi.alias.is_empty() {
                    tag.as_str()
                } else {
                    roi.alias.as_str()
                };
                painter.text(
                    egui::pos2(x_min.max(area.left()) + 4.0, area.top() + 4.0),
                    egui::Align2::LEFT_TOP,
                    label,
                    egui::FontId::proportional(tokens.typography.small),
                    tokens.colors.text.primary,
                );
            }
        }

        // Render live Shift+drag creation preview on BOTH plots so it spans top-to-bottom.
        if let SgRoiInteraction::Creating {
            start_x, current_x, ..
        } = &self.roi_interaction
        {
            let px0 = x_to_px(start_x.min(*current_x));
            let px1 = x_to_px(start_x.max(*current_x));
            let preview_color = Color32::from_rgb(100, 220, 255);
            let band = egui::Rect::from_min_max(
                egui::pos2(px0.min(px1), area.top()),
                egui::pos2(px0.max(px1), area.bottom()),
            );
            painter.rect_filled(band, 0.0, preview_color.gamma_multiply(0.22));
            let stroke = egui::Stroke::new(2.0, preview_color);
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

        // Live energy readout badge while creating/resizing/moving an ROI on this plot.
        if self.roi_interaction.plot() == Some(plot_kind)
            && let Some((lo, hi)) = self.roi_interaction.active_range()
        {
            let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
            let text = format!("{lo:.1} – {hi:.1} keV");
            let font = egui::FontId::monospace(tokens.typography.small);
            let galley = painter.layout_no_wrap(text, font, tokens.colors.text.primary);
            let pad = egui::vec2(6.0, 3.0);
            let box_size = galley.size() + pad * 2.0;
            let pos = egui::pos2(area.right() - box_size.x - 8.0, area.top() + 8.0);
            let bg_rect = egui::Rect::from_min_size(pos, box_size);
            let cr = egui::CornerRadius::same(
                tokens.shape.control_radius.round().clamp(0.0, 255.0) as u8,
            );
            painter.rect(
                bg_rect,
                cr,
                tokens.colors.surface.panel,
                egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.border),
                egui::StrokeKind::Inside,
            );
            painter.galley(pos + pad, galley, tokens.colors.text.primary);
        }

        if !self.roi_interaction.is_active()
            && let Some((ref tag, _)) = hit
            && let Some(roi) = spectrogram_manager.get_roi(tag)
        {
            let e_lo = roi.e_region.0.min(roi.e_region.1);
            let e_hi = roi.e_region.0.max(roi.e_region.1);
            let title = if roi.alias.is_empty() {
                tag.as_str()
            } else {
                roi.alias.as_str()
            };
            egui::Tooltip::for_widget(resp).at_pointer().show(|ui| {
                ui.label(format!("{title} ({e_lo:.1} – {e_hi:.1} keV)"));
                if let Some(em) = &roi.emission {
                    let nuclide = em
                        .parent_nuclide
                        .as_ref()
                        .map(|n| n.to_name())
                        .unwrap_or_default();
                    let energy = em
                        .energy_kev
                        .as_ref()
                        .map(|q| format!("{:.1} keV", q.value.mean()))
                        .unwrap_or_default();
                    let line = format!("Nuclide: {nuclide} {energy}").trim().to_string();
                    if !line.is_empty() {
                        ui.label(line);
                    }
                }
                ui.weak("Drag edges to resize • Drag inside to move • Right-click to edit");
            });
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
        let Some(p) = spectrogram_data.get(name) else {
            return;
        };
        let n_rows = p.spectrogram.len();
        if n_rows == 0 {
            return;
        }

        // NumberField range matches half-open `[0, n_rows]`.
        let em = (luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx()).typography.body / 13.5).max(1.0);
        ui.horizontal(|ui| {
            ui.label("Time selector:");
            luracs_egui_kit::widgets::NumberField::new(&mut self.selector_range.0)
                .id_salt("sg_time_sel_start")
                .speed(0.2)
                .range(0.0..=n_rows as f64)
                .width(88.0 * em)
                .show(ui);
            ui.label("→");
            luracs_egui_kit::widgets::NumberField::new(&mut self.selector_range.1)
                .id_salt("sg_time_sel_end")
                .speed(0.2)
                .range(0.0..=n_rows as f64)
                .width(88.0 * em)
                .show(ui);
        });
    }
}
