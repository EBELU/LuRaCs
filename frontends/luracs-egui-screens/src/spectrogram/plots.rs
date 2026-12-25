//! Bar-spectrum and waterfall-image plot rendering for [`SpectrogramScreen`].

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, Color32};
use rsplot::{
    Colormap, HistogramAlign, ImageGeometry, LineStyle, Marker, PlotInteractionMode, YAxis,
};

use luracs_core::SpectrogramManager;
use luracs_core::settings::Settings;
use luracs_core::spectrogram::WrappedSpectrogramData;
use luracs_egui_kit::events::SpectrogramCommand;
use luracs_egui_kit::layout::UiMetrics;
use luracs_egui_kit::widgets::{
    padded_histogram_y_bounds_from_iter, show_plot_1d, show_plot_1d_with_mode,
};

use super::helpers::{
    apply_lut_data, energy_axis, energy_x_extent, format_y_timestamp, hit_test_sg_rois,
    padded_waterfall_rows, square_pixel_y_limits, z_score_waterfall_in_time,
};
use super::rois::RoiOverlayContext;
use super::{SgRoiInteraction, SgRoiPlot, SpectrogramScreen};

struct WaterfallGeometry {
    channels: usize,
    n_rows: usize,
    pad_rows: usize,
    padded_rows: usize,
    plot_size_f64: (f64, f64),
    prev_y_len: f64,
    x_end: f64,
    x_origin: f64,
    x_scale: f64,
    y_len: f64,
}

impl SpectrogramScreen {
    fn compute_waterfall_geometry(
        &self,
        packet: &WrappedSpectrogramData,
        ui: &egui::Ui,
    ) -> WaterfallGeometry {
        let n_rows = packet.spectrogram.len();
        let channels = packet.spect_channels;
        let (x_origin, x_scale, x_end) = energy_x_extent(packet);
        let plot_size = self
            .waterfall_cache
            .area
            .unwrap_or_else(|| ui.available_size());
        let plot_size_f64 = (
            f64::from(plot_size.x.max(1.0_f32)),
            f64::from(plot_size.y.max(1.0_f32)),
        );
        let prev_y_len = crate::usize_to_f64(self.waterfall_cache.padded_rows.unwrap_or(n_rows));
        let padded_rows = padded_waterfall_rows(n_rows, channels, plot_size_f64);
        let pad_rows = padded_rows.saturating_sub(n_rows);
        let y_len = crate::usize_to_f64(padded_rows);
        WaterfallGeometry {
            channels,
            n_rows,
            pad_rows,
            padded_rows,
            plot_size_f64,
            prev_y_len,
            x_end,
            x_origin,
            x_scale,
            y_len,
        }
    }

    pub(super) fn draw_bar_plot(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let Some(name) = self.selected_spectrogram.clone() else {
            if self.last_bar_plot_fp.take().is_some()
                && let Some(plot) = &mut self.bar_plot
            {
                plot.clear();
            }
            draw_no_spectrogram_selected(ui);
            return;
        };
        let Some(packet) = spectrogram_data.get(&name) else {
            if self.last_bar_plot_fp.take().is_some()
                && let Some(plot) = &mut self.bar_plot
            {
                plot.clear();
            }
            ui.centered_and_justified(|centered_ui| {
                centered_ui.weak("Waiting for spectrogram data…");
            });
            return;
        };

        let (x_origin, _x_scale, x_end) = energy_x_extent(packet);
        let bar_zoom_key = (name, packet.spect_channels);
        let reset_bar_zoom = self.last_bar_zoom_key.as_ref() != Some(&bar_zoom_key);
        if reset_bar_zoom {
            self.last_bar_zoom_key = Some(bar_zoom_key);
        }

        // Derive x (calibrated Energy [keV]) and y (latest spectrum or half-open time-selector sum).
        // Honor `pause_visual` by reusing the frozen bar data unless switching spectrograms.
        if !self.pause_visual || reset_bar_zoom || self.last_bar_heights.is_empty() {
            self.update_bar_histogram_cache(packet);
        }

        let bar_color = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx())
            .colors
            .status
            .success;
        let bar_fp = bar_plot_fingerprint(
            &self.last_bar_x,
            &self.last_bar_heights,
            bar_color,
            x_origin,
            x_end,
        );
        let needs_rebuild = reset_bar_zoom || self.last_bar_plot_fp != Some(bar_fp);

