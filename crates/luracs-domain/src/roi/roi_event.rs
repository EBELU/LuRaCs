//! User-intent events emitted by ROI plot overlays and editor modals.

/// Interaction event raised by ROI plot overlays or modal editors.
#[derive(Debug, Clone)]
pub enum RoiEvent {
    /// Requests deletion of the ROI identified by its tag.
    DeleteRequested(String),
    /// Selects the ROI identified by its tag.
    Selected(String),
    /// Clears the current ROI selection.
    Deselected,
    /// Notifies listeners that settings for the tagged ROI were updated.
    SettingsUpdated(String),
    /// Requests creation of a new ROI spanning `[lo, hi]` in x-axis units (channel or `keV`).
    CreateRequested {
        /// Lower bound of the requested ROI in x-axis units.
        lo: f64,
        /// Upper bound of the requested ROI in x-axis units.
        hi: f64,
    },
}
