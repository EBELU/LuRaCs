//! Two-pane Craft Settings dialog with navigation sidebar and staged draft state.
//!
//! Covers application categories (Theme, Shortcuts, Plotting, Importing,
//! Scanning, GPS & map, Optimizer, Real-time values, Spectrogram, Logging,
//! Layouts) plus per-detector live hardware settings.
//!
//! Changes are staged in a `SettingsDraft` and committed on Apply via
//! [`Settings::update`](luracs_core::settings::Settings::update), which emits
//! `SettingChanged` events, and [`AppCommand::SetTheme`](luracs_core::AppCommand::SetTheme)
//! when the active theme name changes. All appearance controls (Theme, Craft
//! Tone, UI Density, UI Font, and Font Size) live-preview through
//! [`luracs_egui_kit::theme_egui::apply_appearance`] and revert cleanly on Cancel/Discard.
//!
//! Fields whose new value only takes effect on next launch
//! (`logging.buffer_length` today) trigger a restart-required modal on Apply.

mod draft;
mod sections;
mod shortcuts;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use craft_theme::Variant;
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;

use luracs_core::RunManager;
use luracs_core::settings::{Category, Settings, SharedSettings, SharedSettingsExt as _};
use luracs_core::theme::ThemeManager;
use luracs_egui_kit::LayoutStore;
use luracs_egui_kit::chrome::{ViewportShell, WindowPolicy};
use luracs_egui_kit::events::SettingsSideEffects;
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics};
use luracs_egui_kit::{ConfirmAction, ConfirmModal, InfoModal, Modal, ModalKind, PendingFileSlot};

use super::detector_settings::{DeviceSettingsDraft, render_detector_settings_pane};

#[cfg(test)]
use draft::DrawMode;
use draft::SettingsDraft;
#[cfg(test)]
use sections::color_scheme_label;
use sections::section;

/// Persistent viewport identifier for the floating Settings window.
pub const VIEWPORT_ID: &str = luracs_egui_kit::chrome::SETTINGS_VIEWPORT_ID;

/// Application-level settings categories in the left navigation sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSettingsSection {
    /// GPS sampling frequency (`Hz`), track marker alpha, and extra metadata flags.
    Gps,
    /// Default import behavior for ROIs, instruments, and calibrations.
    Importing,
    /// Workbench layout preset reset and JSON import/export controls.
    Layouts,
    /// Log verbosity, ring-buffer size (restart required), and file/console sinks.
    Logging,
    /// Peak-fitting optimizer iteration limit, tolerance, and chi-squared weighting.
    Optimizer,
    /// Spectrum draw mode, maximum energy axis (`keV`), and tabbed/combined layout.
    Plotting,
    /// Real-time count-rate and dose-rate ring-buffer length.
    RealTime,
    /// Acquisition polling intervals and USB/BLE scan durations (`s`).
    Scanning,
    /// Global keyboard shortcut overrides and conflict inspection.
    Shortcuts,
    /// Spectrogram history length and ROI display window (`s`).
    Spectrogram,
    /// Theme palette, Craft surface style/tone/density, plot colors, and font size.
    Theme,
}

pub(super) enum LayoutFileResult {
    Export(Option<PathBuf>),
    Import(Option<PathBuf>),
    OrtecRbfDir(Option<PathBuf>),
}

/// Active sub-view inside the collapsible Craft Theme Inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ThemeInspectorTab {
    Problems,
    #[default]
    Tokens,
}

/// Floating two-pane Settings window with staged draft state and live theme preview.
pub struct SettingsDialog {
    capturing_command: Option<&'static str>,
    committed_appearance: luracs_egui_kit::theme_egui::CraftAppearance,
    committed_font_size: u32,
    committed_theme_name: String,
    device_drafts: BTreeMap<String, DeviceSettingsDraft>,
    draft: SettingsDraft,
    /// Outbox for `GuiAction`s (theme commands, layout import/export/reset, settings side effects).
    pub gui_actions: luracs_egui_kit::GuiActionQueue,
    #[cfg(test)]
    last_content_rect: egui::Rect,
    #[cfg(test)]
    last_sidebar_rect: egui::Rect,
    layout_file_slot: PendingFileSlot<LayoutFileResult>,
    live_preview_dirty: bool,
    /// Whether the window is currently open (`open_with` refreshes the draft and sets this to `true`).
    pub open: bool,
    selected_nav: SettingsNavSelection,
    selected_theme_token: Option<craft_theme::ColorToken>,
    shortcut_filter: String,
    show_theme_inspector: bool,
    theme_inspector_tab: ThemeInspectorTab,
}

/// Active item in the two-pane Settings window sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsNavSelection {
    /// An application-level settings category.
    App(AppSettingsSection),
    /// A connected detector's live hardware settings pane, identified by device name.
    Detector(String),
}

#[derive(Default)]
struct LoggingSideEffects {
    catch_exceptions: Option<bool>,
    write_to_console: Option<bool>,
    write_to_file: Option<bool>,
}

impl AppSettingsSection {
    const ALL: [Self; 11] = [
        Self::Theme,
        Self::Shortcuts,
        Self::Plotting,
        Self::Importing,
        Self::Scanning,
        Self::Gps,
        Self::Optimizer,
        Self::RealTime,
        Self::Spectrogram,
        Self::Logging,
        Self::Layouts,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Theme => "Theme",
            Self::Shortcuts => "Shortcuts",
            Self::Plotting => "Plotting",
            Self::Importing => "Importing",
            Self::Scanning => "Scanning",
            Self::Gps => "GPS & map",
            Self::Optimizer => "Optimizer",
            Self::RealTime => "Real-time values",
            Self::Spectrogram => "Spectrogram",
            Self::Logging => "Logging",
            Self::Layouts => "Layouts",
        }
    }
}