        let plot_resp = {
            let Some(plot) = &mut self.bar_plot else {
                return;
            };

            plot.set_auto_reset_zoom(false);
            if needs_rebuild {
                plot.clear();
                if !self.last_bar_x.is_empty() {
                    if let Err(err) = plot.add_histogram_aligned(
                        &self.last_bar_x,
                        &self.last_bar_heights,
                        bar_color,
                        HistogramAlign::Center,
                    ) {
                        tracing::warn!("Failed to add bar histogram: {err}");
                    }

                    let (y_lo, y_hi) = padded_histogram_y_bounds_from_iter(
                        self.last_bar_heights.iter().copied(),
                        false,
                    )
                    .unwrap_or((0.0_f64, 1.0_f64));
                    if reset_bar_zoom {
                        let x_lo = self.last_bar_x.first().copied().unwrap_or(0.0_f64);
                        let x_hi = self
                            .last_bar_x
                            .last()
                            .copied()
                            .unwrap_or(x_lo + 1.0_f64)
                            .max(x_lo + 1e-6_f64);
                        plot.set_limits(x_lo, x_hi, y_lo, y_hi, None);
                    } else {
                        plot.set_graph_y_limits(y_lo, y_hi, YAxis::Left);
                    }

                    // Keep the energy axis within the calibrated extent.
                    plot.set_x_min_pos(Some(x_origin));
                    plot.set_x_max_pos(Some(x_end));

                    // Counts are non-negative.
                    plot.set_y_min_pos(Some(0.0_f64));
                }
                self.last_bar_plot_fp = Some(bar_fp);
            }

            let mode = sg_plot_interaction_mode(
                self.last_bar_rect,
                plot.x_limits(),
                &self.roi_interaction,
                spectrogram_manager,
                ui,
            );
            show_plot_1d_with_mode(ui, plot, mode)
        };

