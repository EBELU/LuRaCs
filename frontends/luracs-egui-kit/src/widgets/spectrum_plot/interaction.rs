//! Toolbar controls, interactive ROI overlays, keyboard shortcuts, peak snap, and cursor readout.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, Sizing};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::text::TextField;
use eframe::egui::{self, FontId, Rect, StrokeKind};
use iridium::{EmissionKind, NuclideId};

use super::math::{
    eval_spectrum_for_plot, primary_spectrum_for_view, refit_y_preserving_x, snap_peak_bounds,
    sync_norm_drag_bound, visible_y_range,
};
use super::plot_builder::apply_y_axis_lock;
use super::{BkgDisplayMode, CpsPreference, SpectrumPlotState, set_bkg_mode};
use crate::layout::{UiMetrics, toolbar};
use crate::widgets::plot_bounds::{f64_to_f32, f64_to_i64_saturating};
use crate::widgets::roi_view::{RoiAxisMap, RoiOverlayInput};
use crate::widgets::{LegendEntry, draw_plot_legend, draw_rois};
use luracs_core::settings::Settings;
use luracs_core::{AppCommand, MatchOptions, NewRoi, RoiManager, SpectrumManager};
use luracs_domain::{EmissionSummary, RoiEvent, RoiInteraction};

pub(super) struct PlotOverlayCtx<'ctx> {
    pub(super) commands: &'ctx mut Vec<AppCommand>,
    pub(super) legend_entries: &'ctx [LegendEntry],
    pub(super) response: &'ctx rsplot::PlotResponse,
    pub(super) roi_manager: &'ctx RoiManager,
    pub(super) settings: &'ctx Settings,
    pub(super) spectrum_manager: &'ctx SpectrumManager,
    pub(super) state: &'ctx mut SpectrumPlotState,
}

#[derive(Clone, Copy)]
struct PlotShortcuts(u8);

impl PlotShortcuts {
    const COPY: u8 = 1_u8 << 0_u8;
    const DELETE: u8 = 1_u8 << 1_u8;
    const ESCAPE: u8 = 1_u8 << 2_u8;
    const PASTE: u8 = 1_u8 << 3_u8;
    const RESET: u8 = 1_u8 << 4_u8;
    const TOGGLE_LOG: u8 = 1_u8 << 5_u8;

    const fn has(self, flag: u8) -> bool {
        (self.0 & flag) != 0_u8
    }
}

fn create_and_select_roi(
    state: &SpectrumPlotState,
    lo: f64,
    hi: f64,
    commands: &mut Vec<AppCommand>,
) {
    let mut new_roi = NewRoi::new(lo, hi);
    new_roi.owner_spectrum.clone_from(&state.owned_spectrum);
    commands.push(AppCommand::AddAndSelectRoi(Box::new(new_roi)));
}

