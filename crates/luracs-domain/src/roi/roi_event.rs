//! UI-agnostic events emitted by ROI plot interactions and editors.

/// High-level user intent emitted by ROI plot widgets and editor modals.
#[derive(Debug, Clone)]
pub enum RoiEvent {
    /// Requests deletion of the ROI identified by its tag.
    DeleteRequested(String),
    /// Signals that the ROI identified by its tag was selected.
    Selected(String),
    /// Signals that the active ROI selection was cleared.
    Deselected,
    /// Signals that settings for the ROI identified by its tag were modified.
    SettingsUpdated(String),
    /// Requests creation of a new ROI spanning `[lo, hi]` in the spectrum's `x_axis` units.
    CreateRequested {
        /// Lower bound of the requested ROI (`lo <= hi`).
        lo: f64,
        /// Upper bound of the requested ROI (`lo <= hi`).
        hi: f64,
    },
}
