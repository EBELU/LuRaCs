//! Region-of-interest (ROI) domain models, UI interaction state, and events.

mod roi_event;
mod roi_types;
mod roi_view_state;

pub use roi_event::RoiEvent;
pub use roi_types::*;
pub use roi_view_state::{Edge, RoiEditDraft, RoiInteraction, RoiViewState};