impl SettingsDialog {
    /// Persistent viewport identifier matching [`VIEWPORT_ID`].
    pub const VIEWPORT_ID: &'static str = VIEWPORT_ID;

    /// Commits every changed draft field through `Settings::update` and emits
    /// the corresponding live UI side effects and restart warnings.
    fn apply(
        &mut self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        registry: &luracs_core::theme::ThemeRegistry,
        modal_stack: &mut Vec<Modal>,
    ) -> SettingsSideEffects {
        self.capturing_command = None;
        let mut effects = SettingsSideEffects::default();
        let current_theme_name = settings.read_settings().theme.name.clone();
        let theme_name_changed = current_theme_name != self.draft.theme.name;
        let appearance_changed = self.draft.theme.appearance != self.committed_appearance;
        self.apply_theme_preview(ui, registry, theme_name_changed, appearance_changed);

        // INVARIANT: Persist all changed fields under a single `SharedSettings`
        // write lock and explicitly drop the guard before running logging or
        // modal side effects so nothing can deadlock on re-entrant reads.
        let mut restart_fields: Vec<&'static str> = Vec::new();
        let (color_scheme_changed, spectrogram_history_changed, logging_changes) = {
            let mut settings_guard = settings.write_settings();
            let color_scheme_changed = self.apply_theme_fields(
                &mut settings_guard,
                theme_name_changed,
                appearance_changed,
            );
            apply_plotting_and_importing(&mut settings_guard, &self.draft);
            apply_scanning_and_gps(&mut settings_guard, &mut self.draft);
            let spectrogram_history_changed =
                apply_optimizer_realtime_and_spectrogram(&mut settings_guard, &self.draft);
            let logging_changes = apply_logging_and_keybindings(
                &mut settings_guard,
                &self.draft,
                &mut effects,
                &mut restart_fields,
            );

            if let Err(err) = settings_guard.save() {
                tracing::warn!(error = %err, "failed to persist settings after Apply");
            }
            drop(settings_guard);
            (
                color_scheme_changed,
                spectrogram_history_changed,
                logging_changes,
            )
        };

        self.emit_apply_side_effects(
            color_scheme_changed,
            spectrogram_history_changed,
            &logging_changes,
            &restart_fields,
            &mut effects,
            modal_stack,
        );
        effects
    }