        self.handle_and_draw_rois(
            RoiOverlayContext {
                blocked_y_pixels: &[],
                plot_kind: SgRoiPlot::Bar,
                x_bounds: (x_origin, x_end),
            },
            spectrogram_manager,
            &plot_resp,
            commands,
            ui,
        );
    }

    fn draw_time_selector_band(
        &self,
        geom: &WaterfallGeometry,
        transform: &rsplot::Transform,
        painter: &egui::Painter,
    ) -> Vec<f32> {
        let mut blocked_y_pixels = Vec::new();
        if !self.time_selector_enabled {
            return blocked_y_pixels;
        }
        let max_row = crate::usize_to_f64(geom.n_rows);
        let y0 = geom.y_len
            - self
                .selector_range
                .0
                .min(self.selector_range.1)
                .clamp(0.0_f64, max_row);
        let y1 = geom.y_len
            - self
                .selector_range
                .0
                .max(self.selector_range.1)
                .clamp(0.0_f64, max_row);
        let py0 = transform.data_to_pixel(geom.x_origin, y0).y;
        let py1 = transform.data_to_pixel(geom.x_origin, y1).y;
        blocked_y_pixels.push(py0);
        blocked_y_pixels.push(py1);
        let area = transform.area;
        let band = egui::Rect::from_min_max(
            egui::pos2(area.left(), py0.min(py1)),
            egui::pos2(area.right(), py0.max(py1)),
        );
        let [red, green, blue, _] = luracs_egui_kit::theme_egui::tokens_from_ctx(painter.ctx())
            .colors
            .accent
            .accent
            .to_srgba_unmultiplied();
        painter.with_clip_rect(area).rect_filled(
            band,
            0.0_f32,
            Color32::from_rgba_unmultiplied(red, green, blue, 38),
        );
        blocked_y_pixels
    }

    pub(super) fn draw_waterfall_plot(
        &mut self,
        spectrogram_manager: &SpectrogramManager,
        spectrogram_data: &HashMap<String, Arc<WrappedSpectrogramData>>,
        _settings: &Settings,
        commands: &mut Vec<SpectrogramCommand>,
        ui: &mut egui::Ui,
    ) {
        let Some(name) = self.selected_spectrogram.clone() else {
            self.reset_waterfall_empty("Waterfall", ui);
            return;
        };
        let Some(packet) = spectrogram_data.get(&name).cloned() else {
            self.reset_waterfall_empty("Waiting for data…", ui);
            return;
        };

        let n_rows = packet.spectrogram.len();
        let channels = packet.spect_channels;
        if n_rows == 0 || channels == 0 {
            if let Some(plot) = &mut self.waterfall_plot {
                plot.clear();
                self.waterfall_cache.image_key = None;
                self.waterfall_cache.padded_rows = None;
                drop(show_plot_1d(ui, plot));
            }
            return;
        }

        let geom = self.compute_waterfall_geometry(&packet, ui);
        let current_key = Arc::as_ptr(&packet) as usize;
        let is_new_spec = self.last_zoom_spectrogram.as_deref() != Some(name.as_str());

        self.maybe_rebuild_waterfall_image(&packet, &geom, current_key, is_new_spec, ui.ctx());
        self.sync_waterfall_markers(&packet, &geom, current_key, ui.ctx());

        let Some(plot) = &mut self.waterfall_plot else {
            return;
        };

        plot.set_x_min_pos(Some(geom.x_origin));
        plot.set_x_max_pos(Some(geom.x_end));
        plot.set_y_min_pos(Some(0.0_f64));
        plot.set_y_max_pos(Some(geom.y_len));
        plot.set_y_inverted(false);

        let x_vis = if is_new_spec {
            (geom.x_origin, geom.x_end)
        } else {
            plot.x_limits()
        };
        let (y_vis_min, y_vis_max) = square_pixel_y_limits(
            x_vis,
            geom.x_scale,
            geom.plot_size_f64,
            geom.y_len,
            geom.prev_y_len,
            plot.y_limits(YAxis::Left),
            is_new_spec,
        );
        if is_new_spec {
            plot.set_limits(geom.x_origin, geom.x_end, y_vis_min, y_vis_max, None);
            self.last_zoom_spectrogram = Some(name);
        } else {
            plot.set_graph_y_limits(y_vis_min, y_vis_max, YAxis::Left);
        }

        let mode = sg_plot_interaction_mode(
            self.last_waterfall_rect,
            plot.x_limits(),
            &self.roi_interaction,
            spectrogram_manager,
            ui,
        );
        let plot_resp = show_plot_1d_with_mode(ui, plot, mode);
        let new_area = plot_resp.transform.area.size();
        if new_area.x > 1.0_f32 && new_area.y > 1.0_f32 {
            let changed = self.waterfall_cache.area.is_none_or(|prev| {
                (prev.x - new_area.x).abs() > 1.0_f32 || (prev.y - new_area.y).abs() > 1.0_f32
            });
            self.waterfall_cache.area = Some(new_area);
            if changed {
                ui.ctx().request_repaint();
            }
        }

        draw_waterfall_y_ticks(
            &packet,
            &geom,
            (y_vis_min, y_vis_max),
            self.display_options.show_date_on_y,
            &plot_resp.transform,
            ui,
        );

        // NOTE: `blocked_y_pixels` records the screen-Y positions of the two
        // draggable time-selector handles so ROI hit-testing yields to them.
        let blocked_y_pixels =
            self.draw_time_selector_band(&geom, &plot_resp.transform, ui.painter());

        // Render and interact with SpectrogramROIs directly on the waterfall plot too.
        self.handle_and_draw_rois(
            RoiOverlayContext {
                blocked_y_pixels: &blocked_y_pixels,
                plot_kind: SgRoiPlot::Waterfall,
                x_bounds: (geom.x_origin, geom.x_end),
            },
            spectrogram_manager,
            &plot_resp,
            commands,
            ui,
        );
    }

    fn maybe_rebuild_waterfall_image(
        &mut self,
        packet: &WrappedSpectrogramData,
        geom: &WaterfallGeometry,
        current_key: usize,
        is_new_spec: bool,
        ctx: &egui::Context,
    ) {
        let data_changed = self.waterfall_cache.image_key != Some(current_key);
        let pad_changed = self.waterfall_cache.padded_rows != Some(geom.padded_rows);
        let z_score_changed =
            self.waterfall_cache.z_score_in_time != self.display_options.z_score_in_time;
        if z_score_changed {
            // Re-fit LUT bounds and levels to the new value domain (z-score vs raw counts).
            self.lut_flags.initialized = false;
            self.lut_flags.dirty = true;
        }
        let should_update = (!self.pause_visual || is_new_spec || pad_changed || z_score_changed)
            && (data_changed || pad_changed || z_score_changed || self.lut_flags.dirty);
        if !should_update || self.waterfall_plot.is_none() {
            return;
        }

        let (data, min_val, max_val) =
            build_waterfall_buffer(packet, geom, self.display_options.z_score_in_time);

        if data_changed || z_score_changed {
            self.refresh_waterfall_lut(&data, geom, (min_val, max_val), ctx);
        }

        let Some(plot) = &mut self.waterfall_plot else {
            return;
        };
        plot.set_auto_reset_zoom(false);
        plot.clear_images();

        let lut_rgba: Vec<[u8; 4]> = self
            .lut_state
            .get_lookup_table(256)
            .iter()
            .map(Color32::to_array)
            .collect();
        let vmin = self.lut_state.levels.0;
        let vmax = self.lut_state.levels.1.max(vmin + 1e-6_f64);
        let colormap = Colormap::from_colors(&lut_rgba, vmin, vmax)
            .unwrap_or_else(|| Colormap::viridis(vmin, vmax));
        let geometry = ImageGeometry {
            alpha: 1.0_f32,
            origin: (geom.x_origin, 0.0_f64),
            scale: (geom.x_scale, 1.0_f64),
        };

        let width_u32 = u32::try_from(geom.channels).unwrap_or(u32::MAX);
        let height_u32 = u32::try_from(geom.padded_rows).unwrap_or(u32::MAX);
        if let Err(err) =
            plot.add_image_with_geometry(width_u32, height_u32, &data, colormap, geometry)
        {
            tracing::warn!("Failed to add waterfall image: {err}");
        }

        self.waterfall_cache.image_key = Some(current_key);
        self.waterfall_cache.padded_rows = Some(geom.padded_rows);
        self.waterfall_cache.z_score_in_time = self.display_options.z_score_in_time;
        self.lut_flags.dirty = false;
    }

    fn refresh_waterfall_lut(
        &mut self,
        data: &[f32],
        geom: &WaterfallGeometry,
        value_range: (f32, f32),
        ctx: &egui::Context,
    ) {
        let Some(real_data) = data.get(geom.pad_rows.saturating_mul(geom.channels)..) else {
            return;
        };
        let stride = (real_data.len() / 8192).max(1);
        let samples: Vec<f64> = real_data
            .iter()
            .step_by(stride)
            .map(|&val| f64::from(val))
            .collect();
        if apply_lut_data(
            &mut self.lut_state,
            &mut self.lut_flags.auto_level,
            &mut self.lut_flags.initialized,
            &samples,
            value_range.0,
            value_range.1,
        ) {
            ctx.request_repaint();
        }
    }

    fn reset_waterfall_empty(&mut self, message: &str, ui: &mut egui::Ui) {
        if let Some(plot) = &mut self.waterfall_plot {
            plot.clear();
        }
        self.waterfall_cache.image_key = None;
        self.waterfall_cache.padded_rows = None;
        ui.centered_and_justified(|centered_ui| {
            centered_ui.label(message);
        });
    }

    fn sync_waterfall_markers(
        &mut self,
        packet: &WrappedSpectrogramData,
        geom: &WaterfallGeometry,
        current_key: usize,
        ctx: &egui::Context,
    ) {
        let Some(plot) = &mut self.waterfall_plot else {
            return;
        };

        let max_row = crate::usize_to_f64(geom.n_rows);
        if self.time_selector_enabled
            && let Some((h1, h2)) = self.selector_handles
        {
            if let Some((_, y1)) = plot.marker_position(h1) {
                self.selector_range.0 = (geom.y_len - y1).clamp(0.0_f64, max_row);
            }
            if let Some((_, y2)) = plot.marker_position(h2) {
                self.selector_range.1 = (geom.y_len - y2).clamp(0.0_f64, max_row);
            }
        }

        let effective_key = if self.pause_visual {
            self.waterfall_cache.image_key.unwrap_or(current_key)
        } else {
            current_key
        };
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ctx);
        let markers_key = (
            effective_key,
            geom.padded_rows,
            self.display_options.show_break_lines,
            self.time_selector_enabled,
        );
        if self.waterfall_cache.markers_key != Some(markers_key) {
            plot.clear_markers();
            self.selector_handles = None;

            if self.display_options.show_break_lines && geom.n_rows > 1 {
                add_break_line_markers(plot, packet, geom, tokens.colors.status.error);
            }

            if self.time_selector_enabled {
                let mut m1 =
                    Marker::hline(geom.y_len - self.selector_range.0.clamp(0.0_f64, max_row))
                        .with_line_style(LineStyle::Solid)
                        .with_line_width(2.0_f32)
                        .with_draggable(true);
                m1.color = tokens.colors.accent.accent;
                let h1 = plot.add_marker_data(&m1);

                let mut m2 =
                    Marker::hline(geom.y_len - self.selector_range.1.clamp(0.0_f64, max_row))
                        .with_line_style(LineStyle::Solid)
                        .with_line_width(2.0_f32)
                        .with_draggable(true);
                m2.color = tokens.colors.accent.accent;
                let h2 = plot.add_marker_data(&m2);
                self.selector_handles = Some((h1, h2));
            }

            self.waterfall_cache.markers_key = Some(markers_key);
        } else if self.time_selector_enabled
            && let Some((h1, h2)) = self.selector_handles
        {
            plot.set_marker_position(
                h1,
                0.0_f64,
                geom.y_len - self.selector_range.0.clamp(0.0_f64, max_row),
            );
            plot.set_marker_position(
                h2,
                0.0_f64,
                geom.y_len - self.selector_range.1.clamp(0.0_f64, max_row),
            );
        }
    }

    fn update_bar_histogram_cache(&mut self, packet: &WrappedSpectrogramData) {
        let heights: Vec<f64> = if self.time_selector_enabled && !packet.spectrogram.is_empty() {
            let n_rows = packet.spectrogram.len();
            let (lo, hi) = self.normalise_selector(n_rows);
            let mut acc = vec![0.0_f64; packet.spect_channels];
            for rev_idx in lo..hi {
                let row_idx = n_rows.saturating_sub(1).saturating_sub(rev_idx);
                if let Some(row) = packet.spectrogram.get(row_idx) {
                    for (acc_bin, &val) in
                        acc.iter_mut().zip(row.iter()).take(packet.spect_channels)
                    {
                        *acc_bin += val;
                    }
                }
            }
            acc
        } else {
            packet.latest_spectrum.as_ref().map_or_else(
                || vec![0.0_f64; packet.spect_channels],
                |arr| arr.iter().copied().collect(),
            )
        };
        let x_vals: Vec<f64> = energy_axis(packet).map_or_else(
            || (0..heights.len()).map(crate::usize_to_f64).collect(),
            |arr| arr.to_vec(),
        );
        let len = x_vals.len().min(heights.len());
        self.last_bar_x = x_vals.get(..len).unwrap_or_default().to_vec();
        self.last_bar_heights = heights.get(..len).unwrap_or_default().to_vec();
    }
}

