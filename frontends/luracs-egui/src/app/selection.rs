//! Active spectrum, spectrogram, ROI, and panel-focus selection synchronization.

use luracs_core::AppCore;
use luracs_core::settings::SharedSettingsExt as _;

use super::Gui;
use crate::gui::workbench::{PanelId, SelectionContext};

pub(super) struct SelectionSyncState {
    pub(super) focused_panel: Option<PanelId>,
    pub(super) selected_roi: Option<String>,
    pub(super) selected_spectrogram: Option<String>,
    pub(super) spectrum_tab: Option<String>,
    pub(super) tabbed_spectrum_view: bool,
}

impl Gui {
    fn active_spectrogram_name(&self, core: &AppCore) -> Option<String> {
        let sg = core.spectrogram_manager();
        if let Some(name) = &self.spectrogram_screen.selected_spectrogram
            && (sg.spectrogram_registry.contains(name) || self.spectrogram_data.contains_key(name))
        {
            return Some(name.clone());
        }
        let mut names: Vec<&String> = sg.spectrogram_registry.iter().collect();
        names.sort();
        names.first().copied().cloned()
    }

    fn active_spectrum_name(&self, core: &AppCore) -> Option<String> {
        let sm = core.spectrum_manager();
        if let Some(owner) = self.spectrum_screen.current_owner()
            && sm.spectrum_registry.contains_key(owner)
        {
            return Some(owner.to_owned());
        }
        let mut names: Vec<&String> = sm.spectrum_registry.keys().collect();
        names.sort();
        names.first().copied().cloned()
    }

    pub(super) fn default_spectrum_selection(&self, core: &AppCore) -> SelectionContext {
        let sm = core.spectrum_manager();
        match sm.spectrum_registry.len() {
            0 => SelectionContext::None,
            1 => sm
                .spectrum_registry
                .keys()
                .next()
                .cloned()
                .map_or(SelectionContext::None, SelectionContext::Spectrum),
            _ => {
                if core.settings.read_settings().plotting.tabbed_spectrum_view {
                    self.active_spectrum_name(core)
                        .map_or(SelectionContext::None, SelectionContext::Spectrum)
                } else {
                    SelectionContext::CombinedSpectra
                }
            }
        }
    }

    fn resolve_roi_spectrum(&self, core: &AppCore, tag: &str) -> Option<String> {
        let sm = core.spectrum_manager();
        if let Some(owner) = core
            .roi_manager()
            .get_roi(tag)
            .and_then(|roi| roi.owner_spectrum.as_deref())
            && sm.spectrum_registry.contains_key(owner)
        {
            return Some(owner.to_owned());
        }
        if let Some(owner) = self.spectrum_screen.current_owner()
            && sm.spectrum_registry.contains_key(owner)
        {
            return Some(owner.to_owned());
        }
        let mut names: Vec<&String> = sm.spectrum_registry.keys().collect();
        names.sort();
        names
            .iter()
            .find(|name| {
                sm.spectrum_registry
                    .get(**name)
                    .is_some_and(|spec| spec.rois.contains_key(tag))
            })
            .or_else(|| names.first())
            .map(|name| (*name).clone())
    }

    fn sync_panel_focus_selection(&mut self, core: &AppCore, tabbed: bool) {
        if tabbed != self.selection_sync.tabbed_spectrum_view {
            self.selection_sync.tabbed_spectrum_view = tabbed;
            if matches!(
                self.workbench.selection,
                SelectionContext::Spectrum(_) | SelectionContext::CombinedSpectra
            ) {
                self.workbench.selection = self.default_spectrum_selection(core);
            }
        }

        let focused = self.workbench.focused_tab();
        if focused != self.selection_sync.focused_panel {
            self.selection_sync.focused_panel = focused;
            if focused == Some(PanelId::Spectrum)
                && !matches!(self.workbench.selection, SelectionContext::Roi { .. })
            {
                let next = self.default_spectrum_selection(core);
                if next != SelectionContext::None {
                    self.workbench.selection = next;
                }
            } else if focused == Some(PanelId::Spectrogram)
                && let Some(name) = self.active_spectrogram_name(core)
            {
                self.workbench.selection = SelectionContext::Spectrogram(name);
            } else if focused == Some(PanelId::Map) {
                self.workbench.selection = SelectionContext::Map;
            }
        }

        if self.spectrum_screen.current_tab != self.selection_sync.spectrum_tab {
            self.selection_sync.spectrum_tab = self.spectrum_screen.current_tab.clone();
            if tabbed
                && (matches!(self.workbench.selection, SelectionContext::Spectrum(_))
                    || (focused == Some(PanelId::Spectrum)
                        && !matches!(self.workbench.selection, SelectionContext::Roi { .. })))
                && let Some(name) = &self.spectrum_screen.current_tab
            {
                self.workbench.selection = SelectionContext::Spectrum(name.clone());
            }
        }

        if self.spectrogram_screen.selected_spectrogram != self.selection_sync.selected_spectrogram
        {
            self.selection_sync.selected_spectrogram =
                self.spectrogram_screen.selected_spectrogram.clone();
            if (focused == Some(PanelId::Spectrogram)
                || matches!(self.workbench.selection, SelectionContext::Spectrogram(_)))
                && let Some(name) = &self.spectrogram_screen.selected_spectrogram
            {
                self.workbench.selection = SelectionContext::Spectrogram(name.clone());
            }
        }
    }

    fn sync_roi_selection(&mut self, core: &AppCore) {
        let current_roi = core
            .roi_manager()
            .selected_roi()
            .filter(|tag| core.roi_manager().get_roi(tag).is_some())
            .map(str::to_owned);
        let roi_deleted = self
            .selection_sync
            .selected_roi
            .as_deref()
            .is_some_and(|tag| core.roi_manager().get_roi(tag).is_none());

        if current_roi != self.selection_sync.selected_roi || roi_deleted {
            self.selection_sync.selected_roi.clone_from(&current_roi);
            if let Some(tag) = current_roi {
                let already_selected = matches!(
                    &self.workbench.selection,
                    SelectionContext::Roi { roi_tag, .. } if roi_tag == &tag
                );
                if !already_selected && let Some(spectrum) = self.resolve_roi_spectrum(core, &tag) {
                    self.workbench.selection = SelectionContext::Roi {
                        spectrum,
                        roi_tag: tag,
                    };
                }
            } else if matches!(self.workbench.selection, SelectionContext::Roi { .. }) {
                self.workbench.selection = self.default_spectrum_selection(core);
            }
        }
    }

    pub(super) fn sync_selection_context(&mut self, core: &AppCore) {
        self.sync_roi_selection(core);
        let tabbed = core.settings.read_settings().plotting.tabbed_spectrum_view;
        self.sync_panel_focus_selection(core, tabbed);
        let active_detector = match &self.workbench.selection {
            SelectionContext::Detector(name) => Some(name.as_str()),
            SelectionContext::None
            | SelectionContext::Spectrum(_)
            | SelectionContext::CombinedSpectra
            | SelectionContext::Roi { .. }
            | SelectionContext::Spectrogram(_)
            | SelectionContext::Map => None,
        };
        self.devices_tab.set_selected_device(active_detector);
    }
}
