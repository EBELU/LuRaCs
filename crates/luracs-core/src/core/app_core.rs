//! Top-level application core state and frame-step coordinator.
//!
//! [`AppCore`] owns all domain managers, settings, the event/command
//! dispatcher, and shutdown state, independent of any UI framework.

use std::sync::Arc;

use crate::core::dispatcher::EventDispatcher;
use crate::core::events::{AppCommand, AppEvent};
use crate::core::{
    IoManager, RoiManager, RunManager, SpectrogramManager, SpectrumManager, shutdown_all,
};
use crate::logging::LogBuffer;
use crate::settings::SharedSettings;
use crate::theme::ThemeManager;

/// Trait implemented by UI frontends (egui, headless, TUI, etc.) driven by [`AppCore`].
///
/// Frontends only ever receive `&AppCore` (read-only) and communicate state
/// changes back via [`AppCommand`].
pub trait Frontend {
    /// React to backend [`AppEvent`]s emitted during [`AppCore::step_with_commands`].
    fn handle_events(&mut self, core: &AppCore, events: &[AppEvent]);

    /// Drain any [`AppCommand`]s queued by the frontend since the last tick.
    fn drain_commands(&mut self) -> Vec<AppCommand>;

    /// Optional cleanup hook invoked before [`AppCore::shutdown`].
    fn on_shutdown(&mut self) {}
}

/// Headless-capable application core owning all managers and the dispatcher.
///
/// Manager fields are private with read-only getters so frontends can only
/// mutate domain state through [`AppCommand`] (`send_command` / `step_with_commands` / `tick`).
pub struct AppCore {
    pub settings: SharedSettings,
    run_manager: RunManager,
    spectrum_manager: SpectrumManager,
    roi_manager: RoiManager,
    spectrogram_manager: SpectrogramManager,
    io_manager: IoManager,
    theme_manager: Option<ThemeManager>,
    dispatcher: EventDispatcher,
    pub log_buffer: Arc<LogBuffer>,
    pub closing: bool,
}

impl AppCore {
    /// Read-only access to the device/GPS orchestration manager.
    pub const fn run_manager(&self) -> &RunManager {
        &self.run_manager
    }

    /// Read-only access to the spectrum manager.
    pub const fn spectrum_manager(&self) -> &SpectrumManager {
        &self.spectrum_manager
    }

    /// Read-only access to the ROI manager.
    pub const fn roi_manager(&self) -> &RoiManager {
        &self.roi_manager
    }

    /// Read-only access to the spectrogram manager.
    pub const fn spectrogram_manager(&self) -> &SpectrogramManager {
        &self.spectrogram_manager
    }

    /// Read-only access to the file I/O and library manager.
    pub const fn io_manager(&self) -> &IoManager {
        &self.io_manager
    }

    /// Read-only access to the optional theme manager.
    pub const fn theme_manager(&self) -> Option<&ThemeManager> {
        self.theme_manager.as_ref()
    }
    /// Construct an [`AppCore`] from already-initialized managers.
    #[expect(
        clippy::too_many_arguments,
        reason = "top-level core container receives all initialized managers"
    )]
    pub const fn new(
        settings: SharedSettings,
        run_manager: RunManager,
        spectrum_manager: SpectrumManager,
        roi_manager: RoiManager,
        spectrogram_manager: SpectrogramManager,
        io_manager: IoManager,
        theme_manager: Option<ThemeManager>,
        log_buffer: Arc<LogBuffer>,
    ) -> Self {
        Self {
            settings,
            run_manager,
            spectrum_manager,
            roi_manager,
            spectrogram_manager,
            io_manager,
            theme_manager,
            dispatcher: EventDispatcher::new(),
            log_buffer,
            closing: false,
        }
    }

    /// Queue a single imperative [`AppCommand`] for the next dispatch cycle.
    pub fn send_command(&mut self, cmd: AppCommand) {
        self.dispatcher.send_command(cmd);
    }

    /// Queue a batch of imperative [`AppCommand`]s for the next dispatch cycle.
    pub fn send_commands<I: IntoIterator<Item = AppCommand>>(&mut self, cmds: I) {
        self.dispatcher.send_commands(cmds);
    }

    /// Run one dispatch cycle (queued commands + manager/device events) and
    /// return the [`AppEvent`]s emitted during this cycle.
    pub fn step(&mut self) -> Vec<AppEvent> {
        self.step_with_commands(std::iter::empty())
    }

    /// Run one dispatch cycle with additional incoming [`AppCommand`]s and
    /// return the [`AppEvent`]s emitted during this cycle.
    pub fn step_with_commands<I: IntoIterator<Item = AppCommand>>(
        &mut self,
        commands: I,
    ) -> Vec<AppEvent> {
        self.dispatcher.dispatch_with_commands(
            &mut self.spectrum_manager,
            &mut self.roi_manager,
            &mut self.spectrogram_manager,
            &mut self.run_manager,
            &mut self.io_manager,
            self.theme_manager.as_mut(),
            &self.settings,
            commands,
        )
    }

    /// Run one frontend-synchronized tick: drain frontend commands, step all
    /// managers, and deliver emitted events back to the frontend.
    pub fn tick<F: Frontend>(&mut self, frontend: &mut F) {
        let cmds = frontend.drain_commands();
        let events = self.step_with_commands(cmds);
        frontend.handle_events(self, &events);
    }

    /// Idempotently persist settings, close spectrograms, and stop the runtime.
    pub fn shutdown(&mut self) {
        if self.closing {
            return;
        }
        self.closing = true;
        shutdown_all(
            &mut self.run_manager,
            &mut self.spectrogram_manager,
            &self.settings,
        );
    }
}
