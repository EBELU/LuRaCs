// src/roi_view_state.rs

use iridium::NuclideId;

use crate::{nuclide::Emission, roi::Roi};
use luracs_numerics::{BkgType, FitType, RoiWeighting};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Lower,
    Upper,
}

/// A copy of the editable fields, used while a modal is open.
#[derive(Debug, Clone)]
pub struct RoiEditDraft {
    pub tag: String,
    pub alias: String,
    pub roi_bound: (f64, f64),
    pub fit_type: FitType,
    pub bkg_type: BkgType,
    pub bkg_est_channels: i32,
    pub merge: bool,
    pub movable: bool,
    pub weighting: RoiWeighting,
    pub selected_nuclide: Option<NuclideId>,
    pub nuclide_filter: String,
    pub emission: Option<Emission>,
}

#[derive(Debug, Clone, Default)]
pub enum RoiInteraction {
    #[default]
    Idle,
    /// User is dragging one edge of a specific ROI.
    DraggingEdge { tag: String, edge: Edge },
    /// User is dragging the whole region (both bounds together).
    DraggingRegion {
        tag: String,
        grab_x: f64,
        initial_bound: (f64, f64),
    },
    /// User is Shift+dragging on the plot to create a new ROI.
    Creating { start_x: f64, current_x: f64 },
    /// Modal editor is open for this ROI.
    Editing { tag: String },
}

/// UI-only flags. Model state lives in `Roi`.
#[derive(Debug, Clone, Default)]
pub struct RoiViewState {
    pub interaction: RoiInteraction,
    pub selected: Option<String>,
    pub edit_draft: Option<RoiEditDraft>,
}

impl RoiEditDraft {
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
