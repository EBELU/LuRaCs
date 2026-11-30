//! Unified GUI-to-App outbox, separate from core [`luracs_core::AppEvent`]
//! and [`luracs_core::AppCommand`].
//!
//! Widgets only read manager/app state (`&...`) and push [`GuiEvent`]s into
//! their [`GuiEventQueue`] during `render()`; `LuRaCsApp` drains and dispatches
//! them once per frame in `handle_gui_events`.

use crate::gui::{
    ConfirmAction, ConnectionCommand, DataLibraryTab, MenuBarCommand, SettingsSideEffects,
    SpectrogramCommand,
};

/// UI-layer requests and notifications emitted by widgets to `LuRaCsApp`.
#[derive(Debug)]
pub enum GuiEvent {
    OpenImportDialog,
    OpenDataLibrary(Option<DataLibraryTab>),
    OpenUsbConnect,
    SwitchToSpectrumTab,
    SelectSpectrogram(String),
    Spectrogram(SpectrogramCommand),
    Connection(ConnectionCommand),
    Menu(MenuBarCommand),
    Confirm(ConfirmAction),
    SettingsApplied(SettingsSideEffects),
    AutoSetIsotopicEmissions,
    Command(luracs_core::AppCommand),
}

#[derive(Debug, Default)]
pub struct GuiEventQueue {
    events: Vec<GuiEvent>,
}

impl GuiEventQueue {
    #[must_use]
    pub const fn new() -> Self {
        Self { events: Vec::new() }
    }

    pub fn push(&mut self, event: GuiEvent) {
        self.events.push(event);
    }

    pub fn push_cmd(&mut self, cmd: luracs_core::AppCommand) {
        self.events.push(GuiEvent::Command(cmd));
    }

    pub fn drain(&mut self) -> Vec<GuiEvent> {
        std::mem::take(&mut self.events)
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