    fn apply_theme_fields(
        &self,
        settings_guard: &mut Settings,
        theme_name_changed: bool,
        appearance_changed: bool,
    ) -> bool {
        if theme_name_changed {
            put_setting(
                settings_guard,
                Category::Theme,
                "name",
                serde_json::json!(self.draft.theme.name),
            );
        }
        if appearance_changed {
            let brightness_val = luracs_egui_kit::theme_egui::format_craft_brightness(
                self.draft.theme.appearance.brightness,
            )
            .map(str::to_owned);
            if settings_guard.theme.craft_brightness != brightness_val {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "craft_brightness",
                    serde_json::json!(brightness_val),
                );
            }
            let density_val = Some(
                luracs_egui_kit::theme_egui::format_craft_density(
                    self.draft.theme.appearance.density,
                )
                .to_owned(),
            );
            if settings_guard.theme.craft_density != density_val {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "craft_density",
                    serde_json::json!(density_val),
                );
            }
            let ui_font_val = Some(
                luracs_egui_kit::theme_egui::format_craft_ui_font(
                    self.draft.theme.appearance.ui_font,
                )
                .to_owned(),
            );
            if settings_guard.theme.craft_ui_font != ui_font_val {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "craft_ui_font",
                    serde_json::json!(ui_font_val),
                );
            }
        }
        let color_scheme_changed =
            if settings_guard.theme.color_rotator_scheme == self.draft.theme.color_rotator_scheme {
                false
            } else {
                put_setting(
                    settings_guard,
                    Category::Theme,
                    "color_rotator_scheme",
                    serde_json::json!(self.draft.theme.color_rotator_scheme),
                );
                true
            };
        if settings_guard.theme.font_size != self.draft.theme.font_size {
            put_setting(
                settings_guard,
                Category::Theme,
                "font_size",
                serde_json::json!(self.draft.theme.font_size),
            );
        }
        color_scheme_changed
    }

    fn apply_theme_preview(
        &mut self,
        ui: &egui::Ui,
        registry: &luracs_core::theme::ThemeRegistry,
        theme_name_changed: bool,
        appearance_changed: bool,
    ) {
        let font_size_changed = self.draft.theme.font_size != self.committed_font_size;
        if theme_name_changed || appearance_changed || font_size_changed || self.live_preview_dirty
        {
            if let Some(theme_def) = registry
                .get(&self.draft.theme.name)
                .or_else(|| registry.iter().next())
            {
                luracs_egui_kit::theme_egui::apply_appearance(
                    ui.ctx(),
                    theme_def,
                    self.draft.theme.appearance,
                    font_size_f32(self.draft.theme.font_size),
                );
            }
            self.committed_theme_name = self.draft.theme.name.clone();
            self.committed_appearance = self.draft.theme.appearance;
            self.committed_font_size = self.draft.theme.font_size;
            self.live_preview_dirty = false;
        }
        if theme_name_changed {
            self.gui_actions
                .push_cmd(luracs_core::AppCommand::SetTheme {
                    name: self.draft.theme.name.clone(),
                });
        }
    }

    /// Revert any active live preview, clear shortcut capture, and close the dialog.
    pub fn discard_and_close(
        &mut self,
        ctx: &egui::Context,
        registry: &luracs_core::theme::ThemeRegistry,
    ) {
        self.revert_live_preview(ctx, registry);
        self.capturing_command = None;
        self.open = false;
    }

    fn emit_apply_side_effects(
        &self,
        color_scheme_changed: bool,
        spectrogram_history_changed: Option<usize>,
        logging_changes: &LoggingSideEffects,
        restart_fields: &[&'static str],
        effects: &mut SettingsSideEffects,
        modal_stack: &mut Vec<Modal>,
    ) {
        if color_scheme_changed {
            effects.color_scheme = Some(self.draft.theme.color_rotator_scheme);
            tracing::info!(
                scheme = ?self.draft.theme.color_rotator_scheme,
                "colour scheme changed",
            );
        }
        if let Some(len) = spectrogram_history_changed {
            effects.spectrogram_history_len = Some(len);
            tracing::info!(length = len, "spectrogram history length changed");
        }
        emit_logging_side_effects(logging_changes);
        push_restart_modal(restart_fields, modal_stack);
    }

    /// Returns `true` when the Settings dialog is open and has an active
    /// unapplied appearance live preview.
    #[must_use]
    pub const fn has_live_preview(&self) -> bool {
        self.open && self.live_preview_dirty
    }

    /// Returns `true` while the Shortcuts pane is actively capturing a keypress.
    #[must_use]
    pub const fn is_capturing_shortcut(&self) -> bool {
        self.open && self.capturing_command.is_some()
    }

    fn is_dirty(&self, settings: &Settings) -> bool {
        self.draft != SettingsDraft::from_settings(settings)
    }

    /// Creates a closed [`SettingsDialog`] initialized with default draft values.
    #[must_use]
    pub fn new() -> Self {
        // Populate with defaults so `render` is well-defined before the
        // first `open_with` call. The draft is re-synced on every open.
        Self {
            capturing_command: None,
            committed_appearance: luracs_egui_kit::theme_egui::CraftAppearance::default(),
            committed_font_size: luracs_core::settings::Theme::default().font_size,
            committed_theme_name: luracs_core::theme::names::DEFAULT.to_owned(),
            device_drafts: BTreeMap::new(),
            draft: SettingsDraft::default(),
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            #[cfg(test)]
            last_content_rect: egui::Rect::NOTHING,
            #[cfg(test)]
            last_sidebar_rect: egui::Rect::NOTHING,
            layout_file_slot: PendingFileSlot::new(),
            live_preview_dirty: false,
            open: false,
            selected_nav: SettingsNavSelection::App(AppSettingsSection::Theme),
            selected_theme_token: None,
            shortcut_filter: String::new(),
            show_theme_inspector: false,
            theme_inspector_tab: ThemeInspectorTab::Tokens,
        }
    }

    #[cfg(test)]
    fn new_with(settings: &Settings) -> Self {
        let draft = SettingsDraft::from_settings(settings);
        Self {
            capturing_command: None,
            committed_appearance: draft.theme.appearance,
            committed_font_size: draft.theme.font_size,
            committed_theme_name: draft.theme.name.clone(),
            device_drafts: BTreeMap::new(),
            draft,
            gui_actions: luracs_egui_kit::GuiActionQueue::new(),
            last_content_rect: egui::Rect::NOTHING,
            last_sidebar_rect: egui::Rect::NOTHING,
            layout_file_slot: PendingFileSlot::new(),
            live_preview_dirty: false,
            open: false,
            selected_nav: SettingsNavSelection::App(AppSettingsSection::Theme),
            selected_theme_token: None,
            shortcut_filter: String::new(),
            show_theme_inspector: false,
            theme_inspector_tab: ThemeInspectorTab::Tokens,
        }
    }

    /// Opens the dialog directly on a connected detector's live settings pane.
    pub fn open_for_device(&mut self, settings: &Settings, device_name: String) {
        if !self.open {
            self.draft = SettingsDraft::from_settings(settings);
            self.committed_theme_name = self.draft.theme.name.clone();
            self.committed_appearance = self.draft.theme.appearance;
            self.committed_font_size = self.draft.theme.font_size;
            self.live_preview_dirty = false;
            self.capturing_command = None;
            for dev_draft in self.device_drafts.values_mut() {
                dev_draft.request_refresh();
            }
        } else if let Some(dev_draft) = self.device_drafts.get_mut(&device_name) {
            dev_draft.request_refresh();
        }
        self.selected_nav = SettingsNavSelection::Detector(device_name);
        self.open = true;
    }

    /// Opens the dialog after refreshing the staged draft from `settings`.
    pub fn open_with(&mut self, settings: &Settings) {
        self.draft = SettingsDraft::from_settings(settings);
        self.committed_theme_name = self.draft.theme.name.clone();
        self.committed_appearance = self.draft.theme.appearance;
        self.committed_font_size = self.draft.theme.font_size;
        self.live_preview_dirty = false;
        self.capturing_command = None;
        for dev_draft in self.device_drafts.values_mut() {
            dev_draft.request_refresh();
        }
        self.open = true;
    }

    /// Polls any pending asynchronous layout/folder file dialog and enqueues resulting actions.
    pub fn poll_layout_file_dialog(&mut self) {
        let Some(result) = self.layout_file_slot.take_ready() else {
            return;
        };
        match result {
            LayoutFileResult::Export(Some(path)) => {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::ExportLayouts(path));
            }
            LayoutFileResult::Import(Some(path)) => {
                self.gui_actions
                    .push(luracs_egui_kit::GuiAction::ImportLayouts(path));
            }
            LayoutFileResult::OrtecRbfDir(Some(path)) => {
                self.draft.scanning.ortec_rbf_dir = path.display().to_string();
            }
            LayoutFileResult::Export(None)
            | LayoutFileResult::Import(None)
            | LayoutFileResult::OrtecRbfDir(None) => {}
        }
    }

    /// Renders the floating Settings viewport; no-ops when `open` is `false`.
    pub fn render(
        &mut self,
        ui: &egui::Ui,
        settings: &SharedSettings,
        theme_manager: &ThemeManager,
        run_manager: &RunManager,
        modal_stack: &mut Vec<Modal>,
    ) {
        let mut effects = SettingsSideEffects::default();
        self.poll_layout_file_dialog();
        if !self.open {
            return;
        }

        let layouts_path = {
            let settings_guard = settings.read_settings();
            LayoutStore::layouts_path_from_persistence(&settings_guard.paths.persistence_file)
        };

        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);

        let dirty = self.is_dirty(&settings.read_settings());
        let modal_open = luracs_egui_kit::modals::has_modal_in_stack(modal_stack, viewport_id);
        let cancel_label = if dirty { "Cancel" } else { "Close" };

        let mut apply_clicked = false;
        let mut cancel_clicked = false;
        let mut close_from_modal = false;

        let outcome = ViewportShell::new(
            VIEWPORT_ID,
            "Settings",
            WindowPolicy::Fixed {
                base_size: [720.0_f32, 560.0_f32],
            },
        )
        .dirty(dirty)
        .modal_open(modal_open)
        .show(
            ui,
            |body_ui| {
                if dirty && body_ui.input(|input| input.viewport().close_requested()) {
                    body_ui
                        .ctx()
                        .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }

                self.render_two_pane_content(
                    body_ui,
                    theme_manager.registry(),
                    run_manager,
                    &layouts_path,
                    modal_open,
                );

                if matches!(
                    luracs_egui_kit::modals::render_modals_in_stack(
                        body_ui,
                        modal_stack,
                        viewport_id,
                    ),
                    Some(ConfirmAction::DiscardSettingsChanges)
                ) {
                    close_from_modal = true;
                }
            },
            |_| {},
            |footer_ui| {
                footer_ui.add_enabled_ui(!modal_open, |btns_ui| {
                    if Button::new(cancel_label)
                        .variant(Variant::SECONDARY)
                        .show(btns_ui)
                        .clicked()
                    {
                        cancel_clicked = true;
                    }
                    if Button::new("Apply")
                        .variant(Variant::PRIMARY)
                        .enabled(dirty)
                        .show(btns_ui)
                        .clicked()
                    {
                        apply_clicked = true;
                    }
                });
            },
        );

        if apply_clicked {
            effects = self.apply(ui, settings, theme_manager.registry(), modal_stack);
        }
        if !modal_open
            && (cancel_clicked || outcome.close_requested)
            && self.request_cancel(settings, modal_stack)
        {
            self.discard_and_close(ui.ctx(), theme_manager.registry());
        }
        if close_from_modal {
            self.discard_and_close(ui.ctx(), theme_manager.registry());
        }
        if effects.color_scheme.is_some()
            || effects.spectrogram_history_len.is_some()
            || effects.keybindings.is_some()
        {
            self.gui_actions
                .push(luracs_egui_kit::GuiAction::SettingsApplied(effects));
        }
    }

    fn render_content_pane(
        &mut self,
        ui: &mut egui::Ui,
        active_nav: &SettingsNavSelection,
        registry: &luracs_core::theme::ThemeRegistry,
        run_manager: &RunManager,
        layouts_path: &Path,
    ) {
        let metrics = UiMetrics::from_ui(ui);
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        match active_nav {
            SettingsNavSelection::App(sec) => {
                self.render_single_app_section(*sec, registry, layouts_path, ui);
            }
            SettingsNavSelection::Detector(name) => {
                if let Some(dev) = run_manager.get_device(name) {
                    ui.label(
                        egui::RichText::new("Detector settings commit live to the device.")
                            .small()
                            .color(tokens.colors.text.muted),
                    );
                    ui.add_space(metrics.gap.y);
                    let draft = self.device_drafts.entry(name.clone()).or_default();
                    render_detector_settings_pane(
                        ui,
                        &dev,
                        draft,
                        run_manager,
                        &mut self.gui_actions,
                    );
                } else {
                    ui.label(
                        egui::RichText::new("Detector disconnected.")
                            .color(tokens.colors.text.muted),
                    );
                }
            }
        }
    }

    #[cfg(test)]
    fn render_sections_with_registry(
        &mut self,
        registry: &luracs_core::theme::ThemeRegistry,
        ui: &mut egui::Ui,
    ) {
        section(ui, "Theme", |ui| {
            self.render_theme_with_registry(registry, ui);
        });
        section(ui, "Plotting", |ui| {
            self.render_plotting(ui);
        });
        section(ui, "Importing", |ui| {
            self.render_importing(ui);
        });
        section(ui, "Scanning", |ui| {
            self.render_scanning(ui);
        });
        section(ui, "GPS & map", |ui| {
            self.render_gps(ui);
        });
        section(ui, "Optimizer", |ui| {
            self.render_optimizer(ui);
        });
        section(ui, "Real-time values", |ui| {
            self.render_real_time(ui);
        });
        section(ui, "Spectrogram", |ui| {
            self.render_spectrogram(ui);
        });
        section(ui, "Logging", |ui| {
            self.render_logging(ui);
        });
    }

    fn render_single_app_section(
        &mut self,
        sec: AppSettingsSection,
        registry: &luracs_core::theme::ThemeRegistry,
        layouts_path: &Path,
        ui: &mut egui::Ui,
    ) {
        section(ui, sec.label(), |ui| match sec {
            AppSettingsSection::Theme => self.render_theme_with_registry(registry, ui),
            AppSettingsSection::Shortcuts => self.render_shortcuts(ui),
            AppSettingsSection::Plotting => self.render_plotting(ui),
            AppSettingsSection::Importing => self.render_importing(ui),
            AppSettingsSection::Scanning => self.render_scanning(ui),
            AppSettingsSection::Gps => self.render_gps(ui),
            AppSettingsSection::Optimizer => self.render_optimizer(ui),
            AppSettingsSection::RealTime => self.render_real_time(ui),
            AppSettingsSection::Spectrogram => self.render_spectrogram(ui),
            AppSettingsSection::Logging => self.render_logging(ui),
            AppSettingsSection::Layouts => self.render_layouts(layouts_path, ui),
        });
    }

    fn render_two_pane_content(
        &mut self,
        ui: &mut egui::Ui,
        registry: &luracs_core::theme::ThemeRegistry,
        run_manager: &RunManager,
        layouts_path: &Path,
        modal_open: bool,
    ) {
        let mut connected = run_manager.list_devices();
        connected.sort();

        // Prune drafts for disconnected devices and fall back cleanly if the selected
        // detector disconnected while the dialog was open.
        self.device_drafts
            .retain(|name, _| connected.iter().any(|dev_name| dev_name == name));
        if let SettingsNavSelection::Detector(active_dev) = &self.selected_nav
            && !connected.iter().any(|dev_name| dev_name == active_dev)
        {
            self.selected_nav = SettingsNavSelection::App(AppSettingsSection::Theme);
        }

        let metrics = UiMetrics::from_ui(ui);
        let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
        let sidebar_w = metrics.clamp_em(13.0_f32, 150.0_f32, 220.0_f32);
        let active_nav = self.selected_nav.clone();
        let mut next_nav: Option<SettingsNavSelection> = None;
        #[cfg(test)]
        let mut sidebar_rect = egui::Rect::NOTHING;
        #[cfg(test)]
        let mut content_rect = egui::Rect::NOTHING;

        ui.add_enabled_ui(!modal_open, |enabled_ui| {
            Split::horizontal("settings_two_pane")
                .resizable(true)
                .pane(
                    SizeSpec::Fixed(sidebar_w),
                    ScrollMode::Vertical,
                    |sidebar_ui| {
                        let pane_rect = sidebar_ui.max_rect();
                        #[cfg(test)]
                        {
                            sidebar_rect = pane_rect;
                        }
                        render_sidebar_pane(
                            sidebar_ui,
                            pane_rect,
                            &tokens,
                            &active_nav,
                            &connected,
                            run_manager,
                            &mut next_nav,
                        );
                    },
                )
                .pane(
                    SizeSpec::Fill { min: 240.0_f32 },
                    ScrollMode::Vertical,
                    |content_ui| {
                        #[cfg(test)]
                        {
                            content_rect = content_ui.max_rect();
                        }
                        self.render_content_pane(
                            content_ui,
                            &active_nav,
                            registry,
                            run_manager,
                            layouts_path,
                        );
                    },
                )
                .show(enabled_ui);
        });

        #[cfg(test)]
        {
            self.last_sidebar_rect = sidebar_rect;
            self.last_content_rect = content_rect;
        }

        if let Some(nav) = next_nav {
            if nav != self.selected_nav {
                self.capturing_command = None;
            }
            self.selected_nav = nav;
        }
    }

    /// Requests closing the Settings dialog, pushing a discard confirmation modal if the draft is dirty.
    ///
    /// Returns `true` when clean and safe to close immediately, or `false` when awaiting modal confirmation.
    pub fn request_cancel(
        &mut self,
        settings: &SharedSettings,
        modal_stack: &mut Vec<Modal>,
    ) -> bool {
        self.capturing_command = None;
        let settings_guard = settings.read_settings();
        let dirty = self.is_dirty(&settings_guard);
        drop(settings_guard);

        if !dirty {
            return true; // clean → close immediately
        }

        let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        if !luracs_egui_kit::modals::has_modal_in_stack(modal_stack, viewport_id) {
            modal_stack.push(Modal::new(
                viewport_id,
                ModalKind::Confirm(ConfirmModal::new(
                    "Discard changes?",
                    "You have unapplied changes. Discard them and close the settings window?",
                    ConfirmAction::DiscardSettingsChanges,
                )),
            ));
        }
        false // keep dialog open until the modal decides
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn revert_live_preview(
        &mut self,
        ctx: &egui::Context,
        registry: &luracs_core::theme::ThemeRegistry,
    ) {
        if self.live_preview_dirty {
            if let Some(theme_def) = registry
                .get(&self.committed_theme_name)
                .or_else(|| registry.iter().next())
            {
                luracs_egui_kit::theme_egui::apply_appearance(
                    ctx,
                    theme_def,
                    self.committed_appearance,
                    font_size_f32(self.committed_font_size),
                );
            }
            self.live_preview_dirty = false;
        }
    }

    /// Keeps `committed_theme_name` in sync when an external theme change occurs
    /// so canceling an active live preview reverts to the latest active theme.
    pub fn sync_external_theme_change(&mut self, theme_name: &str) {
        theme_name.clone_into(&mut self.committed_theme_name);
    }
}