fn add_break_line_markers(
    plot: &mut rsplot::Plot1D,
    packet: &WrappedSpectrogramData,
    geom: &WaterfallGeometry,
    error_color: Color32,
) {
    let expected_dt = packet.save_interval.max(1e-6_f64);
    let mut break_rows: Vec<f64> = Vec::new();
    let mut prev: Option<f64> = None;
    let mut prev_idx: Option<usize> = None;
    for (idx, &timestamp) in packet.timestamp_deque.iter().enumerate() {
        if timestamp <= 0.0_f64 {
            continue;
        }
        if let (Some(prev_ts), Some(p_idx)) = (prev, prev_idx)
            && (timestamp - prev_ts).abs() > f64::mul_add(expected_dt, 1.5_f64, 1.0_f64)
        {
            let row = crate::usize_to_f64(geom.n_rows.saturating_sub(1).saturating_sub(p_idx));
            break_rows.push(row.max(0.0_f64));
        }
        prev = Some(timestamp);
        prev_idx = Some(idx);
    }
    let [red, green, blue, _] = error_color.to_srgba_unmultiplied();
    let break_color = Color32::from_rgba_unmultiplied(red, green, blue, 180);
    for row in break_rows {
        let mut marker = Marker::hline(geom.y_len - row)
            .with_line_style(LineStyle::Dashed)
            .with_line_width(2.0_f32)
            .with_draggable(false);
        marker.color = break_color;
        plot.add_marker_data(&marker);
    }
}

