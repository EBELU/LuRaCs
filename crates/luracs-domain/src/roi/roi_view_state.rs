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
    /// Identifier tag of the ROI being edited.
    pub tag: String,
    /// Editable display alias.
    pub alias: String,
    /// Editable `(lower, upper)` ROI bounds in the spectrum's `x_axis` units.
    pub roi_bound: (f64, f64),
    /// Selected peak shape model.
    pub fit_type: FitType,
    /// Selected continuum background model.
    pub bkg_type: BkgType,
    /// Number of edge channels per side used for continuum estimation.
    pub bkg_est_channels: i32,
    /// Whether overlapping ROIs may be merged into a multiplet fit.
    pub merge: bool,
    /// Whether interactive dragging on the plot is enabled.
    pub movable: bool,
    /// Statistical weighting scheme for peak fitting.
    pub weighting: RoiWeighting,
    /// Currently selected parent nuclide in the emission picker, if any.
    pub selected_nuclide: Option<NuclideId>,
    /// Live search filter text for the nuclide picker.
    pub nuclide_filter: String,
    /// Selected radiation emission line attached to the ROI.
    pub emission: Option<Emission>,
}

/// Active mouse or modal interaction state on the ROI overlay.
#[derive(Debug, Clone, Default)]
pub enum RoiInteraction {
    /// No ROI drag, creation, or modal edit is in progress.
    #[default]
    Idle,
    /// User is dragging one boundary of an existing ROI.
    DraggingEdge {
        /// Tag of the ROI being resized.
        tag: String,
        /// Boundary being moved.
        edge: Edge,
    },
    /// User is translating an entire ROI (both bounds together).
    DraggingRegion {
        /// Tag of the ROI being moved.
        tag: String,
        /// Initial cursor `x` coordinate in plot units when the drag started.
        grab_x: f64,
        /// Original `(lower, upper)` ROI bounds before the drag began.
        initial_bound: (f64, f64),
    },
    /// User is Shift-dragging on the plot to define a new ROI.
    Creating {
        /// Anchor `x` coordinate where the drag began.
        start_x: f64,
        /// Current cursor `x` coordinate.
        current_x: f64,
    },
    /// Modal editor is open for the specified ROI.
    Editing {
        /// Tag of the ROI currently open in the editor modal.
        tag: String,
    },
}

/// UI-only selection and interaction state; persistent model state lives in [`Roi`].
#[derive(Debug, Clone, Default)]
pub struct RoiViewState {
    /// Current pointer or modal interaction mode.
    pub interaction: RoiInteraction,
    /// Tag of the currently selected ROI, if any.
    pub selected: Option<String>,
    /// Active modal edit draft, if an ROI is being edited.
    pub edit_draft: Option<RoiEditDraft>,
}

impl RoiEditDraft {
    /// Copies the edited draft fields back into `r`, preserving `r.tag`, `r.spectrum`, and `r.fit`.
    pub fn apply_to(self, r: &mut Roi) {
        r.alias = self.alias;
        r.roi_bound = self.roi_bound;
        r.fit_type = self.fit_type;
        r.bkg_type = self.bkg_type;
        r.bkg_est_channels = self.bkg_est_channels;
        r.merge = self.merge;
        r.movable = self.movable;
        r.weighting = self.weighting;
        r.emission = self.emission;
    }

    /// Snapshots the editable fields of `r` into a new modal edit draft.
    pub fn from_roi(r: &Roi) -> Self {
        let selected_nuclide = r.emission.as_ref().and_then(|e| e.parent_nuclide);
        Self {
            tag: r.tag.clone(),
            alias: r.alias.clone(),
            roi_bound: r.roi_bound,
            fit_type: r.fit_type,
            bkg_type: r.bkg_type,
            bkg_est_channels: r.bkg_est_channels,
            merge: r.merge,
            movable: r.movable,
            weighting: r.weighting,
            selected_nuclide,
            nuclide_filter: String::new(),
            emission: r.emission.clone(),
        }
    }
}

impl RoiInteraction {
    /// Returns `true` when an ROI drag, creation, or modal edit is currently active.
    pub const fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_roi_interaction_and_edit_draft() {
        assert!(!RoiInteraction::Idle.is_active());
        assert!(
            RoiInteraction::DraggingEdge {
                tag: "r1".to_string(),
                edge: Edge::Lower,
            }
            .is_active()
        );
        assert!(
            RoiInteraction::DraggingRegion {
                tag: "r1".to_string(),
                grab_x: 100.0,
                initial_bound: (90.0, 110.0),
            }
            .is_active()
        );
        assert!(
            RoiInteraction::Creating {
                start_x: 10.0,
                current_x: 20.0,
            }
            .is_active()
        );
        assert!(
            RoiInteraction::Editing {
                tag: "r1".to_string(),
            }
            .is_active()
        );
        let default_state = RoiViewState::default();
        assert!(!default_state.interaction.is_active());
        assert!(default_state.selected.is_none());
        assert!(default_state.edit_draft.is_none());

        let mut roi = Roi {
            tag: "r1".to_string(),
            alias: "Peak1".to_string(),
            spectrum: "spec1".to_string(),
            roi_bound: (650.0, 675.0),
            region_bound: (620.0, 700.0),
            fit_type: FitType::Gaussian,
            bkg_type: BkgType::Linear,
            bkg_est_channels: 3,
            fit: None,
            roi_counts: 100.0,
            live_time: 10.0,
            emission: None,
            meta: serde_json::Map::new(),
            merge: false,
            movable: true,
            weighting: RoiWeighting::PoissonSigma,
            owner_spectrum: None,
        };

        let mut draft = RoiEditDraft::from_roi(&roi);
        assert_eq!(draft.tag, "r1");
        draft.alias = "Cs-137".to_string();
        draft.roi_bound = (655.0, 670.0);
        draft.fit_type = FitType::None;
        draft.bkg_type = BkgType::Quadratic;
        draft.bkg_est_channels = 5;
        assert!(draft.movable);
        draft.merge = true;
        draft.movable = false;
        draft.weighting = RoiWeighting::PoissonCash;
        draft.apply_to(&mut roi);

        assert_eq!(roi.alias, "Cs-137");
        assert_eq!(roi.roi_bound, (655.0, 670.0));
        assert_eq!(roi.fit_type, FitType::None);
        assert_eq!(roi.bkg_type, BkgType::Quadratic);
        assert_eq!(roi.bkg_est_channels, 5);
        assert!(roi.merge);
        assert!(!roi.movable);
        assert_eq!(roi.weighting, RoiWeighting::PoissonCash);
    }
}