impl std::fmt::Debug for SettingsDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingsDialog")
            .field("open", &self.open)
            .field("selected_nav", &self.selected_nav)
            .field("live_preview_dirty", &self.live_preview_dirty)
            .finish_non_exhaustive()
    }
}

impl Default for SettingsDialog {
    fn default() -> Self {
        Self::new()
    }
}

fn apply_logging_and_keybindings(
    settings_guard: &mut Settings,
    draft: &SettingsDraft,
    effects: &mut SettingsSideEffects,
    restart_fields: &mut Vec<&'static str>,
) -> LoggingSideEffects {
    let mut changes = LoggingSideEffects::default();

    if settings_guard.logging.verbose_calculations != draft.logging.verbose_calculations {
        put_setting(
            settings_guard,
            Category::Logging,
            "verbose_calculations",
            serde_json::json!(draft.logging.verbose_calculations),
        );
    }
    if settings_guard.logging.buffer_length != draft.logging.buffer_length {
        put_setting(
            settings_guard,
            Category::Logging,
            "buffer_length",
            serde_json::json!(draft.logging.buffer_length),
        );
        restart_fields.push("logging.buffer_length");
    }
    if settings_guard.logging.catch_exceptions != draft.logging.catch_exceptions {
        put_setting(
            settings_guard,
            Category::Logging,
            "catch_exceptions",
            serde_json::json!(draft.logging.catch_exceptions),
        );
        changes.catch_exceptions = Some(draft.logging.catch_exceptions);
    }
    if settings_guard.logging.write_to_file != draft.logging.sinks.write_to_file {
        put_setting(
            settings_guard,
            Category::Logging,
            "write_to_file",
            serde_json::json!(draft.logging.sinks.write_to_file),
        );
        changes.write_to_file = Some(draft.logging.sinks.write_to_file);
    }
    if settings_guard.logging.write_to_console != draft.logging.sinks.write_to_console {
        put_setting(
            settings_guard,
            Category::Logging,
            "write_to_console",
            serde_json::json!(draft.logging.sinks.write_to_console),
        );
        changes.write_to_console = Some(draft.logging.sinks.write_to_console);
    }

    let normalized_kb = luracs_core::Keymap::from_overrides(&draft.keybindings)
        .overrides()
        .clone();
    if settings_guard.keybindings != normalized_kb {
        match settings_guard.set_keybindings(normalized_kb) {
            Ok(()) => {
                effects.keybindings = Some(settings_guard.keybindings.clone());
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to update keybindings");
            }
        }
    }

    changes
}

