//! Interactive ROI band overlay, drag/resize hit-testing, label staggering, and edit modal.

mod edit_modal;
mod interaction;
mod overlay;
#[cfg(test)]
mod tests;

use std::fmt;

use eframe::egui::{self, Rect, Ui};
use luracs_core::{NuclideLibrary, RoiManager};
use luracs_domain::{Roi, RoiEvent, RoiViewState};

pub(super) const MIN_ROI_WIDTH: f64 = 1e-3_f64;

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

/// Returns `true` when M1 dragging should be reserved for ROI creation/editing rather than
/// panning the underlying `rsplot::Plot1D` canvas.
#[must_use]
pub fn should_suppress_plot_pan(
    ui: &Ui,
    plot_area: Rect,
    roi_manager: &RoiManager,
    owned_spectrum: Option<&str>,
    view: &RoiViewState,
    x_to_px: &dyn Fn(f64) -> f32,
) -> bool {
    if view.interaction.is_active() || ui.input(|inp| inp.modifiers.shift) {
        return true;
    }
    if plot_area.width() <= 1.0_f32 || plot_area.height() <= 1.0_f32 {
        return false;
    }

    let pointer = ui.input(|inp| {
        if inp.pointer.primary_down() {
            inp.pointer.press_origin().or_else(|| inp.pointer.hover_pos())
        } else {
            inp.pointer.hover_pos()
        }
    });
    let Some(pos) = pointer else {
        return false;
    };
    if !plot_area.contains(pos) {
        return false;
    }

    let is_visible = |roi: &Roi| -> bool {
        owned_spectrum.is_none_or(|owned| roi.owner_spectrum.as_deref() == Some(owned))
    };
    interaction::hit_test_rois(roi_manager.registry(), &is_visible, x_to_px, pos.x).is_some()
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
        interaction::update_active_drag(
            plot_response,
            input.roi_manager,
            view,
            axis.px_to_x,
            &mut events,
            commands,
        );
    }

    let (hovered_tag, hovered_edge) = interaction::handle_roi_pointer(
        input.editable,
        &mut interaction::PointerDispatchCtx {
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

    overlay::render_roi_bands(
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
        overlay::render_roi_tooltip(plot_response, roi, input.editable);
    }

    if input.editable {
        edit_modal::render_roi_edit_modal(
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
