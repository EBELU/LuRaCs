//! Backend [`AppEvent`] dispatch into [`Gui`] state.

use std::sync::Arc;

use luracs_clients::DeviceState;
use luracs_core::settings::SharedSettingsExt as _;
use luracs_core::{
    AppCore, AppEvent, IoManagerEvent, RoiManagerEvent, RunManagerEvent, SpectrogramManagerEvent,
    SpectrumManagerEvent,
};

use super::{Gui, ToastTone, infer_status_toast_tone};
use crate::gui::workbench::SelectionContext;

impl Gui {
    pub(super) fn apply_core_events(&mut self, core: &AppCore, frame_events: &[AppEvent]) {
        for ev in frame_events {
            if let AppEvent::Spectrum(spec_ev) = ev {
                self.apply_spectrum_event(core, spec_ev);
            } else if let AppEvent::Roi(RoiManagerEvent::Created { tag }) = ev {
                self.spectrum_screen.on_roi_created(
                    tag,
                    core.spectrum_manager(),
                    core.roi_manager(),
                );
            } else if let AppEvent::Spectrogram(sp_ev) = ev {
                self.apply_spectrogram_event(sp_ev.as_ref());
            } else if let AppEvent::Run(run_ev) = ev {
                self.apply_run_event(core, run_ev);
            } else if let AppEvent::Io(IoManagerEvent::Error { title, message }) = ev {
                self.push_info_modal(title, message);
            } else if let AppEvent::Io(IoManagerEvent::StatusMessage(msg)) = ev {
                self.toast_with_tone(infer_status_toast_tone(msg), msg.clone());
            }
        }
    }

    fn apply_device_state_update(&mut self, name: &str, state: DeviceState) {
        self.devices_tab.on_state_updated(name, state);
        if matches!(
            state,
            DeviceState::Stopping
                | DeviceState::Stopped
                | DeviceState::ConnectionLost
                | DeviceState::ConnectionFailed
                | DeviceState::Error
        ) {
            self.acquiring_devices.remove(name);
        }
        match state {
            DeviceState::ConnectionLost => {
                self.toast_with_tone(
                    ToastTone::Error,
                    format!("Connection lost for detector {name}"),
                );
            }
            DeviceState::ConnectionFailed => {
                self.toast_with_tone(
                    ToastTone::Error,
                    format!("Connection failed for detector {name}"),
                );
            }
            DeviceState::Error => {
                self.toast_with_tone(
                    ToastTone::Error,
                    format!("Detector {name} entered error state"),
                );
            }
            DeviceState::Uninitialized
            | DeviceState::Connecting
            | DeviceState::Connected
            | DeviceState::Stopping
            | DeviceState::Stopped => {}
        }
    }

    fn apply_run_event(&mut self, core: &AppCore, run_ev: &RunManagerEvent) {
        if let RunManagerEvent::GpsError { title, message } = run_ev {
            self.push_info_modal(title, message);
        } else if let RunManagerEvent::GpsConnection(connected) = run_ev {
            self.map_screen.on_gps_connection(*connected);
        } else if let RunManagerEvent::GpsUpdated(data)
        | RunManagerEvent::DeviceGpsUpdated { data, .. } = run_ev
        {
            let max_rate = core.settings.read_settings().gps.move_to_current_max_rate_s;
            self.map_screen.on_gps_updated(data, max_rate);
        } else if let RunManagerEvent::DeviceWrapped { name } = run_ev {
            self.devices_tab.on_device_wrapped(name);
        } else if let RunManagerEvent::DeviceStateUpdated { name, state } = run_ev {
            self.apply_device_state_update(name, *state);
        } else if let RunManagerEvent::DeviceError { name, error } = run_ev {
            self.toast_with_tone(ToastTone::Error, format!("{name}: {error}"));
        } else if let RunManagerEvent::DeviceConnected { name } = run_ev {
            self.real_time_values_tab.device_connected(name);
            self.measure_screen.on_device_connected(name);
            self.devices_tab.on_device_connected(name);
        } else if let RunManagerEvent::DeviceRemoved { name } = run_ev {
            self.acquiring_devices.remove(name);
            self.real_time_values_tab.device_removed(name);
            self.measure_screen.on_device_removed(name);
            self.devices_tab.on_device_removed(name);
        } else if let RunManagerEvent::StatusUpdated { name, data } = run_ev {
            self.measure_screen.on_status_updated(name, data);
            self.devices_tab.on_status_updated(name, data);
        } else if let RunManagerEvent::RealTimeUpdated { name, data } = run_ev {
            self.measure_screen.on_realtime_updated(name, data);
        } else if let RunManagerEvent::SpectrumUpdated { name, data } = run_ev {
            let delay = core
                .settings
                .read_settings()
                .scanning
                .spectrum_update_delay_s;
            if let Some((title, message)) =
                self.measure_screen
                    .on_spectrum_updated(name, data, core.spectrum_manager(), delay)
            {
                self.push_info_modal(title, message);
            }
        } else if let RunManagerEvent::RealTimeBuffersUpdated { name, cps, dr } = run_ev {
            self.real_time_values_tab
                .update_buffers(name, cps.clone(), dr.clone());
        }
    }

