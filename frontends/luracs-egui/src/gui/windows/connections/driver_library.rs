use eframe::egui;

use crate::gui::chrome::{ModalOutcome, ModalShell, StatusMessage, ViewportShell, WindowPolicy};

// ---------------------------------------------------------------------------
// DriverLibraryDialog (port of luracs/gui/dialogs/driver_library_dialog.py)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct DriverLibraryDialog {
    pub open: bool,
    pub(super) drivers: Vec<std::path::PathBuf>,
    pub(super) selected: Option<usize>,
    pub(super) last_dir: Option<std::path::PathBuf>,
    pending_delete: Option<std::path::PathBuf>,
    error_message: Option<String>,
}

impl DriverLibraryDialog {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            open: false,
            drivers: Vec::new(),
            selected: None,
            last_dir: None,
            pending_delete: None,
            error_message: None,
        }
    }
    pub fn open(&mut self) {
        self.open = true;
        self.prepare_for_open();
    }

    pub(crate) fn prepare_for_open(&mut self) {
        self.selected = None;
        self.last_dir = None;
        self.pending_delete = None;
        self.error_message = None;
    }

    #[must_use]
    pub const fn has_open_modal(&self) -> bool {
        self.pending_delete.is_some()
    }

    pub(crate) fn clear_pending_delete(&mut self) {
        self.pending_delete = None;
    }

    pub(crate) fn invalidate_cache(&mut self) {
        self.last_dir = None;
    }

    pub(crate) fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub(crate) const fn can_delete(&self) -> bool {
        self.selected.is_some() && !self.has_open_modal()
    }

    pub(crate) fn ensure_loaded(&mut self, drivers_dir: &std::path::Path) {
        if self.last_dir.as_deref() != Some(drivers_dir) {
            self.reload(drivers_dir);
        }
    }

    pub(crate) fn request_delete_selected(&mut self) {
        if let Some(path) = self.selected.and_then(|i| self.drivers.get(i)).cloned() {
            self.pending_delete = Some(path);
        }
    }

    pub(crate) fn render_body_list(&mut self, ui: &mut egui::Ui) {
        let modal_open = self.has_open_modal();
        ui.add_enabled_ui(!modal_open, |ui| {
            if self.drivers.is_empty() {
                ui.label("No third-party drivers installed.");
            } else {
                for (idx, path) in self.drivers.iter().enumerate() {
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("<unknown>");
                    if ui
                        .selectable_label(self.selected == Some(idx), name)
                        .clicked()
                    {
                        self.selected = Some(idx);
                    }
                }
            }
        });
    }

    pub(crate) fn render_confirm_modal(
        &mut self,
        ui: &egui::Ui,
        drivers_dir: &std::path::Path,
    ) {
        let Some(path) = self.pending_delete.clone() else {
            return;
        };
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unknown>");
        let modal_outcome = ModalShell::new("driver_library_confirm_delete", "Delete Driver")
            .destructive(true)
            .primary_label("Delete")
            .cancel_label(Some("Cancel"))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(format!("Permanently delete driver \"{name}\"?")).wrap(),
                );
            });
        match modal_outcome {
            ModalOutcome::Confirmed => {
                self.pending_delete = None;
                self.selected = None;
                if path.is_file() {
                    if let Err(err) = std::fs::remove_file(&path) {
                        self.error_message = Some(format!("Failed to delete driver: {err}"));
                    } else {
                        self.error_message = None;
                    }
                }
                self.reload(drivers_dir);
            }
            ModalOutcome::Cancelled => {
                self.pending_delete = None;
            }
            ModalOutcome::None => {}
        }
    }

    pub fn render(&mut self, ui: &egui::Ui, drivers_dir: &std::path::Path) {
        if !self.open {
            return;
        }
        self.ensure_loaded(drivers_dir);

        let mut delete_requested = false;
        let mut close_requested = false;

        let modal_open = self.has_open_modal();
        let can_delete = self.can_delete();
        let error_text = self.error_message.clone();
        let outcome = ViewportShell::new(
            "driver_library_dialog",
            "Driver Library",
            WindowPolicy::Fixed {
                base_size: [400.0, 280.0],
            },
        )
        .modal_open(modal_open)
        .status(error_text.as_deref().map(StatusMessage::error))
        .show(
            ui,
            |ui| {
                self.render_body_list(ui);
                self.render_confirm_modal(ui, drivers_dir);
            },
            |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    if ui
                        .add_enabled(can_delete, egui::Button::new("Delete Selected"))
                        .clicked()
                    {
                        delete_requested = true;
                    }
                });
            },
            |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    if ui.button("Close").clicked() {
                        close_requested = true;
                    }
                });
            },
        );

        if delete_requested {
            self.request_delete_selected();
        }
        if close_requested || outcome.close_requested {
            self.pending_delete = None;
            self.open = false;
        }
    }
    pub(super) fn reload(&mut self, dir: &std::path::Path) {
        self.drivers.clear();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    self.drivers.push(p);
                }
            }
        }
        self.drivers.sort();
        self.last_dir = Some(dir.to_path_buf());
    }
}
