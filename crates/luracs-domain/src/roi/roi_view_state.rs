//! Transient UI interaction state and modal edit drafts for ROIs.

use iridium::NuclideId;

use crate::{nuclide::Emission, roi::Roi};
use luracs_numerics::{BkgType, FitType, RoiWeighting};

/// Boundary side of an ROI being dragged interactively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// Lower x-axis bound of the ROI.
    Lower,
    /// Upper x-axis bound of the ROI.
    Upper,
}

/// Active pointer or modal interaction state for ROI plot overlays.
#[derive(Debug, Clone, Default)]
pub enum RoiInteraction {
    /// No ROI drag or modal edit is active.
    #[default]
    Idle,
    /// User is dragging one edge of a specific ROI.
    DraggingEdge {
        /// Tag of the ROI being resized.
        tag: String,
        /// Which bound is being dragged.
        edge: Edge,
    },
    /// User is dragging the whole region (both bounds together).
    DraggingRegion {
        /// Tag of the ROI being translated.
        tag: String,
        /// Pointer x-coordinate where the drag started.
        grab_x: f64,
        /// Original `(lower, upper)` bounds when the drag started.
        initial_bound: (f64, f64),
    },
    /// User is Shift+dragging on the plot to create a new ROI.
    // NOTE: `start_x` and `current_x` may be unordered during a right-to-left drag
    // and are normalized to `[lo, hi]` on release.
    Creating {
        /// Anchor x-coordinate where the drag started.
        start_x: f64,
        /// Current pointer x-coordinate.
        current_x: f64,
    },
    /// Modal editor is open for a specific ROI.
    Editing {
        /// Tag of the ROI currently open in the editor modal.
        tag: String,
    },
}

impl RoiInteraction {
    /// Returns `true` if any drag, creation, or modal editing interaction is active.
    pub const fn is_active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

/// Transient UI-only ROI state separated from the persisted [`Roi`] model.
#[derive(Debug, Clone, Default)]
pub struct RoiViewState {
    /// Current pointer or modal interaction mode.
    pub interaction: RoiInteraction,
    /// Tag of the currently selected ROI, if any.
    pub selected: Option<String>,
    /// Working copy of editable fields while the ROI editor modal is open.
    pub edit_draft: Option<RoiEditDraft>,
}

/// Editable copy of [`Roi`] fields staged while an editor modal is open.
#[derive(Debug, Clone)]
pub struct RoiEditDraft {
    /// Tag identifying the target [`Roi`].
    pub tag: String,
    /// Draft display alias.
    pub alias: String,
    /// Draft `(lower, upper)` ROI bounds in x-axis units.
    pub roi_bound: (f64, f64),
    /// Draft peak fit model.
    pub fit_type: FitType,
    /// Draft continuum background model.
    pub bkg_type: BkgType,
    /// Draft number of background estimation channels on each side.
    pub bkg_est_channels: i32,
    /// Draft flag controlling whether overlapping ROIs merge during fitting.
    pub merge: bool,
    /// Draft statistical weighting scheme for fitting.
    pub weighting: RoiWeighting,
    /// Nuclide currently selected in the emission picker, if any.
    pub selected_nuclide: Option<NuclideId>,
    /// Search filter text entered in the nuclide picker.
    pub nuclide_filter: String,
    /// Draft emission line attached to the ROI.
    pub emission: Option<Emission>,
}

impl RoiEditDraft {
    /// Snapshots editable fields from `r` into a new modal edit draft.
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
            weighting: r.weighting,
            selected_nuclide,
            nuclide_filter: String::new(),
            emission: r.emission.clone(),
        }
    }

    /// Commits the staged draft fields back into `r`.
    pub fn apply_to(self, r: &mut Roi) {
        // NOTE: Leaves `region_bound` and `fit` untouched; the caller recomputes
        // the fitting region and triggers a refit after applying edits.
        r.alias = self.alias;
        r.roi_bound = self.roi_bound;
        r.fit_type = self.fit_type;
        r.bkg_type = self.bkg_type;
        r.bkg_est_channels = self.bkg_est_channels;
        r.merge = self.merge;
        r.weighting = self.weighting;
        r.emission = self.emission;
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
        draft.merge = true;
        draft.weighting = RoiWeighting::PoissonCash;
        draft.apply_to(&mut roi);

        assert_eq!(roi.alias, "Cs-137");
        assert_eq!(roi.roi_bound, (655.0, 670.0));
        assert_eq!(roi.fit_type, FitType::None);
        assert_eq!(roi.bkg_type, BkgType::Quadratic);
        assert_eq!(roi.bkg_est_channels, 5);
        assert!(roi.merge);
        assert_eq!(roi.weighting, RoiWeighting::PoissonCash);
    }
}
