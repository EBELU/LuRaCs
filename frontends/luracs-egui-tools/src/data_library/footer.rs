//! Footer bar widgets, options, export menu, and footer event dispatch for [`DataLibraryWindow`].

use std::path::PathBuf;

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Bind, Props as _, Show as _, ShowContainer as _};
use craft_ui_widgets::buttons::Button;
use craft_ui_widgets::choice::Checkbox;
use eframe::egui;

use luracs_core::settings::SharedSettings;
use luracs_core::{IoManager, SpectrogramManager};
#[cfg(test)]
use luracs_egui_kit::chrome::render_footer_bar;
use luracs_egui_kit::events::DataLibraryTab;

use super::DataLibraryWindow;

#[derive(Debug, Clone, Copy)]
pub(super) enum FooterEvent {
    Close,
    Delete,
    Edit,
    ExportInstrumentXml(bool),
    ExportRoiXml,
    ExportSpectrogramDb,
    ExportSpectrogramXlsx,
    ExportSpectrumCsv,
    ExportSpectrumXlsx,
    ExportSpectrumXml,
    LoadRoiToSpectrogram,
    LoadRoiToSpectrum,
    LoadSpectrogram,
    LoadSpectrum,
    NewInstrument(bool),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FooterOptions {
    pub(crate) export_spectrum_data: bool,
    pub(crate) load_instrument: bool,
    pub(crate) load_rois: bool,
}

impl DataLibraryWindow {
    pub(super) fn finish_footer_frame(
        &mut self,
        ctx: &egui::Context,
        options: FooterOptions,
        action: Option<FooterEvent>,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) -> bool {
        self.options = options;

        let mut close_requested = false;
        if let Some(ev) = action {
            if matches!(ev, FooterEvent::Close) {
                close_requested = true;
            }
            self.handle_footer_event(ctx, ev, io_manager, spectrogram_manager, settings);
        }
        close_requested
    }

    fn handle_edit_event(
        &mut self,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
    ) {
        match self.active_tab {
            DataLibraryTab::Spectrum => {
                if let Some(path) = self.selected_spectrums.iter().next().cloned() {
                    self.start_edit_spectrum(io_manager, &path);
                }
            }
            DataLibraryTab::Spectrogram => {
                if let Some(path) = self.selected_spectrograms.iter().next().cloned() {
                    self.start_edit_spectrogram(spectrogram_manager, &path);
                }
            }
            DataLibraryTab::Roi => {
                if let Some(path) = self.selected_rois.iter().next().cloned() {
                    self.start_edit_roi(&path);
                }
            }
            DataLibraryTab::UniqueInstruments => {
                if let Some(key) = self.selected_unique_instruments.iter().next().cloned() {
                    self.start_edit_instrument(io_manager, true, &key);
                }
            }
            DataLibraryTab::GenericInstruments => {
                if let Some(key) = self.selected_generic_instruments.iter().next().cloned() {
                    self.start_edit_instrument(io_manager, false, &key);
                }
            }
        }
    }

