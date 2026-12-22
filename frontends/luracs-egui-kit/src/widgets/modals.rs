//! Centralized, viewport-scoped LIFO modal stack.
//!
//! Modals live in `Gui::modal_stack: Vec<Modal>`. Each [`Modal`] carries a
//! `target: ViewportId` — the window that renders it — so secondary viewports
//! (such as Settings) own their own modal layer without cross-contamination.
//!
//! # Rendering contract
//!
//! Each viewport calls [`render_modals_in_stack`] with its own [`ViewportId`].
//! Only the topmost (LIFO) modal whose `target == viewport` is rendered at a
//! time; any older modals for that viewport remain queued underneath.
//!
//! # Examples
//!
//! ```
//! use eframe::egui::ViewportId;
//! use luracs_egui_kit::widgets::modals::{InfoModal, Modal, ModalKind, has_modal_in_stack};
//!
//! let mut stack = Vec::new();
//! assert!(!has_modal_in_stack(&stack, ViewportId::ROOT));
//!
//! stack.push(Modal::root(ModalKind::Info(InfoModal::new(
//!     "Calibration",
//!     "Calibration saved.",
//! ))));
//! assert!(has_modal_in_stack(&stack, ViewportId::ROOT));
//! ```

use eframe::egui;
use eframe::egui::ViewportId;

use crate::chrome::{ModalOutcome as ShellModalOutcome, ModalShell};

/// Typed confirmation action returned by [`render_modals_in_stack`] when the user clicks OK.
#[derive(Debug)]
pub enum ConfirmAction {
    /// Enqueues `AppCommand::ClearAllRois`.
    ClearAllRois,
    /// Confirms stopping active detector acquisitions and closing the application.
    ConfirmQuit,
    /// Discards unapplied changes in the Settings dialog and closes it.
    DiscardSettingsChanges,
    /// Enqueues `AppCommand::DisconnectAllDevices`.
    DisconnectAll,
    /// Enters locked SI Mode via `Gui::set_si_mode(true)`.
    EnterSiMode,
    /// Exits locked SI Mode via `Gui::set_si_mode(false)`.
    ExitSiMode,
    /// Loads an online map tile source with an unrecognised `{z}/{x}/{y}` pattern.
    MapOnlineSource {
        /// `egui` context used to initialize the tile source.
        ctx: egui::Context,
        /// `true` for MVT vector tiles (`.pbf`), `false` for raster tiles.
        is_vector: bool,
        /// Tile server URL template.
        url: String,
    },
    /// Confirms switching the active detector on `MeasureScreen` (resets recorded data).
    MeasureChangeDetector(String),
    /// Confirms clearing the active measurement.
    MeasureClear,
    /// Confirms starting a measurement with no time limit.
    MeasureStartWithoutTimeLimit,
    /// Enqueues `AppCommand::ResetAllSpectra`.
    ResetAllSpectra,
}

/// Two-button (`OK` / `Cancel`) confirmation modal carrying a one-shot [`ConfirmAction`].
#[derive(Debug)]
pub struct ConfirmModal {
    /// `None` after the user confirms (consumed once).
    action: Option<ConfirmAction>,
    /// Confirmation prompt body text.
    pub message: String,
    /// Dialog window title.
    pub title: String,
}

/// Single-button (`OK`) informational or error alert modal.
#[derive(Debug)]
pub struct InfoModal {
    /// Alert message body text.
    pub message: String,
    /// Dialog window title.
    pub title: String,
}

/// A viewport-targeted entry in `Gui::modal_stack`.
#[derive(Debug)]
pub struct Modal {
    /// Modal content variant (confirm or info).
    pub kind: ModalKind,
    /// Target viewport that renders and owns this modal.
    pub target: ViewportId,
}

/// Payload variant for a [`Modal`].
#[derive(Debug)]
pub enum ModalKind {
    /// Two-button confirmation prompt.
    Confirm(ConfirmModal),
    /// Single-button informational alert.
    Info(InfoModal),
}

enum ModalOutcome {
    Accepted(Option<ConfirmAction>),
    Cancelled,
    Pending,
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
            | Self::MeasureClear
            | Self::ConfirmQuit => true,
            Self::EnterSiMode
            | Self::ExitSiMode
            | Self::MapOnlineSource { .. }
            | Self::MeasureStartWithoutTimeLimit => false,
        }
    }
}

impl ConfirmModal {
    /// Creates a new [`ConfirmModal`] with the given title, prompt message, and action.
    #[must_use]
    pub fn new<T: Into<String>, M: Into<String>>(
        title: T,
        message: M,
        action: ConfirmAction,
    ) -> Self {
        Self {
            action: Some(action),
            message: message.into(),
            title: title.into(),
        }
    }
}

impl InfoModal {
    /// Creates a new [`InfoModal`] with the given title and message.
    #[must_use]
    pub fn new<T: Into<String>, M: Into<String>>(title: T, message: M) -> Self {
        Self {
            message: message.into(),
            title: title.into(),
        }
    }
}

impl Modal {
    /// Creates a [`Modal`] targeting `target`.
    #[must_use]
    pub const fn new(target: ViewportId, kind: ModalKind) -> Self {
        Self { kind, target }
    }

    /// Creates a [`Modal`] targeting the main application viewport (`ViewportId::ROOT`).
    #[must_use]
    pub const fn root(kind: ModalKind) -> Self {
        Self {
            kind,
            target: ViewportId::ROOT,
        }
    }
}