fn apply_optimizer_realtime_and_spectrogram(
    settings_guard: &mut Settings,
    draft: &SettingsDraft,
) -> Option<usize> {
    if settings_guard.optimizer.max_iter != draft.optimizer.max_iter {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "max_iter",
            serde_json::json!(draft.optimizer.max_iter),
        );
    }
    if (settings_guard.optimizer.tolerance - draft.optimizer.tolerance).abs() > f64::EPSILON {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "tolerance",
            serde_json::json!(draft.optimizer.tolerance),
        );
    }
    if settings_guard.optimizer.use_chi2_weight != draft.optimizer.use_chi2_weight {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "use_chi2_weight",
            serde_json::json!(draft.optimizer.use_chi2_weight),
        );
    }
    if settings_guard.optimizer.integrate_bins != draft.optimizer.integrate_bins {
        put_setting(
            settings_guard,
            Category::Optimizer,
            "integrate_bins",
            serde_json::json!(draft.optimizer.integrate_bins),
        );
    }

    if settings_guard.real_time.values_buffer_length != draft.real_time.values_buffer_length {
        put_setting(
            settings_guard,
            Category::RealTime,
            "values_buffer_length",
            serde_json::json!(draft.real_time.values_buffer_length),
        );
    }

    let spectrogram_history_changed =
        if settings_guard.spectrogram.history_length == draft.spectrogram.history_length {
            None
        } else {
            put_setting(
                settings_guard,
                Category::Spectrogram,
                "history_length",
                serde_json::json!(draft.spectrogram.history_length),
            );
            Some(draft.spectrogram.history_length)
        };
    if (settings_guard.spectrogram.roi_display_duration_s
        - draft.spectrogram.roi_display_duration_s)
        .abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Spectrogram,
            "roi_display_duration_s",
            serde_json::json!(draft.spectrogram.roi_display_duration_s),
        );
    }
    spectrogram_history_changed
}