    fn handle_footer_event(
        &mut self,
        ctx: &egui::Context,
        event: FooterEvent,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) {
        match event {
            FooterEvent::Delete => self.initiate_delete(),
            FooterEvent::Close => {}
            FooterEvent::Edit => self.handle_edit_event(io_manager, spectrogram_manager),
            FooterEvent::LoadSpectrum => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.load_spectrums(io_manager, &sel);
            }
            FooterEvent::LoadSpectrogram => {
                let sel: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
                self.load_spectrograms(settings, &sel);
            }
            FooterEvent::LoadRoiToSpectrum => {
                let sel: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
                self.load_rois_to_spectrum(&sel);
            }
            FooterEvent::LoadRoiToSpectrogram => {
                let sel: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
                self.load_rois_to_spectrogram(&sel);
            }
            FooterEvent::NewInstrument(is_unique) => {
                self.start_new_instrument(is_unique);
            }
            FooterEvent::ExportSpectrumXml => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.start_export_same(ctx, &sel, "xml", "LuRaCs XML (*.xml)");
            }
            FooterEvent::ExportSpectrumCsv => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.start_export_csv_spectrum(ctx, &sel);
            }
            FooterEvent::ExportSpectrumXlsx => {
                let sel: Vec<PathBuf> = self.selected_spectrums.iter().cloned().collect();
                self.start_export_xlsx_spectrum(ctx, &sel);
            }
            FooterEvent::ExportSpectrogramDb => {
                let sel: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
                self.start_export_same(ctx, &sel, "db", "LuRaCs SQLite Database (*.db)");
            }
            FooterEvent::ExportSpectrogramXlsx => {
                let sel: Vec<PathBuf> = self.selected_spectrograms.iter().cloned().collect();
                self.start_export_xlsx_spectrogram(ctx, &sel);
            }
            FooterEvent::ExportRoiXml => {
                let sel: Vec<PathBuf> = self.selected_rois.iter().cloned().collect();
                self.start_export_same(ctx, &sel, "xml", "LuRaCs ROI File (*.xml)");
            }
            FooterEvent::ExportInstrumentXml(is_unique) => {
                let paths: Vec<PathBuf> = if is_unique {
                    self.selected_unique_instruments.iter()
                } else {
                    self.selected_generic_instruments.iter()
                }
                .map(PathBuf::from)
                .filter(|path| path.exists())
                .collect();
                self.start_export_same(ctx, &paths, "xml", "LuRaCs Instrument File (*.xml)");
            }
        }
    }

    #[cfg(test)]
    pub(super) fn render_bottom_bar(
        &mut self,
        ui: &mut egui::Ui,
        io_manager: &IoManager,
        spectrogram_manager: &SpectrogramManager,
        settings: &SharedSettings,
    ) -> bool {
        let active_tab = self.active_tab;
        let sel_count = self.active_selection_count();
        let mut options = self.options;
        let mut left_action: Option<FooterEvent> = None;
        let mut right_action: Option<FooterEvent> = None;

        render_footer_bar(
            ui,
            |ui| {
                render_footer_left_ui(
                    ui,
                    active_tab,
                    sel_count > 0,
                    &mut options,
                    &mut left_action,
                );
            },
            |ui| {
                render_footer_right_ui(ui, active_tab, sel_count, true, &mut right_action);
            },
        );

        self.finish_footer_frame(
            ui.ctx(),
            options,
            left_action.or(right_action),
            io_manager,
            spectrogram_manager,
            settings,
        )
    }
}

fn render_export_menu_items(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    action: &mut Option<FooterEvent>,
    ran: &mut bool,
) {
    match active_tab {
        DataLibraryTab::Spectrum => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs XML (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrumXml);
                *ran = true;
            }
            if craft_ui_widgets::menu::MenuItem::new("CSV (*.csv)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrumCsv);
                *ran = true;
            }
            if craft_ui_widgets::menu::MenuItem::new("Excel Workbook (*.xlsx)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrumXlsx);
                *ran = true;
            }
        }
        DataLibraryTab::Spectrogram => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs SQLite Database (*.db)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrogramDb);
                *ran = true;
            }
            if craft_ui_widgets::menu::MenuItem::new("Excel Workbook (*.xlsx)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportSpectrogramXlsx);
                *ran = true;
            }
        }
        DataLibraryTab::Roi => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs ROI File (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportRoiXml);
                *ran = true;
            }
        }
        DataLibraryTab::UniqueInstruments => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs Instrument File (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportInstrumentXml(true));
                *ran = true;
            }
        }
        DataLibraryTab::GenericInstruments => {
            if craft_ui_widgets::menu::MenuItem::new("LuRaCs Instrument File (*.xml)")
                .show(ui)
                .ran
            {
                *action = Some(FooterEvent::ExportInstrumentXml(false));
                *ran = true;
            }
        }
    }
}