impl ModalKind {
    fn render(&mut self, ui: &mut egui::Ui) -> ModalOutcome {
        match self {
            Self::Confirm(confirm) => render_confirm(confirm, ui),
            Self::Info(info) => render_info(info, ui),
        }
    }
}

/// Returns `true` if `stack` contains at least one [`Modal`] targeted at `viewport`.
#[must_use]
pub fn has_modal_in_stack(stack: &[Modal], viewport: ViewportId) -> bool {
    stack.iter().any(|modal| modal.target == viewport)
}

fn render_confirm(confirm: &mut ConfirmModal, ui: &mut egui::Ui) -> ModalOutcome {
    let destructive = confirm
        .action
        .as_ref()
        .is_some_and(ConfirmAction::is_destructive);
    match ModalShell::new("root_confirm_modal", &confirm.title)
        .destructive(destructive)
        .primary_label("OK")
        .cancel_label(Some("Cancel"))
        .show(ui, |ui| {
            ui.label(&confirm.message);
        }) {
        ShellModalOutcome::Confirmed => ModalOutcome::Accepted(confirm.action.take()),
        ShellModalOutcome::Cancelled => ModalOutcome::Cancelled,
        ShellModalOutcome::None => ModalOutcome::Pending,
    }
}

fn render_info(info: &InfoModal, ui: &mut egui::Ui) -> ModalOutcome {
    match ModalShell::new("root_info_modal", &info.title)
        .primary_label("OK")
        .cancel_label(None)
        .show(ui, |ui| {
            ui.label(&info.message);
        }) {
        ShellModalOutcome::Confirmed => ModalOutcome::Accepted(None),
        ShellModalOutcome::Cancelled => ModalOutcome::Cancelled,
        ShellModalOutcome::None => ModalOutcome::Pending,
    }
}

/// Renders the topmost LIFO modal targeted at `viewport`, removing it when accepted or cancelled.
///
/// Returns `Some(action)` if a [`ConfirmModal`] was accepted on this frame.
pub fn render_modals_in_stack(
    ui: &mut egui::Ui,
    stack: &mut Vec<Modal>,
    viewport: ViewportId,
) -> Option<ConfirmAction> {
    // INVARIANT: Search from the back (`rposition`) so modals behave as a strict
    // LIFO stack per viewport; pending modals are re-inserted at their original index.
    let idx = stack.iter().rposition(|modal| modal.target == viewport)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_viewport_targeting() {
        let root_modal = Modal::root(ModalKind::Info(InfoModal::new("Root", "Msg")));
        assert_eq!(root_modal.target, ViewportId::ROOT);

        let settings_id = ViewportId::from_hash_of(crate::chrome::SETTINGS_VIEWPORT_ID);
        let settings_modal = Modal::new(
            settings_id,
            ModalKind::Info(InfoModal::new("Settings", "Msg")),
        );
        assert_eq!(settings_modal.target, settings_id);
        assert_ne!(settings_modal.target, ViewportId::ROOT);

        let deconv_id = ViewportId::from_hash_of(crate::chrome::DECONVOLUTION_VIEWPORT_ID);
        let deconv_modal = Modal::new(deconv_id, ModalKind::Info(InfoModal::new("Deconv", "Msg")));
        assert_eq!(deconv_modal.target, deconv_id);
        assert_ne!(deconv_modal.target, settings_id);

        let stack = [root_modal, settings_modal];
        assert!(has_modal_in_stack(&stack, ViewportId::ROOT));
        assert!(has_modal_in_stack(&stack, settings_id));
        assert!(!has_modal_in_stack(&stack, deconv_id));
    }

    #[test]
    fn modals_kittest_confirm_cancel_and_info() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        #[derive(Default)]
        struct State {
            actions: Vec<ConfirmAction>,
            stack: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    if let Some(act) =
                        render_modals_in_stack(ui, &mut state.stack, ViewportId::ROOT)
                    {
                        state.actions.push(act);
                    }
                },
                State {
                    actions: Vec::new(),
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
                },
            );

        // Topmost ROOT modal is ConfirmOk
        harness.run();
        assert!(harness.query_by_label("OkMsg").is_some());
        harness.get_by_label("OK").click();
        harness.run();
        assert_eq!(harness.state().actions.len(), 1);
        assert!(matches!(
            harness.state().actions.first(),
            Some(ConfirmAction::ResetAllSpectra)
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
            harness.state().stack.first().map(|modal| modal.target),
            Some(ViewportId::from_hash_of("other"))
        );
    }

    #[test]
    fn root_confirm_modal_is_non_movable_and_blocks_enter() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        #[derive(Default)]
        struct State {
            actions: Vec<ConfirmAction>,
            stack: Vec<Modal>,
        }

        let mut harness = Harness::builder()
            .with_context_setup(crate::install_craft_runtime)
            .with_size(egui::vec2(640.0, 480.0))
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    if let Some(act) =
                        render_modals_in_stack(ui, &mut state.stack, ViewportId::ROOT)
                    {
                        state.actions.push(act);
                    }
                },
                State {
                    actions: Vec::new(),
                    stack: vec![Modal::root(ModalKind::Confirm(ConfirmModal::new(
                        "Confirm Reset",
                        "Reset all spectra?",
                        ConfirmAction::ResetAllSpectra,
                    )))],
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
        let before_rect = harness
            .get_by_role_and_label(egui::accesskit::Role::Heading, "Confirm Reset")
            .rect();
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
        let after_rect = harness
            .get_by_role_and_label(egui::accesskit::Role::Heading, "Confirm Reset")
            .rect();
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
}
