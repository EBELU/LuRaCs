//! Centralized, viewport-scoped modal stack.
//!
//! Modals live in `App::modal_stack: Vec<Modal>`. Each `Modal` carries a
//! `target: ViewportId` — the window that will render it. This lets future
//! child viewports (Data Library, Gamma Tools) own their modal layer
//! without cross-contamination.
//!
//! # Rendering contract
//!
//! The end of every viewport's `ui` closure is:
//!
//! ```ignore
//! crate::gui::modals::render_modals_for(self, egui::ViewportId::ROOT, ui);
//! ```
//!
//! Only modals whose `target == my_viewport_id` are drawn, and only the
//! topmost one at a time (the rest queue). Pushing is immediate — any widget
//! can do `app.modal_stack.push(Modal::root(ModalKind::Info { .. }))`
//! without knowing who will render it.
//!
//! # Confirmation actions
//!
//! `ConfirmAction` is an enum for common cases (menu items, lifecycle
//! actions), with a `Custom(Box<dyn FnOnce>)` escape hatch for one-offs.
//! The closure is `FnOnce` because confirming consumes it; it doesn't hold
//! a reference to `App`, so calling it while `App` is `&mut` is safe.
//!
//! # Scope
//!
//! The stack is entirely on the UI thread. No `Send` bounds, no locks, no
//! channels. A future async-driven modal (e.g. "device disconnecting…")
//! would need one of those, but at that point the modal isn't a confirm /
//! info popup — it's a status widget, and belongs in the widget that owns
//! the operation.

use eframe::egui;
use eframe::egui::ViewportId;

use crate::gui::chrome::{ModalOutcome as ShellModalOutcome, ModalShell};

// ===========================================================================
// Confirm actions
// ===========================================================================

#[derive(Debug)]
pub enum ConfirmAction {
    /// `AppCommand::ResetAllSpectra`.
    ResetAllSpectra,
    /// `AppCommand::DisconnectAllDevices`.
    DisconnectAll,
    /// `AppCommand::ClearAllRois`.
    ClearAllRois,
    /// Enter Si-mode. Dispatched via `Gui::set_si_mode(true)`.
    EnterSiMode,
    /// Exit Si-mode. Dispatched via `Gui::set_si_mode(false)`.
    ExitSiMode,
    /// The user clicked Cancel in the settings dialog with pending
    /// unapplied changes and confirmed the discard prompt.
    DiscardSettingsChanges,
    /// Load an online map tile source with an unrecognised `{z}/{x}/{y}` pattern.
    MapOnlineSource {
        url: String,
        is_vector: bool,
        ctx: egui::Context,
    },
    /// Confirm changing detector on `MeasureScreen` (resets recorded data).
    MeasureChangeDetector(String),
    /// Confirm starting a measurement with no time limit.
    MeasureStartWithoutTimeLimit,
    /// Confirm clearing the active measurement.
    MeasureClear,
}

pub struct ConfirmModal {
    pub title: String,
    pub message: String,
    /// `None` after the user confirms (consumed once).
    action: Option<ConfirmAction>,
}

pub struct InfoModal {
    pub title: String,
    pub message: String,
}

// ===========================================================================
// Modal
// ===========================================================================

pub struct Modal {
    /// Which window renders this modal.
    pub target: ViewportId,
    pub kind: ModalKind,
}

// ===========================================================================
// Kinds
// ===========================================================================

pub enum ModalKind {
    Confirm(ConfirmModal),
    Info(InfoModal),
}

// ===========================================================================
// Rendering
// ===========================================================================

enum ModalOutcome {
    Pending,
    Accepted(Option<ConfirmAction>),
    Cancelled,
}

// ===========================================================================
// Per-viewport rendering
// ===========================================================================

pub fn has_modal_in_stack(stack: &[Modal], viewport: ViewportId) -> bool {
    stack.iter().any(|m| m.target == viewport)
}