fn draw_live_drag_readout(
    ui: &egui::Ui,
    plot_area: Rect,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    commands: &mut Vec<AppCommand>,
) {
    let dragged_tag = match &state.roi_view.interaction {
        RoiInteraction::DraggingEdge { tag, .. } | RoiInteraction::DraggingRegion { tag, .. } => {
            tag.clone()
        }
        RoiInteraction::Creating { .. } | RoiInteraction::Editing { .. } | RoiInteraction::Idle => {
            state.last_live_drag_eval = None;
            return;
        }
    };

    let current_bounds = roi_manager.get_roi(&dragged_tag).map(|roi| roi.roi_bound);
    if let Some(bounds) = current_bounds
        && state.last_live_drag_eval.as_ref() != Some(&(dragged_tag.clone(), bounds))
    {
        commands.push(AppCommand::FitRoi {
            tag: dragged_tag.clone(),
            update_all: true,
        });
        state.last_live_drag_eval = Some((dragged_tag.clone(), bounds));
    }

    let evaluated_roi = primary_spectrum_for_view(state, spectrum_manager)
        .and_then(|spec| spec.rois.get(&dragged_tag));
    let Some(roi) = evaluated_roi.or_else(|| roi_manager.get_roi(&dragged_tag)) else {
        return;
    };

    let text = roi.fit.as_ref().map_or_else(
        || {
            format!(
                "{}: {:.1}–{:.1}  |  Counts: {:.0}",
                roi.alias, roi.roi_bound.0, roi.roi_bound.1, roi.roi_counts
            )
        },
        |fit| {
            format!(
                "{}: {:.1}–{:.1}  |  Net: {:.0} ± {:.0}  |  μ: {:.2}  |  FWHM: {:.2}",
                roi.alias,
                roi.roi_bound.0,
                roi.roi_bound.1,
                fit.n,
                fit.n_err,
                fit.mu(),
                fit.fwhm()
            )
        },
    );

    let painter = ui.painter_at(plot_area);
    let pad = egui::vec2(6.0_f32, 4.0_f32);
    let margin = egui::vec2(6.0_f32, 6.0_f32);
    let max_text_w = (pad.x + margin.x)
        .mul_add(-2.0_f32, plot_area.width())
        .max(40.0_f32);
    let tokens = crate::theme_egui::tokens_from_ctx(ui.ctx());
    let galley = painter.layout(
        text,
        FontId::monospace(tokens.typography.small),
        tokens.colors.text.primary,
        max_text_w,
    );
    let bg_size = egui::vec2(
        pad.x.mul_add(2.0_f32, galley.size().x),
        pad.y.mul_add(2.0_f32, galley.size().y),
    );
    let max_x = (plot_area.right() - bg_size.x - margin.x).max(plot_area.left() + margin.x);
    let max_y = (plot_area.bottom() - bg_size.y - margin.y).max(plot_area.top() + margin.y);
    let bg_min = egui::pos2(
        (plot_area.left() + margin.x).clamp(plot_area.left(), max_x),
        (plot_area.top() + margin.y).clamp(plot_area.top(), max_y),
    );
    let bg_rect = Rect::from_min_size(bg_min, bg_size).intersect(plot_area);
    let text_pos = egui::pos2(bg_rect.min.x + pad.x, bg_rect.min.y + pad.y);
    painter.rect_filled(
        bg_rect,
        4.0_f32,
        ui.visuals().window_fill.gamma_multiply(0.92_f32),
    );
    painter.rect_stroke(
        bg_rect,
        4.0_f32,
        ui.visuals().window_stroke(),
        StrokeKind::Inside,
    );
    painter.galley(text_pos, galley, ui.visuals().text_color());
}

fn format_cursor_channel_str(
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    energy_x: f64,
) -> String {
    state
        .owned_spectrum
        .clone()
        .and_then(|name| {
            let spectrum = spectrum_manager.get_spectrum(&name)?;
            let channel = spectrum.get_channel_from_energy(energy_x);
            let val = if state.bkg_mode.transforms_primary() {
                let eval = eval_spectrum_for_plot(state, &name, spectrum)?;
                let raw = eval.primary.get(channel).copied().unwrap_or(0.0_f64);
                if state.log && !state.bkg_mode.is_signed(&state.bkg_options) {
                    raw.max(1e-6_f64).log10()
                } else {
                    raw
                }
            } else {
                let y_vals = spectrum.get_foreground(state.log, state.cps)?;
                y_vals.get(channel).copied().unwrap_or(0.0_f64)
            };
            Some(if state.cps {
                format!("Chn: {channel}, #: {val:.4} CPS ")
            } else {
                format!("Chn: {channel}, #: {} ", f64_to_i64_saturating(val))
            })
        })
        .unwrap_or_default()
}

fn handle_double_click_peak_snap(
    response: &egui::Response,
    transform: &rsplot::Transform,
    state: &SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    commands: &mut Vec<AppCommand>,
) {
    if !response.double_clicked() {
        return;
    }
    let Some(pos) = response.interact_pointer_pos() else {
        return;
    };
    if !transform.area.contains(pos) {
        return;
    }
    let click_x = transform.pixel_to_data(pos).0;
    if click_x.is_finite()
        && let Some((lo, hi)) = primary_spectrum_for_view(state, spectrum_manager)
            .and_then(|spec| snap_peak_bounds(spec, click_x))
    {
        create_and_select_roi(state, lo, hi, commands);
    }
}

