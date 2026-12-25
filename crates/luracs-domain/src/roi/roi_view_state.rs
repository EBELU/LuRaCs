//! Transient UI interaction state and modal edit drafts for ROIs.

use iridium::NuclideId;

use crate::{nuclide::Emission, roi::Roi};
use luracs_numerics::{BkgType, FitType, RoiWeighting};

/// Which boundary of an ROI is being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// Lower (`x_min`) boundary of the ROI.
    Lower,
    /// Upper (`x_max`) boundary of the ROI.
    Upper,
}

/// Editable working copy of [`Roi`] fields held while the ROI editor modal is open.
#[derive(Debug, Clone)]
pub struct RoiEditDraft {
    /// Editable display alias.
    pub alias: String,
    /// Number of edge channels per side used for continuum estimation.
    pub bkg_est_channels: i32,
    /// Selected continuum background model.
    pub bkg_type: BkgType,
    /// Selected radiation emission line attached to the ROI.
    pub emission: Option<Emission>,
    /// Selected peak shape model.
    pub fit_type: FitType,
    /// Whether overlapping ROIs may be merged into a multiplet fit.
    pub merge: bool,
    /// Whether interactive dragging on the plot is enabled.
    pub movable: bool,
    /// Live search filter text for the nuclide picker.
    pub nuclide_filter: String,
    /// Editable `(lower, upper)` ROI bounds in the spectrum's `x_axis` units.
    pub roi_bound: (f64, f64),
    /// Currently selected parent nuclide in the emission picker, if any.
    pub selected_nuclide: Option<NuclideId>,
    /// Whether the ROI editor nuclide picker displays the extended full library (`false` = common only).
    pub show_extended_nuclides: bool,
    /// Identifier tag of the ROI being edited.
    pub tag: String,
    /// Statistical weighting scheme for peak fitting.
    pub weighting: RoiWeighting,
}

/// Active mouse or modal interaction state on the ROI overlay.
#[derive(Debug, Clone, Default)]
pub enum RoiInteraction {
    /// User is Shift-dragging on the plot to define a new ROI.
    Creating {
        /// Current cursor `x` coordinate.
        current_x: f64,
        /// Anchor `x` coordinate where the drag began.
        start_x: f64,
    },
    /// User is dragging one boundary of an existing ROI.
    DraggingEdge {
        /// Boundary being moved.
        edge: Edge,
        /// Tag of the ROI being resized.
        tag: String,
    },
    /// User is translating an entire ROI (both bounds together).
    DraggingRegion {
        /// Initial cursor `x` coordinate in plot units when the drag started.
        grab_x: f64,
        /// Original `(lower, upper)` ROI bounds before the drag began.
        initial_bound: (f64, f64),
        /// Tag of the ROI being moved.
        tag: String,
    },
    /// Modal editor is open for the specified ROI.
    Editing {
        /// Tag of the ROI currently open in the editor modal.
        tag: String,
    },
    /// No ROI drag, creation, or modal edit is in progress.
    #[default]
    Idle,
}

/// UI-only selection and interaction state; persistent model state lives in [`Roi`].
#[derive(Debug, Clone, Default)]
pub struct RoiViewState {
    /// Active modal edit draft, if an ROI is being edited.
    pub edit_draft: Option<RoiEditDraft>,
    /// Current pointer or modal interaction mode.
    pub interaction: RoiInteraction,
    /// Tag of the currently selected ROI, if any.
    pub selected: Option<String>,
}

impl RoiEditDraft {
    /// Copies the edited draft fields back into `roi`, preserving `roi.tag`, `roi.spectrum`, and `roi.fit`.
    pub fn apply_to(self, roi: &mut Roi) {
        roi.alias = self.alias;
        roi.roi_bound = self.roi_bound;
        roi.fit_type = self.fit_type;
        roi.bkg_type = self.bkg_type;
        roi.bkg_est_channels = self.bkg_est_channels;
        roi.merge = self.merge;
        roi.movable = self.movable;
        roi.weighting = self.weighting;
        roi.emission = self.emission;
    }

    /// Snapshots the editable fields of `roi` into a new modal edit draft.
    #[must_use]
    pub fn from_roi(roi: &Roi) -> Self {
        let selected_nuclide = roi.emission.as_ref().and_then(|em| em.parent_nuclide);
        Self {
            alias: roi.alias.clone(),
            bkg_est_channels: roi.bkg_est_channels,
            bkg_type: roi.bkg_type,
            emission: roi.emission.clone(),
            fit_type: roi.fit_type,
            merge: roi.merge,
            movable: roi.movable,
            nuclide_filter: String::new(),
            roi_bound: roi.roi_bound,
            selected_nuclide,
            show_extended_nuclides: false,
            tag: roi.tag.clone(),
            weighting: roi.weighting,
        }
    }
}

impl RoiInteraction {
    /// Returns `true` when an ROI drag, creation, or modal edit is currently active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roi_edit_draft_round_trip() {
        let mut roi = Roi {
            tag: "r1".to_owned(),
            alias: "Peak1".to_owned(),
            spectrum: "spec1".to_owned(),
            roi_bound: (650.0_f64, 675.0_f64),
            region_bound: (620.0_f64, 700.0_f64),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            fit: None,
            roi_counts: 100.0_f64,
            live_time: 10.0_f64,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        };

        let mut draft = RoiEditDraft::from_roi(&roi);
        assert_eq!(draft.tag, "r1");
        assert!(draft.movable);
        draft.alias = "Cs-137".to_owned();
        draft.roi_bound = (655.0_f64, 670.0_f64);
        draft.fit_type = FitType::None;
        draft.bkg_type = BkgType::Quadratic;
        draft.bkg_est_channels = 5_i32;
        draft.merge = true;
        draft.movable = false;
        draft.weighting = RoiWeighting::PoissonCash;
        draft.apply_to(&mut roi);

        assert_eq!(roi.alias, "Cs-137");
        assert_eq!(roi.roi_bound, (655.0_f64, 670.0_f64));
        assert_eq!(roi.fit_type, FitType::None);
        assert_eq!(roi.bkg_type, BkgType::Quadratic);
        assert_eq!(roi.bkg_est_channels, 5_i32);
        assert!(roi.merge);
        assert!(!roi.movable);
        assert_eq!(roi.weighting, RoiWeighting::PoissonCash);
    }

    #[test]
    fn roi_interaction_is_active_and_default_state() {
        assert!(!RoiInteraction::Idle.is_active());
        assert!(
            RoiInteraction::DraggingEdge {
                tag: "r1".to_owned(),
                edge: Edge::Lower,
            }
            .is_active()
        );
        assert!(
            RoiInteraction::DraggingRegion {
                tag: "r1".to_owned(),
                grab_x: 100.0_f64,
                initial_bound: (90.0_f64, 110.0_f64),
            }
            .is_active()
        );
        assert!(
            RoiInteraction::Creating {
                start_x: 10.0_f64,
                current_x: 20.0_f64,
            }
            .is_active()
        );
        assert!(
            RoiInteraction::Editing {
                tag: "r1".to_owned(),
            }
            .is_active()
        );
        let default_state = RoiViewState::default();
        assert!(!default_state.interaction.is_active());
        assert!(default_state.selected.is_none());
        assert!(default_state.edit_draft.is_none());
    }
}
