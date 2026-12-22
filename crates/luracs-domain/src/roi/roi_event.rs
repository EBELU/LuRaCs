//! UI-agnostic events emitted by ROI plot interactions and editors.

/// High-level user intent emitted by ROI plot widgets and editor modals.
#[derive(Debug, Clone)]
pub enum RoiEvent {
    /// Requests creation of a new ROI spanning `[lo, hi]` in the spectrum's `x_axis` units.
    CreateRequested {
        /// Upper bound of the requested ROI (`lo <= hi`).
        hi: f64,
        /// Lower bound of the requested ROI (`lo <= hi`).
        lo: f64,
    },
    /// Requests deletion of the ROI identified by its tag.
    DeleteRequested(String),
    /// Signals that the active ROI selection was cleared.
    Deselected,
    /// Signals that the ROI identified by its tag was selected.
    Selected(String),
    /// Signals that settings for the ROI identified by its tag were modified.
    SettingsUpdated(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roi_event_variants_preserve_payloads_on_clone() {
        let events = [
            RoiEvent::CreateRequested {
                hi: 680.0_f64,
                lo: 640.0_f64,
            },
            RoiEvent::DeleteRequested("r1".to_owned()),
            RoiEvent::Deselected,
            RoiEvent::Selected("r2".to_owned()),
            RoiEvent::SettingsUpdated("r3".to_owned()),
        ];

        let cloned = events.to_vec();
        assert_eq!(cloned.len(), 5);
        assert!(matches!(
            cloned.first(),
            Some(RoiEvent::CreateRequested { hi, lo }) if (*hi - 680.0_f64).abs() < 1.0e-12_f64 && (*lo - 640.0_f64).abs() < 1.0e-12_f64
        ));
        assert!(matches!(cloned.get(1), Some(RoiEvent::DeleteRequested(tag)) if tag == "r1"));
        assert!(matches!(cloned.get(2), Some(RoiEvent::Deselected)));
        assert!(matches!(cloned.get(3), Some(RoiEvent::Selected(tag)) if tag == "r2"));
        assert!(matches!(cloned.get(4), Some(RoiEvent::SettingsUpdated(tag)) if tag == "r3"));
    }
}
