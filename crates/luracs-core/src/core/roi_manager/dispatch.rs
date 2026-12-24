//! [`AppCommand`] and [`AppEvent`] dispatch handlers for [`RoiManager`].

use std::collections::HashMap;

use luracs_domain::Spectrum;

use crate::core::events::{AppCommand, AppEvent, NewRoi, SpectrumManagerEvent};

use super::RoiManager;

impl RoiManager {
    fn handle_cmd_add_and_fit_roi(
        &mut self,
        roi: &NewRoi,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        let tag = self.add_roi(roi.clone());
        self.on_roi_change(spectra, &tag, use_chi2, true);
    }

    fn handle_cmd_add_and_select_roi(
        &mut self,
        roi: &NewRoi,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        let tag = self.add_roi(roi.clone());
        self.select_roi(&tag);
        self.on_roi_change(spectra, &tag, use_chi2, true);
    }

    fn handle_cmd_paste_roi_at(
        &mut self,
        cmd: &AppCommand,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        if let AppCommand::PasteRoiAt {
            center_x,
            owner_spectrum,
            width,
        } = cmd
            && let Some(tag) = self.paste_roi_at(*center_x, owner_spectrum.clone(), *width)
        {
            self.on_roi_change(spectra, &tag, use_chi2, true);
        }
    }

    fn handle_cmd_refit_rois(&mut self, cmd: &AppCommand, spectra: &mut HashMap<String, Spectrum>) {
        if let AppCommand::RefitRois {
            spectrum_name,
            roi_tag,
            use_chi2: cmd_chi2,
        } = cmd
        {
            self.refit_roi(
                spectra,
                spectrum_name.as_deref(),
                roi_tag.as_deref(),
                *cmd_chi2,
            );
        }
    }

    fn handle_cmd_set_roi_bkg_sub(&mut self, on: bool, spectra: &mut HashMap<String, Spectrum>) {
        self.set_bkg_sub(on);
        self.update_roi(spectra, None, None, true);
    }

    fn handle_cmd_set_roi_bound_raw(
        &mut self,
        cmd: &AppCommand,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        if let AppCommand::SetRoiBoundRaw { tag, bounds, refit } = cmd {
            self.set_roi_bound_raw(tag, *bounds);
            if *refit {
                self.on_roi_change(spectra, tag, use_chi2, true);
            }
        }
    }

    fn handle_cmd_set_roi_owner(
        &mut self,
        tag: &str,
        owner: Option<&str>,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        if self.set_owner_spectrum(tag, owner.map(str::to_owned)) {
            self.on_roi_change(spectra, tag, use_chi2, true);
        }
    }