pub(super) fn render_footer_left_ui(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    has_selection: bool,
    options: &mut FooterOptions,
    action: &mut Option<FooterEvent>,
) {
    if Button::new("Delete")
        .variant(Variant::look(Emphasis::Outline, Tone::Bad))
        .enabled(has_selection)
        .show(ui)
        .clicked()
    {
        *action = Some(FooterEvent::Delete);
    }

    match active_tab {
        DataLibraryTab::Spectrum => {
            Checkbox::new(Bind::bound(&mut options.load_instrument))
                .label("Load Instrument")
                .show(ui);
            Checkbox::new(Bind::bound(&mut options.load_rois))
                .label("Load ROIs")
                .show(ui);
        }
        DataLibraryTab::Spectrogram => {
            Checkbox::new(Bind::bound(&mut options.export_spectrum_data))
                .label("Export Spectrum Data")
                .show(ui);
        }
        DataLibraryTab::Roi
        | DataLibraryTab::UniqueInstruments
        | DataLibraryTab::GenericInstruments => {}
    }
}

fn render_footer_primary_button(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    sel_count: usize,
    action: &mut Option<FooterEvent>,
) {
    match active_tab {
        DataLibraryTab::Spectrum => {
            if Button::new("Load")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadSpectrum);
            }
        }
        DataLibraryTab::Spectrogram => {
            if Button::new("Load")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadSpectrogram);
            }
        }
        DataLibraryTab::Roi => {
            if Button::new("Load to Spectrum")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadRoiToSpectrum);
            }
            if Button::new("Load to Spectrogram")
                .variant(Variant::SECONDARY)
                .enabled(sel_count > 0)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::LoadRoiToSpectrogram);
            }
        }
        DataLibraryTab::UniqueInstruments => {
            if Button::new("New")
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::NewInstrument(true));
            }
        }
        DataLibraryTab::GenericInstruments => {
            if Button::new("New")
                .variant(Variant::PRIMARY)
                .show(ui)
                .clicked()
            {
                *action = Some(FooterEvent::NewInstrument(false));
            }
        }
    }
}

pub(super) fn render_footer_right_ui(
    ui: &mut egui::Ui,
    active_tab: DataLibraryTab,
    sel_count: usize,
    allow_close: bool,
    action: &mut Option<FooterEvent>,
) {
    if Button::new("Edit")
        .variant(Variant::SECONDARY)
        .enabled(sel_count == 1)
        .show(ui)
        .clicked()
    {
        *action = Some(FooterEvent::Edit);
    }

    let export_menu_id = ui.scope_id().with("data_library_export_menu_open");
    let mut export_open = if sel_count == 0 {
        false
    } else {
        ui.data_mut(|data| data.get_temp::<bool>(export_menu_id).unwrap_or(false))
    };
    let export_anchor = Button::new("Export")
        .variant(Variant::SECONDARY)
        .enabled(sel_count > 0)
        .show(ui);
    if export_anchor.clicked() {
        export_open = !export_open;
    }
    if export_open {
        let mut ran = false;
        craft_ui_widgets::popover::Popover::new("Export", Bind::bound(&mut export_open))
            .opened_by(&export_anchor.response)
            .show(ui, |ui, _| {
                craft_ui_widgets::menu::Menu::inline("Export").show(ui, |ui, _| {
                    render_export_menu_items(ui, active_tab, action, &mut ran);
                });
            });
        if ran {
            export_open = false;
        }
    }
    ui.data_mut(|data| data.insert_temp(export_menu_id, export_open));

    render_footer_primary_button(ui, active_tab, sel_count, action);

    if allow_close
        && Button::new("Close")
            .variant(Variant::SECONDARY)
            .show(ui)
            .clicked()
    {
        *action = Some(FooterEvent::Close);
    }
}