fn handle_plot_shortcuts(
    ui: &egui::Ui,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    hover_data_x: Option<f64>,
    modal_open: bool,
    commands: &mut Vec<AppCommand>,
) {
    if !ui.is_enabled()
        || modal_open
        || state.roi_view.edit_draft.is_some()
        || ui.ctx().egui_wants_keyboard_input()
    {
        return;
    }

    let shortcuts = read_plot_shortcuts(ui);
    if shortcuts.has(PlotShortcuts::DELETE)
        && let Some(tag) = roi_manager.selected_roi().map(str::to_owned)
    {
        commands.push(AppCommand::RemoveRoi { tag });
    }
    if shortcuts.has(PlotShortcuts::ESCAPE) {
        if state.roi_view.interaction.is_active() {
            state.roi_view.interaction = RoiInteraction::default();
        } else {
            commands.push(AppCommand::SelectRoi(None));
        }
    }
    if shortcuts.has(PlotShortcuts::RESET) {
        state.request_reset();
    }
    if shortcuts.has(PlotShortcuts::TOGGLE_LOG) {
        state.log = !state.log;
        refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
    }
    if shortcuts.has(PlotShortcuts::COPY)
        && let Some(width) = roi_manager.selected_roi_width()
    {
        ui.ctx().copy_text(format!("roi:{width}"));
    }
    if shortcuts.has(PlotShortcuts::PASTE)
        && let Some(center_x) = hover_data_x
    {
        paste_roi_from_clipboard(ui, center_x, state.owned_spectrum.as_deref(), commands);
    }
}

fn handle_roi_events(
    roi_events: Vec<RoiEvent>,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    commands: &mut Vec<AppCommand>,
) {
    for event in roi_events {
        match event {
            RoiEvent::SettingsUpdated(tag) => {
                if state.norm_roi.as_deref() == Some(tag.as_str()) {
                    state.norm_drag_bound = None;
                    refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
                }
                commands.push(AppCommand::FitRoi {
                    tag,
                    update_all: true,
                });
            }
            RoiEvent::CreateRequested { lo, hi } => {
                create_and_select_roi(state, lo, hi, commands);
            }
            RoiEvent::DeleteRequested(tag) => {
                commands.push(AppCommand::RemoveRoi { tag });
            }
            RoiEvent::Selected(_) | RoiEvent::Deselected => {}
        }
    }
}

fn paste_roi_from_clipboard(
    ui: &egui::Ui,
    center_x: f64,
    owner_spectrum: Option<&str>,
    commands: &mut Vec<AppCommand>,
) {
    ui.input(|inp| {
        for event in &inp.events {
            if let egui::Event::Paste(paste) = event
                && let Some(width) = paste
                    .strip_prefix("roi:")
                    .and_then(|value| value.parse::<f64>().ok())
            {
                commands.push(AppCommand::PasteRoiAt {
                    center_x,
                    owner_spectrum: owner_spectrum.map(str::to_owned),
                    width,
                });
            }
        }
    });
}

fn populate_cursor_emission_lines(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    matched: &luracs_domain::Emission,
) {
    // Annihilation renders only the 511 keV line; nuclide matches render all significant emissions.
    let emissions: Vec<EmissionSummary> = if matched.is_annihilation() {
        matched
            .energy_kev
            .as_ref()
            .map(|energy| EmissionSummary {
                energy_kev: iridium::Uncertain::new(energy.value.mean(), energy.value.std_dev()),
                intensity_pct: matched.intensity_percent.as_ref().map_or(
                    iridium::Uncertain::exact(100.0_f64),
                    |intensity| {
                        iridium::Uncertain::new(intensity.value.mean(), intensity.value.std_dev())
                    },
                ),
                kind: matched.r#type,
            })
            .into_iter()
            .collect()
    } else if let Some(id) = matched.parent_nuclide {
        spectrum_manager
            .nuclide_library
            .get_nuclide(id)
            .map_or_else(Vec::new, |nuclide| nuclide.emissions())
    } else {
        Vec::new()
    };

    for em in emissions {
        if !em.is_photon() {
            continue;
        }
        let intensity = em.intensity_pct.value;
        if !intensity.is_finite() || intensity < 9.5_f64 {
            continue;
        }
        let energy = em.energy_kev.value;
        if !energy.is_finite() {
            continue;
        }
        let is_xray = matches!(em.kind, Some(EmissionKind::XRay));
        let line_height = Some((f64_to_f32(intensity) / 100.0_f32).clamp(0.0_f32, 1.0_f32));
        state
            .cursor_emission_lines
            .push((energy, is_xray, line_height));
    }
}