    /// Executes an [`AppCommand`] targeting ROI state.
    pub fn handle_command(
        &mut self,
        cmd: &AppCommand,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        match cmd {
            AppCommand::AddRoi(roi) => drop(self.add_roi(*roi.clone())),
            AppCommand::AddAndSelectRoi(roi) => {
                self.handle_cmd_add_and_select_roi(roi, spectra, use_chi2);
            }
            AppCommand::AddAndFitRoi(roi) => {
                self.handle_cmd_add_and_fit_roi(roi, spectra, use_chi2);
            }
            AppCommand::AddRois(rois) => drop(self.add_rois(rois.iter().cloned())),
            AppCommand::AddAndFitRois(rois) => {
                drop(self.add_and_fit_rois(rois.iter().cloned(), spectra, use_chi2));
            }
            AppCommand::PasteRoiAt { .. } => self.handle_cmd_paste_roi_at(cmd, spectra, use_chi2),
            AppCommand::ClearAllRois => self.clear_all(spectra, use_chi2),
            AppCommand::SelectRoi(Some(tag)) => self.select_roi(tag),
            AppCommand::SelectRoi(None) => self.clear_selection(),
            AppCommand::SetRoiBoundRaw { .. } => {
                self.handle_cmd_set_roi_bound_raw(cmd, spectra, use_chi2);
            }
            AppCommand::RemoveRoi { tag } => self.remove_roi(spectra, tag, true, use_chi2),
            AppCommand::SetRoiBkgSub(on) => self.handle_cmd_set_roi_bkg_sub(*on, spectra),
            AppCommand::LoadRoisToSpectrum(rois) => self.load_rois(rois),
            AppCommand::FitRoi { tag, update_all } => {
                self.on_roi_change(spectra, tag, use_chi2, *update_all);
            }
            AppCommand::SetRoiOwner { tag, owner } => {
                self.handle_cmd_set_roi_owner(tag, owner.as_deref(), spectra, use_chi2);
            }
            AppCommand::SetRoiEmission { tag, emission } => {
                self.set_roi_emission(spectra, tag, emission.clone(), use_chi2);
            }
            AppCommand::RefitRois { .. } => self.handle_cmd_refit_rois(cmd, spectra),
            AppCommand::SetRoiCps(cps) => self.set_cps(*cps),
            AppCommand::CreateSpectrum { .. }
            | AppCommand::RemoveSpectrum { .. }
            | AppCommand::UpdateForeground { .. }
            | AppCommand::AddSpectrogram { .. }
            | AppCommand::CloseSpectrogram { .. }
            | AppCommand::ResizeSpectrogramDeque(_)
            | AppCommand::SetSpectrogramPaused { .. }
            | AppCommand::AddSpectrogramRoi { .. }
            | AppCommand::RemoveSpectrogramRoi { .. }
            | AppCommand::ClearSpectrogramRois
            | AppCommand::SetSpectrogramRoiEditMode(_)
            | AppCommand::UpdateSpectrogramRoiBounds { .. }
            | AppCommand::UpdateSpectrogramRoiAlias { .. }
            | AppCommand::StartAcquisitionAll
            | AppCommand::StopAcquisitionAll
            | AppCommand::ResetAllSpectra
            | AppCommand::DisconnectAllDevices
            | AppCommand::CalibrateSpectrum { .. }
            | AppCommand::ImportSpectrumBundle(_)
            | AppCommand::SetTheme { .. }
            | AppCommand::SetSpectrumVisibility { .. }
            | AppCommand::SetSpectrumColor { .. }
            | AppCommand::ClearSpectrumBackground { .. }
            | AppCommand::RenameSpectrum { .. }
            | AppCommand::SetSpectrumRemark { .. }
            | AppCommand::SetSpectrumBackgroundFromLoaded { .. }
            | AppCommand::ImportSpectrumBackgroundFile { .. }
            | AppCommand::SetSpectrumInstrumentFromLibrary { .. }
            | AppCommand::DisconnectDevice { .. }
            | AppCommand::TrackSelectedNuclide { .. }
            | AppCommand::SetInstrumentCalibration { .. }
            | AppCommand::SetInstrumentResolution { .. }
            | AppCommand::SetInstrumentEfficiency { .. }
            | AppCommand::CreateDeconvolvedSpectrum { .. }
            | AppCommand::RunFileIndex
            | AppCommand::LoadLibrarySpectrum { .. }
            | AppCommand::LoadLibrarySpectrogram { .. }
            | AppCommand::LoadRoisToSpectrogram(_)
            | AppCommand::DeleteLibraryFile { .. }
            | AppCommand::UpdateLibrarySpectrum { .. }
            | AppCommand::RenameLibrarySpectrogram { .. }
            | AppCommand::UpdateLibraryRois { .. }
            | AppCommand::SaveLibraryInstrument { .. }
            | AppCommand::SetTabbedSpectrumView(_)
            | AppCommand::ConnectDevice { .. }
            | AppCommand::AddMockDevice
            | AppCommand::RetryBluetooth { .. }
            | AppCommand::ConnectSerialGps { .. }
            | AppCommand::ConnectMockGps
            | AppCommand::DisconnectGps
            | AppCommand::PushExternalGpsData(_)
            | AppCommand::StartSpectrogram { .. }
            | AppCommand::ExportDataLibrary { .. }
            | AppCommand::ImportDataLibrary { .. }
            | AppCommand::ImportDriverFiles { .. }
            | AppCommand::ImportPaths { .. }
            | AppCommand::UpdateRoiSettings { .. }
            | AppCommand::SendDeviceCommand { .. }
            | AppCommand::SaveSpectrumToLibrary { .. }
            | AppCommand::SaveRoisToLibrary { .. }
            | AppCommand::SetSpectrumBackground { .. }
            | AppCommand::EstimateContinuumBackground { .. }
            | AppCommand::ExportSpectrogramToSpectrum { .. } => {}
        }
    }

    /// Reacts to cross-manager [`AppEvent`]s affecting ROI ownership or fits.
    pub fn handle_event(
        &mut self,
        event: &AppEvent,
        spectra: &mut HashMap<String, Spectrum>,
        use_chi2: bool,
    ) {
        match event {
            AppEvent::Spectrum(SpectrumManagerEvent::SpectrumCreated(name)) => {
                self.refit_roi(spectra, Some(name), None, use_chi2);
            }
            AppEvent::Spectrum(SpectrumManagerEvent::SpectrumUpdated(name)) => {
                if self.async_worker.is_some() {
                    if !self.roi_registry.is_empty()
                        && spectra.get(name).is_some_and(|spec| spec.show_in_plot)
                        && let Some(worker) = self.async_worker.as_mut()
                    {
                        worker.mark_live_spectrum_dirty(name);
                    }
                } else {
                    self.refit_roi(spectra, Some(name), None, use_chi2);
                }
            }
            AppEvent::Spectrum(SpectrumManagerEvent::SpectrumRenamed { old_name, new_name }) => {
                self.rename_owner_spectrum(old_name, new_name);
            }
            AppEvent::Spectrum(SpectrumManagerEvent::PeaksImported(peaks)) => {
                drop(self.add_rois(peaks.iter().cloned()));
            }
            AppEvent::Spectrum(SpectrumManagerEvent::VisibilityChanged(name, _)) => {
                self.update_roi(spectra, Some(name), None, use_chi2);
            }
            AppEvent::Settings(crate::settings::SettingsEvent::SettingChanged(changed))
                if changed.category == crate::settings::Category::Optimizer =>
            {
                self.refit_roi(spectra, None, None, use_chi2);
            }
            AppEvent::Spectrum(
                SpectrumManagerEvent::SpectrumRemoved(_)
                | SpectrumManagerEvent::ColorUpdated(_)
                | SpectrumManagerEvent::BackgroundRemoved(_, _)
                | SpectrumManagerEvent::InstrumentDiscovered(_)
                | SpectrumManagerEvent::NewInstrumentLoaded(_),
            )
            | AppEvent::Settings(_)
            | AppEvent::Run(_)
            | AppEvent::Roi(_)
            | AppEvent::Spectrogram(_)
            | AppEvent::FileIndex(_)
            | AppEvent::Io(_)
            | AppEvent::Theme(_)
            | AppEvent::Instrument(_)
            | AppEvent::Nuclide(_) => {}
        }
    }
}
