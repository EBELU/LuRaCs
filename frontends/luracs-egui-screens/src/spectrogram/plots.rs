//! Bar-spectrum and waterfall-image plot rendering for [`SpectrogramScreen`].

use std::collections::HashMap;
use std::sync::Arc;

use luracs_egui_kit::events::SpectrogramCommand;
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::widgets::padded_histogram_y_bounds_from_iter;
use eframe::egui::{self, Color32};
use rsplot::{Colormap, HistogramAlign, ImageGeometry, LineStyle, Marker, YAxis};

use luracs_core::SpectrogramManager;
use luracs_core::settings::Settings;
use luracs_core::spectrogram::WrappedSpectrogramData;

use super::helpers::{
    apply_lut_data, energy_axis, energy_x_extent, format_y_timestamp, padded_waterfall_rows,
    square_pixel_y_limits, z_score_waterfall_in_time,
};
use super::{SgRoiPlot, SpectrogramScreen};

pub(super) fn waterfall_y_tick_count(plot_height: f32, em: f32) -> usize {
    if !plot_height.is_finite() || plot_height <= 0.0 || !em.is_finite() || em <= 0.0 {
        return 3;
    }
    (plot_height / (em * 2.2)).floor().clamp(3.0, 10.0) as usize
}

impl SpectrogramScreen {
    pub(super) fn draw_bar_plot(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        if let Some(plot) = &mut self.bar_plot {
            plot.clear();
        }

        let Some(name) = &self.selected_spectrogram else {
            let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() * 0.35).max(8.0));
                    ui.label(
                        egui::RichText::new("No spectrogram selected")
                            .strong()
                            .color(tokens.colors.text.primary),
                    );
                    ui.add_space(tokens.size.gap_xs);
                    ui.weak("Use Start New or Load in the sidebar to begin.");
                });
            });
            return;
        };
        let Some(p) = spectrogram_data.get(name) else {
            ui.centered_and_justified(|ui| {
                ui.weak("Waiting for spectrogram data…");
            });
            return;
        };

        let (x_origin, _x_scale, x_end) = energy_x_extent(p);
        let bar_zoom_key = (name.clone(), p.spect_channels);
        let reset_bar_zoom = self.last_bar_zoom_key.as_ref() != Some(&bar_zoom_key);
        if reset_bar_zoom {
            self.last_bar_zoom_key = Some(bar_zoom_key);
        }

        // Derive x (calibrated Energy [keV]) and y (latest spectrum or half-open time-selector sum).
        // Honor `pause_visual` by reusing the frozen bar data unless switching spectrograms.
        if !self.pause_visual || reset_bar_zoom || self.last_bar_heights.is_empty() {
            let heights: Vec<f64> = if self.time_selector_enabled && !p.spectrogram.is_empty() {
                let n_rows = p.spectrogram.len();
                let (lo, hi) = self.normalise_selector(n_rows);
                let mut acc = vec![0.0f64; p.spect_channels];
                for i in lo..hi {
                    let idx = n_rows - 1 - i;
                    if let Some(row) = p.spectrogram.get(idx) {
                        for (j, &v) in row.iter().enumerate().take(p.spect_channels) {
                            acc[j] += v;
                        }
                    }
                }
                acc
            } else {
                p.latest_spectrum
                    .as_ref()
                    .map(|a| a.iter().copied().collect())
                    .unwrap_or_else(|| vec![0.0; p.spect_channels])
            };
            let x_vals: Vec<f64> = energy_axis(p)
                .map(|a| a.to_vec())
                .unwrap_or_else(|| (0..heights.len()).map(|i| i as f64).collect());
            let n = x_vals.len().min(heights.len());
            self.last_bar_x = x_vals[..n].to_vec();
            self.last_bar_heights = heights[..n].to_vec();
        }

        let plot_resp = {
            let Some(plot) = &mut self.bar_plot else {
                return;
            };

            plot.set_auto_reset_zoom(false);
            if !self.last_bar_x.is_empty() {
                let bar_color = Color32::from_rgb(0, 180, 0);
                if let Err(e) = plot.add_histogram_aligned(
                    &self.last_bar_x,
                    &self.last_bar_heights,
                    bar_color,
                    HistogramAlign::Center,
                ) {
                    tracing::warn!("Failed to add bar histogram: {e}");
                }

                let (y_lo, y_hi) = padded_histogram_y_bounds_from_iter(
                    self.last_bar_heights.iter().copied(),
                    false,
                )
                .unwrap_or((0.0, 1.0));
                if reset_bar_zoom {
                    let x_lo = self.last_bar_x.first().copied().unwrap_or(0.0);
                    let x_hi = self
                        .last_bar_x
                        .last()
                        .copied()
                        .unwrap_or(x_lo + 1.0)
                        .max(x_lo + 1e-6);
                    plot.set_limits(x_lo, x_hi, y_lo, y_hi, None);
                } else {
                    plot.set_graph_y_limits(y_lo, y_hi, YAxis::Left);
                }

                // Keep the energy axis within the calibrated extent.
                plot.set_x_min_pos(Some(x_origin));
                plot.set_x_max_pos(Some(x_end));

                // Counts are non-negative.
                plot.set_y_min_pos(Some(0.0));
            }

            plot.show(ui)
        };

        self.handle_and_draw_rois(
            SgRoiPlot::Bar,
            spectrogram_manager,
            &plot_resp,
            (x_origin, x_end),
            &[],
            commands,
            ui,
        );
    }
    pub(super) fn draw_waterfall_plot(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        _settings: &Settings,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let Some(name) = &self.selected_spectrogram else {
            if let Some(plot) = &mut self.waterfall_plot {
                plot.clear();
            }
            self.last_image_key = None;
            self.last_padded_rows = None;
            ui.centered_and_justified(|ui| {
                ui.label("Waterfall");
            });
            return;
        };
        let Some(p) = spectrogram_data.get(name) else {
            if let Some(plot) = &mut self.waterfall_plot {
                plot.clear();
            }
            self.last_image_key = None;
            self.last_padded_rows = None;
            ui.centered_and_justified(|ui| {
                ui.label("Waiting for data…");
            });
            return;
        };

        let Some(plot) = &mut self.waterfall_plot else {
            return;
        };

        let n_rows = p.spectrogram.len();
        let channels = p.spect_channels;

        if n_rows == 0 || channels == 0 {
            plot.clear();
            self.last_image_key = None;
            self.last_padded_rows = None;
            plot.show(ui);
            return;
        }

        let (x_origin, x_scale, x_end) = energy_x_extent(p);
        let plot_size = self
            .last_waterfall_area
            .unwrap_or_else(|| ui.available_size());
        let plot_size_f64 = (
            f64::from(plot_size.x.max(1.0)),
            f64::from(plot_size.y.max(1.0)),
        );
        let prev_y_len = self.last_padded_rows.unwrap_or(n_rows) as f64;
        let padded_rows = padded_waterfall_rows(n_rows, channels, plot_size_f64);
        let pad_rows = padded_rows - n_rows;
        let y_len = padded_rows as f64;
        // INVARIANT: non-inverted Y (`y = y_len` at top, `y = 0` at bottom) keeps
        // rsplot's pan direction matching the cursor. Reversed-row index `rev`
        // (`0` = newest) maps to plot Y via `y_plot = y_len - rev`.
        let rev_to_y = |rev: f64| y_len - rev;
        let y_to_rev = |y: f64| y_len - y;

        // INVARIANT: `image.wgsl` places texture row 0 at `origin.1` (bottom)
        // and row `padded_rows - 1` at `origin.1 + padded_rows` (top). Zero-padding
        // rows `0..pad_rows` and writing oldest-first real spectra into
        // `pad_rows..padded_rows` at `origin.1 = 0.0` pins the newest spectrum at
        // the top (`y = y_len`) and pads the bottom seamlessly.
        let current_key = Arc::as_ptr(p) as usize;
        let data_changed = self.last_image_key != Some(current_key);
        let pad_changed = self.last_padded_rows != Some(padded_rows);
        let z_score_changed = self.last_z_score_in_time != self.z_score_in_time;
        let is_new_spec = self.last_zoom_spectrogram.as_deref() != Some(name.as_str());
        if z_score_changed {
            // Re-fit LUT bounds and levels to the new value domain (z-score vs raw counts).
            self.lut_initialized = false;
            self.lut_dirty = true;
        }
        if (!self.pause_visual || is_new_spec || pad_changed || z_score_changed)
            && (data_changed || pad_changed || z_score_changed || self.lut_dirty)
        {
            plot.set_auto_reset_zoom(false);
            plot.clear_images();

            let mut data = vec![0.0f32; padded_rows * channels];
            let mut min_val = 0.0f32;
            let mut max_val = 0.0f32;

            for (r, spec) in p.spectrogram.iter().enumerate().take(n_rows) {
                let row_offset = (pad_rows + r) * channels;
                for (c, &val) in spec.iter().enumerate().take(channels) {
                    let v = val as f32;
                    data[row_offset + c] = v;
                    if v.is_finite() && v > max_val {
                        max_val = v;
                    }
                }
            }

            if self.z_score_in_time {
                let (z_min, z_max) = z_score_waterfall_in_time(&mut data, pad_rows, n_rows, channels);
                min_val = z_min;
                max_val = z_max;
            }

            if data_changed || z_score_changed {
                let real_data = &data[pad_rows * channels..];
                let stride = (real_data.len() / 8192).max(1);
                let samples: Vec<f64> = real_data
                    .iter()
                    .step_by(stride)
                    .map(|&v| f64::from(v))
                    .collect();
                if apply_lut_data(
                    &mut self.lut_state,
                    &mut self.lut_auto,
                    &mut self.lut_initialized,
                    &samples,
                    min_val,
                    max_val,
                ) {
                    ui.ctx().request_repaint();
                }
            }

            let lut_rgba: Vec<[u8; 4]> = self
                .lut_state
                .get_lookup_table(256)
                .into_iter()
                .map(|c| c.to_array())
                .collect();
            let vmin = self.lut_state.levels.0;
            let vmax = self.lut_state.levels.1.max(vmin + 1e-6);
            let colormap = Colormap::from_colors(&lut_rgba, vmin, vmax)
                .unwrap_or_else(|| Colormap::viridis(vmin, vmax));
            let geometry = ImageGeometry {
                origin: (x_origin, 0.0),
                scale: (x_scale, 1.0),
                alpha: 1.0,
            };

            if let Err(e) = plot.add_image_with_geometry(
                channels as u32,
                padded_rows as u32,
                &data,
                colormap,
                geometry,
            ) {
                tracing::warn!("Failed to add waterfall image: {e}");
            }

            self.last_image_key = Some(current_key);
            self.last_padded_rows = Some(padded_rows);
            self.last_z_score_in_time = self.z_score_in_time;
            self.lut_dirty = false;
        }

        // Sync draggable time-selector markers before checking whether markers need rebuild.
        let max_row = n_rows as f64;
        if self.time_selector_enabled
            && let Some((h1, h2)) = self.selector_handles
        {
            if let Some((_, y1)) = plot.marker_position(h1) {
                self.selector_range.0 = y_to_rev(y1).clamp(0.0, max_row);
            }
            if let Some((_, y2)) = plot.marker_position(h2) {
                self.selector_range.1 = y_to_rev(y2).clamp(0.0, max_row);
            }
        }

        // Rebuild markers only when data/toggles change (freezing data key when `pause_visual`).
        let effective_key = if self.pause_visual {
            self.last_image_key.unwrap_or(current_key)
        } else {
            current_key
        };
        let markers_key = (
            effective_key,
            padded_rows,
            self.show_break_lines,
            self.time_selector_enabled,
        );
        if self.last_markers_key != Some(markers_key) {
            plot.clear_markers();
            self.selector_handles = None;

            // Break lines (reversed-row indices where a time gap appears) in red dashed 2px.
            if self.show_break_lines && n_rows > 1 {
                let expected_dt = p.save_interval.max(1e-6);
                let mut break_rows: Vec<f64> = Vec::new();
                let mut prev: Option<f64> = None;
                let mut prev_idx: i64 = -1;
                for (i, &t) in p.timestamp_deque.iter().enumerate() {
                    if t <= 0.0 {
                        continue;
                    }
                    if let Some(pt) = prev
                        && (t - pt).abs() > f64::mul_add(expected_dt, 1.5, 1.0)
                    {
                        let row = (n_rows - 1) as f64 - prev_idx as f64;
                        break_rows.push(row.max(0.0));
                    }
                    prev = Some(t);
                    prev_idx = i as i64;
                }
                let break_color = Color32::from_rgba_unmultiplied(255, 0, 0, 180);
                for row in break_rows {
                    let mut m = Marker::hline(rev_to_y(row))
                        .with_line_style(LineStyle::Dashed)
                        .with_line_width(2.0)
                        .with_draggable(false);
                    m.color = break_color;
                    plot.add_marker_data(&m);
                }
            }

            // Draggable time selector horizontal lines on the waterfall plot.
            if self.time_selector_enabled {
                let mut m1 = Marker::hline(rev_to_y(self.selector_range.0.clamp(0.0, max_row)))
                    .with_line_style(LineStyle::Solid)
                    .with_line_width(2.0)
                    .with_draggable(true);
                m1.color = Color32::from_rgb(80, 200, 255);
                let h1 = plot.add_marker_data(&m1);

                let mut m2 = Marker::hline(rev_to_y(self.selector_range.1.clamp(0.0, max_row)))
                    .with_line_style(LineStyle::Solid)
                    .with_line_width(2.0)
                    .with_draggable(true);
                m2.color = Color32::from_rgb(80, 200, 255);
                let h2 = plot.add_marker_data(&m2);
                self.selector_handles = Some((h1, h2));
            }

            self.last_markers_key = Some(markers_key);
        } else if self.time_selector_enabled
            && let Some((h1, h2)) = self.selector_handles
        {
            plot.set_marker_position(h1, 0.0, rev_to_y(self.selector_range.0.clamp(0.0, max_row)));
            plot.set_marker_position(h2, 0.0, rev_to_y(self.selector_range.1.clamp(0.0, max_row)));
        }

        // Enforce bounds, non-inverted Y (newest row at `y_len` = top), and 1:1 square pixels.
        plot.set_x_min_pos(Some(x_origin));
        plot.set_x_max_pos(Some(x_end));
        plot.set_y_min_pos(Some(0.0));
        plot.set_y_max_pos(Some(y_len));
        plot.set_y_inverted(false);

        let x_vis = if is_new_spec {
            (x_origin, x_end)
        } else {
            plot.x_limits()
        };
        let (y_vis_min, y_vis_max) = square_pixel_y_limits(
            x_vis,
            x_scale,
            plot_size_f64,
            y_len,
            prev_y_len,
            plot.y_limits(YAxis::Left),
            is_new_spec,
        );
        if is_new_spec {
            plot.set_limits(x_origin, x_end, y_vis_min, y_vis_max, None);
            self.last_zoom_spectrogram = Some(name.clone());
        } else {
            plot.set_graph_y_limits(y_vis_min, y_vis_max, YAxis::Left);
        }

        let plot_resp = plot.show(ui);
        let transform = &plot_resp.transform;
        let area = transform.area;
        let new_area = area.size();
        if new_area.x > 1.0 && new_area.y > 1.0 {
            let changed = self.last_waterfall_area.is_none_or(|prev| {
                (prev.x - new_area.x).abs() > 1.0 || (prev.y - new_area.y).abs() > 1.0
            });
            self.last_waterfall_area = Some(new_area);
            if changed {
                ui.ctx().request_repaint();
            }
        }

        // Paint custom local wall-clock Y-axis timestamps (`%H:%M:%S` / `%H:%M:%S\n%m-%d`)
        // and horizontal grid lines in the left gutter.
        let painter = ui.painter();
        let text_color = ui.visuals().text_color();
        let tick_stroke = egui::Stroke::new(1.0, text_color.gamma_multiply(0.5));
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let font = egui::FontId::proportional((tokens.typography.small - 0.5).max(9.0));
        let metrics = UiMetrics::from_ui(ui);
        let n_ticks = waterfall_y_tick_count(area.height(), metrics.em);
        let y_lo_vis = y_vis_min.min(y_vis_max);
        let y_hi_vis = y_vis_min.max(y_vis_max);
        let y_span = (y_hi_vis - y_lo_vis).max(1e-6);

        for i in 0..n_ticks {
            let frac = i as f64 / (n_ticks - 1) as f64;
            let y_pos = frac.mul_add(y_span, y_lo_vis);
            let py = transform.data_to_pixel(x_origin, y_pos).y;
            if py < area.top() - 1.0 || py > area.bottom() + 1.0 {
                continue;
            }
            painter.line_segment(
                [
                    egui::pos2(area.left() - 4.0, py),
                    egui::pos2(area.left(), py),
                ],
                tick_stroke,
            );
            let rev_idx = y_to_rev(y_pos).round();
            if rev_idx >= 0.0 && (rev_idx as usize) < n_rows {
                let ts = p
                    .timestamp_deque
                    .get(n_rows - 1 - rev_idx as usize)
                    .copied()
                    .unwrap_or(0.0);
                let label = format_y_timestamp(ts, self.show_date_on_y);
                if !label.is_empty() {
                    painter.text(
                        egui::pos2(area.left() - 6.0, py),
                        egui::Align2::RIGHT_CENTER,
                        label,
                        font.clone(),
                        text_color,
                    );
                }
            }
        }

        // NOTE: `blocked_y_pixels` records the screen-Y positions of the two
        // draggable time-selector handles so ROI hit-testing yields to them.
        let mut blocked_y_pixels = Vec::new();
        if self.time_selector_enabled {
            let y0 = rev_to_y(
                self.selector_range
                    .0
                    .min(self.selector_range.1)
                    .clamp(0.0, max_row),
            );
            let y1 = rev_to_y(
                self.selector_range
                    .0
                    .max(self.selector_range.1)
                    .clamp(0.0, max_row),
            );
            let py0 = transform.data_to_pixel(x_origin, y0).y;
            let py1 = transform.data_to_pixel(x_origin, y1).y;
            blocked_y_pixels.push(py0);
            blocked_y_pixels.push(py1);
            let band = egui::Rect::from_min_max(
                egui::pos2(area.left(), py0.min(py1)),
                egui::pos2(area.right(), py0.max(py1)),
            );
            painter.with_clip_rect(area).rect_filled(
                band,
                0.0,
                Color32::from_rgba_unmultiplied(80, 200, 255, 38),
            );
        }

        // Render and interact with SpectrogramROIs directly on the waterfall plot too.
        self.handle_and_draw_rois(
            SgRoiPlot::Waterfall,
            spectrogram_manager,
            &plot_resp,
            (x_origin, x_end),
            &blocked_y_pixels,
            commands,
            ui,
        );
    }
}