fn read_plot_shortcuts(ui: &egui::Ui) -> PlotShortcuts {
    ui.input(|inp| {
        let no_mods = !inp.modifiers.ctrl && !inp.modifiers.alt && !inp.modifiers.mac_cmd;
        let cmd = inp.modifiers.ctrl || inp.modifiers.mac_cmd;
        let copy_event = inp.events.iter().any(|ev| matches!(ev, egui::Event::Copy));
        let paste_event = inp
            .events
            .iter()
            .any(|ev| matches!(ev, egui::Event::Paste(_)));
        let mut bits = 0_u8;
        if copy_event || (cmd && inp.key_pressed(egui::Key::C)) {
            bits |= PlotShortcuts::COPY;
        }
        if inp.key_pressed(egui::Key::Delete) || inp.key_pressed(egui::Key::Backspace) {
            bits |= PlotShortcuts::DELETE;
        }
        if inp.key_pressed(egui::Key::Escape) {
            bits |= PlotShortcuts::ESCAPE;
        }
        if paste_event || (cmd && inp.key_pressed(egui::Key::V)) {
            bits |= PlotShortcuts::PASTE;
        }
        if no_mods && inp.key_pressed(egui::Key::R) {
            bits |= PlotShortcuts::RESET;
        }
        if no_mods && inp.key_pressed(egui::Key::L) {
            bits |= PlotShortcuts::TOGGLE_LOG;
        }
        PlotShortcuts(bits)
    })
}

pub(super) fn refresh_cursor_state(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) {
    if state.is_cursor_enabled() {
        update_cursor(state, spectrum_manager, settings);
    } else {
        state.cursor_info.clear();
        state.cursor_nuclide = None;
        state.cursor_emission_lines.clear();
    }
}

pub(super) fn render_plot_overlays(ui: &mut egui::Ui, ctx: &mut PlotOverlayCtx<'_>) {
    let transform = &ctx.response.transform;
    let roi_modal_was_open = ctx.state.roi_view.edit_draft.is_some();
    let x_to_px = |x_kev: f64| transform.data_to_pixel(x_kev, 0.0_f64).x;
    let px_to_x = |px_x: f32| {
        transform
            .pixel_to_data(egui::pos2(px_x, transform.area.center().y))
            .0
    };
    let roi_input = RoiOverlayInput {
        editable: true,
        nuclide_library: &ctx.spectrum_manager.nuclide_library,
        owned_spectrum: ctx.state.owned_spectrum.as_deref(),
        roi_manager: ctx.roi_manager,
    };
    let roi_axis = RoiAxisMap {
        px_to_x: &px_to_x,
        x_to_px: &x_to_px,
    };
    let roi_events = draw_rois(
        ui,
        &ctx.response.response,
        transform.area,
        &roi_input,
        &mut ctx.state.roi_view,
        &roi_axis,
        ctx.commands,
    );
    sync_norm_drag_bound(ctx.state, ctx.roi_manager);
    handle_roi_events(
        roi_events,
        ctx.state,
        ctx.spectrum_manager,
        ctx.roi_manager,
        ctx.commands,
    );

    let hover_data_x = ctx
        .response
        .response
        .hover_pos()
        .filter(|pos| transform.area.contains(*pos))
        .map(|pos| transform.pixel_to_data(pos).0)
        .filter(|x_kev| x_kev.is_finite());

    handle_plot_shortcuts(
        ui,
        ctx.state,
        ctx.spectrum_manager,
        ctx.roi_manager,
        hover_data_x,
        roi_modal_was_open,
        ctx.commands,
    );
    handle_double_click_peak_snap(
        &ctx.response.response,
        transform,
        ctx.state,
        ctx.spectrum_manager,
        ctx.commands,
    );
    draw_live_drag_readout(
        ui,
        transform.area,
        ctx.state,
        ctx.spectrum_manager,
        ctx.roi_manager,
        ctx.commands,
    );
    if !ctx.legend_entries.is_empty() {
        draw_plot_legend(ui, transform.area, ctx.legend_entries);
    }

    sync_bounds_and_cursor(
        ctx.response,
        ctx.state,
        ctx.spectrum_manager,
        Some(ctx.roi_manager),
        ctx.settings,
    );
}