fn bar_plot_fingerprint(
    bar_x: &[f64],
    bar_heights: &[f64],
    bar_color: Color32,
    x_origin: f64,
    x_end: f64,
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mix = |mut acc: u64, val: u64| -> u64 {
        acc ^= val;
        acc.wrapping_mul(FNV_PRIME)
    };
    let mut hash = FNV_OFFSET;
    hash = mix(hash, bar_x.len() as u64);
    hash = mix(hash, bar_x.first().map_or(0, |val| val.to_bits()));
    hash = mix(hash, bar_x.last().map_or(0, |val| val.to_bits()));
    hash = mix(hash, bar_heights.len() as u64);
    hash = mix(hash, bar_heights.as_ptr() as usize as u64);
    hash = mix(hash, bar_heights.first().map_or(0, |val| val.to_bits()));
    hash = mix(hash, bar_heights.last().map_or(0, |val| val.to_bits()));
    hash = mix(hash, u64::from(u32::from_le_bytes(bar_color.to_array())));
    hash = mix(hash, x_origin.to_bits());
    mix(hash, x_end.to_bits())
}

fn build_waterfall_buffer(
    packet: &WrappedSpectrogramData,
    geom: &WaterfallGeometry,
    z_score_in_time: bool,
) -> (Vec<f32>, f32, f32) {
    let mut data = vec![0.0_f32; geom.padded_rows.saturating_mul(geom.channels)];
    let mut min_val = 0.0_f32;
    let mut max_val = 0.0_f32;

    for (row_idx, spec) in packet.spectrogram.iter().enumerate().take(geom.n_rows) {
        let row_offset = geom
            .pad_rows
            .saturating_add(row_idx)
            .saturating_mul(geom.channels);
        for (col_idx, &val) in spec.iter().enumerate().take(geom.channels) {
            let val_f32 = crate::f64_to_f32(val);
            if let Some(slot) = data.get_mut(row_offset.saturating_add(col_idx)) {
                *slot = val_f32;
            }
            if val_f32.is_finite() && val_f32 > max_val {
                max_val = val_f32;
            }
        }
    }

    if z_score_in_time {
        let (z_min, z_max) =
            z_score_waterfall_in_time(&mut data, geom.pad_rows, geom.n_rows, geom.channels);
        min_val = z_min;
        max_val = z_max;
    }

    (data, min_val, max_val)
}