fn apply_plotting_and_importing(settings_guard: &mut Settings, draft: &SettingsDraft) {
    let (pen, brush) = draft.plotting.draw_mode.to_flags();
    if settings_guard.plotting.pen != pen {
        put_setting(
            settings_guard,
            Category::Plotting,
            "pen",
            serde_json::json!(pen),
        );
    }
    if settings_guard.plotting.brush != brush {
        put_setting(
            settings_guard,
            Category::Plotting,
            "brush",
            serde_json::json!(brush),
        );
    }
    if (settings_guard.plotting.energy_max - draft.plotting.energy_max).abs() > f64::EPSILON {
        put_setting(
            settings_guard,
            Category::Plotting,
            "energy_max",
            serde_json::json!(draft.plotting.energy_max),
        );
    }
    if settings_guard.plotting.tabbed_spectrum_view != draft.plotting.tabbed_spectrum_view {
        put_setting(
            settings_guard,
            Category::Plotting,
            "tabbed_spectrum_view",
            serde_json::json!(draft.plotting.tabbed_spectrum_view),
        );
    }

    if settings_guard.importing.load_rois != draft.importing.load_rois {
        put_setting(
            settings_guard,
            Category::Importing,
            "load_rois",
            serde_json::json!(draft.importing.load_rois),
        );
    }
    if settings_guard.importing.load_instrument != draft.importing.load_instrument {
        put_setting(
            settings_guard,
            Category::Importing,
            "load_instrument",
            serde_json::json!(draft.importing.load_instrument),
        );
    }
    if settings_guard.importing.load_calibration != draft.importing.load_calibration {
        put_setting(
            settings_guard,
            Category::Importing,
            "load_calibration",
            serde_json::json!(draft.importing.load_calibration),
        );
    }
}