pub(super) fn render_toolbar(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    ui: &mut egui::Ui,
    commands: &mut Vec<AppCommand>,
) {
    let metrics = UiMetrics::from_ui(ui);
    let combo_w = metrics.clamp_em(12.5_f32, 136.0_f32, 190.0_f32);
    let cursor_w = metrics.clamp_em(18.0_f32, 140.0_f32, 280.0_f32);
    toolbar(ui, |ui| {
        render_toolbar_buttons(state, spectrum_manager, roi_manager, ui, commands);

        let mut new_mode = state.bkg_mode;
        crate::widgets::CraftSelect::pairs(
            "spectrum_bkg_mode",
            &mut new_mode,
            BkgDisplayMode::ALL
                .into_iter()
                .map(|mode| (mode, mode.label())),
        )
        .a11y_label("Background mode")
        .width(combo_w)
        .show(ui);
        if new_mode != state.bkg_mode {
            set_bkg_mode(
                state,
                spectrum_manager,
                Some(roi_manager),
                new_mode,
                commands,
            );
        }

        let mut info = state.cursor_info.clone();
        ui.allocate_ui(egui::vec2(cursor_w, ui.spacing().interact_size.y), |ui| {
            TextField::new("Cursor info", Bind::bound(&mut info))
                .placeholder("Cursor")
                .read_only(true)
                .sizing(Sizing::FillWidth)
                .show(ui);
        });
    });
}

fn render_toolbar_buttons(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: &RoiManager,
    ui: &mut egui::Ui,
    commands: &mut Vec<AppCommand>,
) {
    if Button::new("Reset Zoom")
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked()
    {
        state.request_reset();
    }

    let lock_label = if state.is_y_axis_locked() {
        "Unlock y-axis"
    } else {
        "Lock y-axis"
    };
    if Button::new(lock_label)
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked()
    {
        state.y_axis_lock = state.y_axis_lock.toggled();
        let locked = state.is_y_axis_locked();
        if let Some(plot_widget) = &mut state.plot {
            apply_y_axis_lock(plot_widget, locked);
        }
    }

    if Button::new("Log")
        .variant(if state.log {
            Variant::look(Emphasis::Soft, Tone::Accent)
        } else {
            Variant::GHOST
        })
        .show(ui)
        .clicked()
    {
        state.log = !state.log;
        refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
    }

    let cps_enabled = !state.bkg_mode.forces_cps();
    if Button::new("CPS")
        .variant(if state.cps {
            Variant::look(Emphasis::Soft, Tone::Accent)
        } else {
            Variant::GHOST
        })
        .enabled(cps_enabled)
        .show(ui)
        .clicked()
    {
        state.cps = !state.cps;
        state.user_cps_pref = CpsPreference::from_bool(state.cps);
        refit_y_preserving_x(state, spectrum_manager, Some(roi_manager));
    }

    if Button::new("Cursor")
        .variant(if state.is_cursor_enabled() {
            Variant::look(Emphasis::Soft, Tone::Accent)
        } else {
            Variant::GHOST
        })
        .show(ui)
        .clicked()
    {
        let next_mode = state.cursor_mode.toggled();
        state.set_cursor_enabled(next_mode.is_enabled());
    }

    if Button::new("Add ROI")
        .variant(Variant::SECONDARY)
        .show(ui)
        .clicked()
    {
        let (lo, hi) = roi_bounds_from_view(state);
        let mut new_roi = NewRoi::new(lo, hi);
        new_roi.owner_spectrum.clone_from(&state.owned_spectrum);
        commands.push(AppCommand::AddAndFitRoi(Box::new(new_roi)));
    }
}