fn render_confirm(c: &mut ConfirmModal, ui: &egui::Ui) -> ModalOutcome {
    let destructive = c.action.as_ref().is_some_and(ConfirmAction::is_destructive);
    match ModalShell::new("root_confirm_modal", &c.title)
        .destructive(destructive)
        .primary_label("OK")
        .cancel_label(Some("Cancel"))
        .show(ui, |ui| {
            ui.label(&c.message);
        }) {
        ShellModalOutcome::Confirmed => ModalOutcome::Accepted(c.action.take()),
        ShellModalOutcome::Cancelled => ModalOutcome::Cancelled,
        ShellModalOutcome::None => ModalOutcome::Pending,
    }
}

fn render_info(i: &InfoModal, ui: &egui::Ui) -> ModalOutcome {
    match ModalShell::new("root_info_modal", &i.title)
        .primary_label("OK")
        .cancel_label(None)
        .show(ui, |ui| {
            ui.label(&i.message);
        }) {
        ShellModalOutcome::Confirmed => ModalOutcome::Accepted(None),
        ShellModalOutcome::Cancelled => ModalOutcome::Cancelled,
        ShellModalOutcome::None => ModalOutcome::Pending,
    }
}

pub fn render_modals_in_stack(
    ui: &egui::Ui,
    stack: &mut Vec<Modal>,
    viewport: ViewportId,
) -> Option<ConfirmAction> {
    let idx = stack.iter().rposition(|m| m.target == viewport)?;
    let mut modal = stack.remove(idx);
    match modal.kind.render(ui) {
        ModalOutcome::Pending => {
            stack.insert(idx, modal);
            None
        }
        ModalOutcome::Accepted(action) => action,
        ModalOutcome::Cancelled => None,
    }
}

impl ConfirmAction {
    /// Returns `true` for irreversible or data-discarding confirmations where
    /// accidental `Enter` confirmation must be blocked.
    #[must_use]
    pub const fn is_destructive(&self) -> bool {
        match self {
            Self::ResetAllSpectra
            | Self::DisconnectAll
            | Self::ClearAllRois
            | Self::DiscardSettingsChanges
            | Self::MeasureChangeDetector(_)
            | Self::MeasureClear => true,
            Self::EnterSiMode
            | Self::ExitSiMode
            | Self::MapOnlineSource { .. }
            | Self::MeasureStartWithoutTimeLimit => false,
        }
    }
}

impl ConfirmModal {
    pub fn new(
        title: impl Into<String>,
        message: impl Into<String>,
        action: ConfirmAction,
    ) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
            action: Some(action),
        }
    }
}

impl InfoModal {
    pub fn new(title: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            message: message.into(),
        }
    }
}

impl Modal {
    pub const fn new(target: ViewportId, kind: ModalKind) -> Self {
        Self { target, kind }
    }

    /// Convenience for the main window.
    pub const fn root(kind: ModalKind) -> Self {
        Self {
            target: ViewportId::ROOT,
            kind,
        }
    }
}

impl ModalKind {
    fn render(&mut self, ui: &egui::Ui) -> ModalOutcome {
        match self {
            Self::Confirm(c) => render_confirm(c, ui),
            Self::Info(i) => render_info(i, ui),
        }
    }
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_confirm_modal_is_non_movable_and_blocks_enter() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        #[derive(Default)]
        struct State {
            stack: Vec<Modal>,
            actions: Vec<ConfirmAction>,
        }

