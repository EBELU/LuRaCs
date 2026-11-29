//! Unified GUI-to-App event queue, separate from core `AppEvent`.
//!
//! Widgets push [`GuiEvent`]s into their own [`GuiEventQueue`] during `render()`,
//! and `LuRaCsApp` drains and dispatches them once per frame in
//! `handle_gui_events`.

use crate::gui::{
    ConnectionRequest, DataLibraryTab, SettingsSideEffects, SpectrogramScreenEvent,
};

#[derive(Debug, Clone)]
pub enum GuiEvent {
    OpenImportDialog,
    OpenDataLibrary(Option<DataLibraryTab>),
    OpenUsbConnect,
    SwitchToSpectrumTab,
    SelectSpectrogram(String),
    Spectrogram(SpectrogramScreenEvent),
    Connection(ConnectionRequest),
    SettingsApplied(SettingsSideEffects),
    AutoSetIsotopicEmissions,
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

    pub fn drain(&mut self) -> Vec<GuiEvent> {
        std::mem::take(&mut self.events)
    }

    #[allow(dead_code)]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