fn draw_no_spectrogram_selected(ui: &mut egui::Ui) {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    ui.centered_and_justified(|centered_ui| {
        centered_ui.vertical_centered(|col_ui| {
            col_ui.add_space((col_ui.available_height() * 0.35_f32).max(8.0_f32));
            col_ui.label(
                egui::RichText::new("No spectrogram selected")
                    .strong()
                    .color(tokens.colors.text.primary),
            );
            col_ui.add_space(tokens.size.gap_xs);
            col_ui.weak("Use Start New or Load in the sidebar to begin.");
        });
    });
}

fn draw_waterfall_y_ticks(
    packet: &WrappedSpectrogramData,
    geom: &WaterfallGeometry,
    y_vis: (f64, f64),
    show_date_on_y: bool,
    transform: &rsplot::Transform,
    ui: &egui::Ui,
) {
    let area = transform.area;
    let painter = ui.painter();
    let text_color = ui.visuals().text_color();
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let tick_stroke = egui::Stroke::new(1.0_f32, tokens.colors.line.divider);
    let font = egui::FontId::proportional((tokens.typography.small - 0.5_f32).max(9.0_f32));
    let metrics = UiMetrics::from_ui(ui);
    let n_ticks = waterfall_y_tick_count(area.height(), metrics.em);
    let y_lo_vis = y_vis.0.min(y_vis.1);
    let y_hi_vis = y_vis.0.max(y_vis.1);
    let y_span = (y_hi_vis - y_lo_vis).max(1e-6_f64);
    let denom = crate::usize_to_f64(n_ticks.saturating_sub(1).max(1));

    for idx in 0..n_ticks {
        let frac = crate::usize_to_f64(idx) / denom;
        let y_pos = frac.mul_add(y_span, y_lo_vis);
        let py = transform.data_to_pixel(geom.x_origin, y_pos).y;
        if py < area.top() - 1.0_f32 || py > area.bottom() + 1.0_f32 {
            continue;
        }
        painter.line_segment(
            [
                egui::pos2(area.left() - 4.0_f32, py),
                egui::pos2(area.left(), py),
            ],
            tick_stroke,
        );
        let rev_float = (geom.y_len - y_pos).round();
        if rev_float >= 0.0_f64 {
            let rev_idx = crate::f64_to_usize_saturating(rev_float);
            if rev_idx < geom.n_rows {
                let ts = packet
                    .timestamp_deque
                    .get(geom.n_rows.saturating_sub(1).saturating_sub(rev_idx))
                    .copied()
                    .unwrap_or(0.0_f64);
                let label = format_y_timestamp(ts, show_date_on_y);
                if !label.is_empty() {
                    painter.text(
                        egui::pos2(area.left() - 6.0_f32, py),
                        egui::Align2::RIGHT_CENTER,
                        label,
                        font.clone(),
                        text_color,
                    );
                }
            }
        }
    }
}