fn apply_scanning_and_gps(settings_guard: &mut Settings, draft: &mut SettingsDraft) {
    if (settings_guard.scanning.update_loop_delay_s - draft.scanning.update_loop_delay_s).abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Scanning,
            "update_loop_delay_s",
            serde_json::json!(draft.scanning.update_loop_delay_s),
        );
    }
    if (settings_guard.scanning.spectrum_update_delay_s - draft.scanning.spectrum_update_delay_s)
        .abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Scanning,
            "spectrum_update_delay_s",
            serde_json::json!(draft.scanning.spectrum_update_delay_s),
        );
    }
    if settings_guard.scanning.ui_scan_length != draft.scanning.ui_scan_length {
        put_setting(
            settings_guard,
            Category::Scanning,
            "ui_scan_length",
            serde_json::json!(draft.scanning.ui_scan_length),
        );
    }
    if settings_guard.scanning.headless_scan_length != draft.scanning.headless_scan_length {
        put_setting(
            settings_guard,
            Category::Scanning,
            "headless_scan_length",
            serde_json::json!(draft.scanning.headless_scan_length),
        );
    }
    let next_ortec_rbf_dir = {
        let trimmed = draft.scanning.ortec_rbf_dir.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    if settings_guard.scanning.ortec_rbf_dir != next_ortec_rbf_dir {
        put_setting(
            settings_guard,
            Category::Scanning,
            "ortec_rbf_dir",
            serde_json::json!(next_ortec_rbf_dir),
        );
    }
    draft.scanning.ortec_rbf_dir = settings_guard
        .scanning
        .ortec_rbf_dir
        .clone()
        .unwrap_or_default();

    if (settings_guard.gps.sample_frequency - draft.gps.sample_frequency).abs() > f64::EPSILON {
        put_setting(
            settings_guard,
            Category::Gps,
            "sample_frequency",
            serde_json::json!(draft.gps.sample_frequency),
        );
    }
    if settings_guard.gps.point_alpha != draft.gps.point_alpha {
        put_setting(
            settings_guard,
            Category::Gps,
            "point_alpha",
            serde_json::json!(draft.gps.point_alpha),
        );
    }
    if (settings_guard.gps.move_to_current_max_rate_s - draft.gps.move_to_current_max_rate_s).abs()
        > f64::EPSILON
    {
        put_setting(
            settings_guard,
            Category::Gps,
            "move_to_current_max_rate_s",
            serde_json::json!(draft.gps.move_to_current_max_rate_s),
        );
    }
    if settings_guard.gps.save_extra_gps_data != draft.gps.save_extra_gps_data {
        put_setting(
            settings_guard,
            Category::Gps,
            "save_extra_gps_data",
            serde_json::json!(draft.gps.save_extra_gps_data),
        );
    }
    if settings_guard.gps.save_extra_measurement_time_data
        != draft.gps.save_extra_measurement_time_data
    {
        put_setting(
            settings_guard,
            Category::Gps,
            "save_extra_measurement_time_data",
            serde_json::json!(draft.gps.save_extra_measurement_time_data),
        );
    }
}

fn apply_logging_bool(setting: Option<bool>, setter: fn(bool), field_name: &'static str) {
    if let Some(enabled) = setting {
        setter(enabled);
        tracing::info!(enabled, field = field_name, "logging setting changed");
    }
}

fn emit_logging_side_effects(logging_changes: &LoggingSideEffects) {
    apply_logging_bool(
        logging_changes.catch_exceptions,
        luracs_core::logging::set_catch_exceptions,
        "catch_exceptions",
    );
    apply_logging_bool(
        logging_changes.write_to_file,
        luracs_core::logging::set_write_to_file,
        "write_to_file",
    );
    apply_logging_bool(
        logging_changes.write_to_console,
        luracs_core::logging::set_write_to_console,
        "write_to_console",
    );
}

pub(super) fn f32_to_i8_clamped(val: f32) -> i8 {
    if val.is_nan() {
        return 0_i8;
    }
    let clamped = val.round().clamp(-128.0_f32, 127.0_f32);
    if clamped <= -128.0_f32 {
        return i8::MIN;
    }
    let negative = clamped < 0.0_f32;
    let mag = clamped.abs();
    let mut out = 0_i8;
    for bit in (0_u8..7_u8).rev() {
        let candidate = out | (1_i8 << bit);
        if f32::from(candidate) <= mag {
            out = candidate;
        }
    }
    if negative { out.saturating_neg() } else { out }
}