        let mut harness = Harness::builder()
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, st: &mut State| {
                    if let Some(act) = render_modals_in_stack(ui, &mut st.stack, ViewportId::ROOT) {
                        st.actions.push(act);
                    }
                },
                State {
                    stack: vec![Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm Reset",
                        "Reset all spectra?",
                        ConfirmAction::ResetAllSpectra,
                    )))],
                    actions: Vec::new(),
                },
            );

        harness.run();
        assert!(harness.query_by_label("Reset all spectra?").is_some());

        // Destructive ConfirmModal must ignore Enter.
        harness.key_press(egui::Key::Enter);
        harness.step();
        assert_eq!(
            harness.state().stack.len(),
            1,
            "destructive ConfirmModal must ignore Enter"
        );
        assert!(harness.state().actions.is_empty());

        // Modal must be non-movable: dragging its title bar does not change its position.
        let before_rect = harness.get_by_label("Confirm Reset").rect();
        let drag_start = before_rect.center();
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(drag_start));
        harness.input_mut().events.push(egui::Event::PointerButton {
            pos: drag_start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
        let drag_end = drag_start + egui::vec2(100.0, 80.0);
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(drag_end));
        harness.step();
        harness.input_mut().events.push(egui::Event::PointerButton {
            pos: drag_end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
        let after_rect = harness.get_by_label("Confirm Reset").rect();
        assert!(
            (after_rect.min - before_rect.min).length() <= 1.0,
            "ConfirmModal must be non-movable: moved from {before_rect:?} to {after_rect:?}"
        );

        // Escape dismisses the modal without confirming the action.
        harness.key_press(egui::Key::Escape);
        harness.step();
        assert!(
            harness.state().stack.is_empty(),
            "ConfirmModal must dismiss on Escape"
        );
        assert!(harness.state().actions.is_empty());
    }

    #[test]
    fn test_modal_viewport_targeting() {
        let root_modal = Modal::root(ModalKind::Info(InfoModal::new("Root", "Msg")));
        assert_eq!(root_modal.target, ViewportId::ROOT);

        let settings_id = ViewportId::from_hash_of(crate::gui::windows::settings::VIEWPORT_ID);
        let settings_modal = Modal::new(
            settings_id,
            ModalKind::Info(InfoModal::new("Settings", "Msg")),
        );
        assert_eq!(settings_modal.target, settings_id);
        assert_ne!(settings_modal.target, ViewportId::ROOT);

        let deconv_id = ViewportId::from_hash_of(crate::gui::windows::deconvolution::VIEWPORT_ID);
        let deconv_modal = Modal::new(deconv_id, ModalKind::Info(InfoModal::new("Deconv", "Msg")));
        assert_eq!(deconv_modal.target, deconv_id);
        assert_ne!(deconv_modal.target, settings_id);
    }

    #[test]
    fn test_modals_kittest_confirm_cancel_and_info() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;

        #[derive(Default)]
        struct State {
            stack: Vec<Modal>,
            actions: Vec<ConfirmAction>,
        }

        let mut harness = Harness::new_ui_state(
            |ui, st: &mut State| {
                if let Some(act) = render_modals_in_stack(ui, &mut st.stack, ViewportId::ROOT) {
                    st.actions.push(act);
                }
            },
            State {
                stack: vec![
                    Modal::root(ModalKind::Info(InfoModal::new("InfoTitle", "InfoMsg"))),
                    Modal::new(
                        ViewportId::from_hash_of("other"),
                        ModalKind::Info(InfoModal::new("Other", "KeepMe")),
                    ),
                    Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "ConfirmCancel",
                        "CancelMsg",
                        ConfirmAction::DisconnectAll,
                    ))),
                    Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "ConfirmOk",
                        "OkMsg",
                        ConfirmAction::ResetAllSpectra,
                    ))),
                ],
                actions: Vec::new(),
            },
        );

        // Topmost ROOT modal is ConfirmOk
        harness.run();
        assert!(harness.query_by_label("OkMsg").is_some());
        harness.get_by_label("OK").click();
        harness.run();
        assert_eq!(harness.state().actions.len(), 1);
        assert!(matches!(
            harness.state().actions[0],
            ConfirmAction::ResetAllSpectra
        ));

        // Next ROOT modal is ConfirmCancel
        assert!(harness.query_by_label("CancelMsg").is_some());
        harness.get_by_label("Cancel").click();
        harness.run();
        assert_eq!(harness.state().actions.len(), 1); // Cancel does not push action

        // Next ROOT modal is InfoTitle
        assert!(harness.query_by_label("InfoMsg").is_some());
        harness.get_by_label("OK").click();
        harness.run();

        // Only the "other" viewport modal remains
        assert_eq!(harness.state().stack.len(), 1);
        assert_eq!(
            harness.state().stack[0].target,
            ViewportId::from_hash_of("other")
        );
    }
}