pub(super) fn waterfall_y_tick_count(plot_height: f32, em: f32) -> usize {
    if !plot_height.is_finite() || plot_height <= 0.0_f32 || !em.is_finite() || em <= 0.0_f32 {
        return 3;
    }
    crate::f64_to_usize_saturating(f64::from(
        (plot_height / (em * 2.2_f32))
            .floor()
            .clamp(3.0_f32, 10.0_f32),
    ))
}

fn sg_plot_interaction_mode(
    plot_area: egui::Rect,
    x_limits: (f64, f64),
    roi_interaction: &SgRoiInteraction,
    spectrogram_manager: &SpectrogramManager,
    ui: &egui::Ui,
) -> PlotInteractionMode {
    if roi_interaction.is_active() || ui.input(|inp| inp.modifiers.shift) {
        return PlotInteractionMode::Select;
    }
    let (x_lo, x_hi) = x_limits;
    if plot_area.width() <= 1.0_f32
        || plot_area.height() <= 1.0_f32
        || (x_hi - x_lo).abs() <= f64::EPSILON
    {
        return PlotInteractionMode::Pan;
    }

    let pointer = ui.input(|inp| {
        if inp.pointer.primary_down() {
            inp.pointer.press_origin().or_else(|| inp.pointer.hover_pos())
        } else {
            inp.pointer.hover_pos()
        }
    });
    let Some(pos) = pointer else {
        return PlotInteractionMode::Pan;
    };
    if !plot_area.contains(pos) {
        return PlotInteractionMode::Pan;
    }

    let x_to_px = |x: f64| -> f32 {
        let frac = ((x - x_lo) / (x_hi - x_lo)).clamp(-4.0_f64, 5.0_f64);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "Screen-pixel coordinate clamped to a small multiple of widget width"
        )]
        let offset = (frac * f64::from(plot_area.width())) as f32;
        plot_area.left() + offset
    };
    if hit_test_sg_rois(
        &spectrogram_manager.roi_registry,
        roi_interaction,
        &x_to_px,
        pos.x,
    )
    .is_some()
    {
        PlotInteractionMode::Select
    } else {
        PlotInteractionMode::Pan
    }
}