pub(super) fn f32_to_u8_clamped(val: f32) -> u8 {
    let clamped = val.round().clamp(0.0_f32, 255.0_f32);
    let mut out = 0_u8;
    for bit in (0_u8..8_u8).rev() {
        let candidate = out | (1_u8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

pub(super) fn font_size_f32(size: u32) -> f32 {
    f32::from(u16::try_from(size).unwrap_or(u16::MAX))
}

fn push_restart_modal(restart_fields: &[&'static str], modal_stack: &mut Vec<Modal>) {
    if restart_fields.is_empty() {
        return;
    }
    let message = format!(
        "The following settings require a restart of the program to \
         take effect:\n{}",
        restart_fields.join("\n")
    );
    let viewport_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
    modal_stack.push(Modal::new(
        viewport_id,
        ModalKind::Info(InfoModal::new("Restart required", message)),
    ));
}

fn put_setting(
    settings_guard: &mut Settings,
    category: Category,
    field: &str,
    value: serde_json::Value,
) {
    drop(settings_guard.update(category, field, value));
}

fn render_sidebar_pane(
    ui: &mut egui::Ui,
    pane_rect: egui::Rect,
    tokens: &luracs_egui_kit::theme_egui::Tokens,
    active_nav: &SettingsNavSelection,
    connected: &[String],
    run_manager: &RunManager,
    next_nav: &mut Option<SettingsNavSelection>,
) {
    ui.painter().rect_filled(
        pane_rect,
        egui::CornerRadius::ZERO,
        tokens.colors.surface.chrome,
    );
    ui.painter().line_segment(
        [
            egui::pos2(pane_rect.right(), pane_rect.top()),
            egui::pos2(pane_rect.right(), pane_rect.bottom()),
        ],
        egui::Stroke::new(tokens.shape.stroke_width, tokens.colors.line.divider),
    );
    egui::Frame::NONE
        .inner_margin(egui::Margin::same(f32_to_i8_clamped(tokens.size.pad_sm)))
        .show(ui, |frame_ui| {
            frame_ui.label(
                egui::RichText::new("APPLICATION")
                    .size(tokens.typography.small.max(10.5_f32))
                    .strong()
                    .color(tokens.colors.text.muted),
            );
            frame_ui.add_space(4.0_f32);
            for sec in AppSettingsSection::ALL {
                let is_sel = *active_nav == SettingsNavSelection::App(sec);
                if settings_nav_item(frame_ui, is_sel, sec.label()).clicked() {
                    *next_nav = Some(SettingsNavSelection::App(sec));
                }
            }

            frame_ui.add_space(8.0_f32);
            craft_ui_widgets::display::Divider::horizontal().show(frame_ui);
            frame_ui.add_space(6.0_f32);
            frame_ui.label(
                egui::RichText::new("CONNECTED DETECTORS")
                    .size(tokens.typography.small.max(10.5_f32))
                    .strong()
                    .color(tokens.colors.text.muted),
            );
            frame_ui.add_space(4.0_f32);
            if connected.is_empty() {
                frame_ui
                    .label(egui::RichText::new("None connected").color(tokens.colors.text.muted));
            } else {
                for name in connected {
                    let is_sel = matches!(
                        active_nav,
                        SettingsNavSelection::Detector(sel) if sel == name
                    );
                    let model_suffix = run_manager
                        .get_device(name)
                        .map_or_else(String::new, |dev_info| format!(" ({})", dev_info.model));
                    let label = format!("{name}{model_suffix}");
                    if settings_nav_item(frame_ui, is_sel, &label).clicked() {
                        *next_nav = Some(SettingsNavSelection::Detector(name.clone()));
                    }
                }
            }
        });
}

/// Renders a full-width Craft sidebar navigation row with rounded hover/selection highlight,
/// a 2 px left accent indicator bar when active, focus ring, disabled visuals, and ellipsis
/// truncation with hover tooltip.
fn settings_nav_item(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let tokens = luracs_egui_kit::theme_egui::tokens_from_ctx(ui.ctx());
    let enabled = ui.is_enabled();
    let height = ui
        .spacing()
        .interact_size
        .y
        .max(tokens.typography.body + 10.0_f32);
    let width = ui.available_width().max(1.0_f32);
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label));

    let mut elided = false;
    if ui.is_rect_visible(rect) {
        let cr = egui::CornerRadius::same(f32_to_u8_clamped(tokens.shape.control_radius));
        let bg = if selected {
            tokens.colors.accent.selected
        } else if enabled && response.is_pointer_button_down_on() {
            tokens.colors.state.pressed
        } else if enabled && response.hovered() {
            tokens.colors.state.hover
        } else {
            egui::Color32::TRANSPARENT
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, cr, bg);
        }
        if selected {
            let accent_bar = egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.top() + 3.0_f32),
                egui::pos2(rect.left() + 2.0_f32, rect.bottom() - 3.0_f32),
            );
            ui.painter().rect_filled(
                accent_bar,
                egui::CornerRadius::ZERO,
                tokens.colors.accent.accent,
            );
        }
        if enabled && response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                cr,
                egui::Stroke::new(1.5_f32, tokens.colors.accent.accent),
                egui::StrokeKind::Inside,
            );
        }
        let fg = if !enabled {
            tokens.colors.text.disabled
        } else if selected || response.hovered() {
            tokens.colors.text.primary
        } else {
            tokens.colors.text.muted
        };
        let text_left = rect.left() + 10.0_f32;
        let avail_w = (rect.right() - 6.0_f32 - text_left).max(1.0_f32);
        let mut job = egui::text::LayoutJob::single_section(
            label.to_owned(),
            egui::TextFormat::simple(egui::FontId::proportional(tokens.typography.body), fg),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(avail_w);
        let galley = ui.painter().layout_job(job);
        elided = galley.elided;
        let text_pos = egui::pos2(
            text_left,
            galley.size().y.mul_add(-0.5_f32, rect.center().y),
        );
        ui.painter().galley(text_pos, galley, fg);
    }

    if elided {
        response = response.on_hover_text(label);
    }

    response
}