    fn apply_spectrogram_event(&mut self, sp_ev: &SpectrogramManagerEvent) {
        if let SpectrogramManagerEvent::Started { name } = sp_ev {
            self.spectrogram_screen.selected_spectrogram = Some(name.clone());
            self.map_screen.on_spectrogram_added(name);
            if matches!(self.workbench.selection, SelectionContext::None) {
                self.workbench.selection = SelectionContext::Spectrogram(name.clone());
            }
        } else if let SpectrogramManagerEvent::Closed { name } = sp_ev {
            self.map_screen.on_spectrogram_closed(name);
            self.spectrogram_roi_tab.on_spectrogram_closed(name);
        } else if let SpectrogramManagerEvent::RoiAdded { roi } = sp_ev {
            self.map_screen.on_roi_added(roi);
        } else if let SpectrogramManagerEvent::RoiUpdated { roi } = sp_ev {
            self.map_screen.on_roi_updated(roi);
        } else if let SpectrogramManagerEvent::RoiRemoved { roi } = sp_ev {
            self.map_screen.on_roi_removed(&roi.tag);
            self.spectrogram_roi_tab.on_roi_removed(&roi.tag);
        } else if let SpectrogramManagerEvent::RoiCountsUpdated {
            logger_name,
            counts,
        } = sp_ev
        {
            self.spectrogram_roi_tab
                .on_counts_updated(logger_name, counts);
        } else if let SpectrogramManagerEvent::MapBufferUpdated {
            logger_name,
            buffer,
        } = sp_ev
        {
            self.map_screen.on_map_buffer_updated(logger_name, buffer);
        } else if let SpectrogramManagerEvent::DataUpdated { name, data } = sp_ev {
            self.spectrogram_data.insert(name.clone(), Arc::clone(data));
        }
    }

    fn apply_spectrum_event(&mut self, core: &AppCore, spec_ev: &SpectrumManagerEvent) {
        if let SpectrumManagerEvent::SpectrumCreated(name) = spec_ev {
            if matches!(
                self.workbench.selection,
                SelectionContext::None
                    | SelectionContext::Spectrum(_)
                    | SelectionContext::CombinedSpectra
            ) {
                let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
                if !tabbed && core.spectrum_manager().spectrum_registry.len() > 1 {
                    self.workbench.selection = SelectionContext::CombinedSpectra;
                } else {
                    self.workbench.selection = SelectionContext::Spectrum(name.clone());
                }
            }
        } else if let SpectrumManagerEvent::SpectrumRemoved(name) = spec_ev {
            if matches!(&self.workbench.selection, SelectionContext::CombinedSpectra)
                || matches!(
                    &self.workbench.selection,
                    SelectionContext::Spectrum(sel) if sel == name
                )
            {
                self.workbench.selection = self.default_spectrum_selection(core);
            }
        } else if let SpectrumManagerEvent::SpectrumRenamed { old_name, new_name } = spec_ev {
            match &mut self.workbench.selection {
                SelectionContext::Spectrum(sel) if sel == old_name => {
                    sel.clone_from(new_name);
                }
                SelectionContext::Roi { spectrum, .. } if spectrum == old_name => {
                    spectrum.clone_from(new_name);
                }
                SelectionContext::None
                | SelectionContext::Spectrum(_)
                | SelectionContext::CombinedSpectra
                | SelectionContext::Roi { .. }
                | SelectionContext::Spectrogram(_)
                | SelectionContext::Map
                | SelectionContext::Detector(_) => {}
            }
        }
    }
}
