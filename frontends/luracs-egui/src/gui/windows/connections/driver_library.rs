//! Third-party detector driver library manager dialog.

use eframe::egui;

use crate::gui::chrome::{ModalOutcome, ModalShell, StatusMessage, ViewportShell, WindowPolicy};

/// Floating viewport listing installed third-party driver files with delete confirmation.
#[derive(Debug, Default)]
pub struct DriverLibraryDialog {
    /// Whether the driver library viewport is currently open.
    pub open: bool,
    pub(super) drivers: Vec<std::path::PathBuf>,
    pub(super) selected: Option<usize>,
    pub(super) last_dir: Option<std::path::PathBuf>,
    pending_delete: Option<std::path::PathBuf>,
    error_message: Option<String>,
}

impl DriverLibraryDialog {
    /// Creates a closed [`DriverLibraryDialog`] with empty driver state.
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

    /// Opens the viewport and clears cached selection and directory state to force a reload.
    pub fn open(&mut self) {
        self.open = true;
        self.selected = None;
        self.last_dir = None;
        self.pending_delete = None;
        self.error_message = None;
    }

    /// Renders the driver library viewport for `drivers_dir`; no-ops when [`Self::open`] is `false`.
    pub fn render(&mut self, ui: &egui::Ui, drivers_dir: &std::path::Path) {
        if !self.open {
            return;
        }
        if self.last_dir.as_deref() != Some(drivers_dir) {
            self.reload(drivers_dir);
        }

        let mut confirmed_delete: Option<std::path::PathBuf> = None;
        let mut delete_requested = false;
        let mut close_requested = false;

        let modal_open = self.pending_delete.is_some();
        let can_delete = self.selected.is_some() && !modal_open;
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

                if let Some(path) = self.pending_delete.clone() {
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("<unknown>");
                    let modal_outcome =
                        ModalShell::new("driver_library_confirm_delete", "Delete Driver")
                            .destructive(true)
                            .primary_label("Delete")
                            .cancel_label(Some("Cancel"))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(format!(
                                        "Permanently delete driver \"{name}\"?"
                                    ))
                                    .wrap(),
                                );
                            });
                    match modal_outcome {
                        ModalOutcome::Confirmed => {
                            self.pending_delete = None;
                            self.selected = None;
                            confirmed_delete = Some(path);
                        }
                        ModalOutcome::Cancelled => {
                            self.pending_delete = None;
                        }
                        ModalOutcome::None => {}
                    }
                }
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

        if delete_requested
            && let Some(path) = self.selected.and_then(|i| self.drivers.get(i)).cloned()
        {
            self.pending_delete = Some(path);
        }

        if let Some(path) = confirmed_delete {
            if path.is_file() {
                if let Err(err) = std::fs::remove_file(&path) {
                    self.error_message = Some(format!("Failed to delete driver: {err}"));
                } else {
                    self.error_message = None;
                }
            }
            self.reload(drivers_dir);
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