pub(super) fn roi_bounds_from_view(state: &SpectrumPlotState) -> (f64, f64) {
    let (x_min, x_max) = state
        .plot
        .as_ref()
        .map(|plot_widget| {
            let (x0, x1, _, _) = plot_widget.plot().limits;
            (x0, x1)
        })
        .filter(|&(x0, x1)| x1 > x0)
        .unwrap_or(state.x_range);
    let diff = (x_max - x_min).max(1e-6_f64);
    (
        f64::mul_add(diff, 0.15_f64, x_min),
        f64::mul_add(diff, 0.45_f64, x_min),
    )
}

fn sync_bounds_and_cursor(
    response: &rsplot::PlotResponse,
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    roi_manager: Option<&RoiManager>,
    settings: &Settings,
) {
    let (xmin, xmax) = (response.transform.x.min, response.transform.x.max);
    let (ymin, ymax) = (response.transform.y.min, response.transform.y.max);
    state.x_range = (xmin, xmax);
    state.y_range = (ymin, ymax);

    if state.reset_pending {
        if let Some(plot) = &mut state.plot {
            plot.set_auto_reset_zoom(false);
        }
        state.reset_pending = false;
    }

    // Re-fit y to the visible x-window each frame when y-axis lock is enabled.
    if state.is_y_axis_locked()
        && let Some((lo, hi)) = visible_y_range(state, spectrum_manager, roi_manager)
        && let Some(plot_widget) = &mut state.plot
    {
        let plot = plot_widget.plot_mut();
        let (x0, x1, y0, y1) = plot.limits;
        if (y0 - lo).abs() > 1e-9_f64 || (y1 - hi).abs() > 1e-9_f64 {
            plot.limits = (x0, x1, lo, hi);
            response.response.ctx.request_repaint();
        }
    }

    if state.is_cursor_enabled()
        && let Some(pointer) = response.response.hover_pos()
        && response.transform.area.contains(pointer)
    {
        let (x_kev, _y) = response.transform.pixel_to_data(pointer);
        if x_kev.is_finite() {
            state.cursor_x = x_kev.clamp(xmin, xmax);
        }
    }
    refresh_cursor_state(state, spectrum_manager, settings);
}

fn update_cursor(
    state: &mut SpectrumPlotState,
    spectrum_manager: &SpectrumManager,
    settings: &Settings,
) {
    let energy_x = state.cursor_x;
    let matched = spectrum_manager.nuclide_library.match_energy_with(
        energy_x,
        MatchOptions {
            match_only_shown: false,
            window: 33.0_f64,
            weight_by_intensity: false,
            filter_by_intensity_percent: 10.0_f64,
            photons_only: true,
        },
    );

    let channel_str = format_cursor_channel_str(state, spectrum_manager, energy_x);

    if let Some(emission) = &matched {
        let parent = emission
            .parent_nuclide
            .map_or_else(String::new, NuclideId::to_name);
        let e_str = emission
            .energy_kev
            .as_ref()
            .map_or_else(String::new, |qty| format!("{:.1} keV", qty.value.mean()));
        let is_th = emission.parent_nuclide.is_some_and(|id| {
            spectrum_manager
                .nuclide_library
                .decay_chain_ids("Th-232 -- Chain")
                .is_some_and(|chain| chain.contains(&id))
        });
        let is_u = emission.parent_nuclide.is_some_and(|id| {
            spectrum_manager
                .nuclide_library
                .decay_chain_ids("U-238 -- Chain")
                .is_some_and(|chain| chain.contains(&id))
        });
        let suffix = if is_th {
            " (Th-232-Chain)"
        } else if is_u {
            " (U-238-Chain)"
        } else {
            ""
        };
        state.cursor_info =
            format!("E: {energy_x:<4.0} keV, {channel_str}[{parent} {e_str}{suffix}]");
        state.cursor_nuclide = emission.parent_nuclide;
    } else {
        state.cursor_info = format!("E: {energy_x:<4.0} keV, {channel_str}");
        state.cursor_nuclide = None;
    }

    state.cursor_emission_lines.clear();
    if !settings.temp.spectrum_view_emission_lines_to_cursor {
        return;
    }
    if let Some(emission) = &matched {
        populate_cursor_emission_lines(state, spectrum_manager, emission);
    }
}
