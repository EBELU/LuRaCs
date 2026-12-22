//! Dialog for listing and deleting installed third-party detector drivers.

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;

use luracs_egui_kit::chrome::{ModalOutcome, ModalShell};

/// Dialog state for inspecting and removing installed third-party driver files.
#[derive(Debug, Default)]
pub struct DriverLibraryDialog {
    pub(super) drivers: Vec<std::path::PathBuf>,
    error_message: Option<String>,
    pub(super) last_dir: Option<std::path::PathBuf>,
    pending_delete: Option<std::path::PathBuf>,
    pub(super) selected: Option<usize>,
}

impl DriverLibraryDialog {
    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub const fn can_delete(&self) -> bool {
        self.selected.is_some() && !self.has_open_modal()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn clear_pending_delete(&mut self) {
        self.pending_delete = None;
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn ensure_loaded(&mut self, drivers_dir: &std::path::Path) {
        if self.last_dir.as_deref() != Some(drivers_dir) {
            self.reload(drivers_dir);
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Returns `true` while the driver deletion confirmation modal is open.
    #[must_use]
    pub const fn has_open_modal(&self) -> bool {
        self.pending_delete.is_some()
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn invalidate_cache(&mut self) {
        self.last_dir = None;
    }

    /// Creates a new empty driver library dialog.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            drivers: Vec::new(),
            selected: None,
            last_dir: None,
            pending_delete: None,
            error_message: None,
        }
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn prepare_for_open(&mut self) {
        self.selected = None;
        self.last_dir = None;
        self.pending_delete = None;
        self.error_message = None;
    }

    pub(super) fn reload(&mut self, dir: &std::path::Path) {
        self.drivers.clear();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    self.drivers.push(path);
                }
            }
        }
        self.drivers.sort();
        self.last_dir = Some(dir.to_path_buf());
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_body_list(&mut self, ui: &mut egui::Ui) {
        let modal_open = self.has_open_modal();
        ui.add_enabled_ui(!modal_open, |ui| {
            if self.drivers.is_empty() {
                ui.weak("No third-party drivers installed.");
            } else {
                for (idx, path) in self.drivers.iter().enumerate() {
                    let name = path
                        .file_name()
                        .and_then(|os_str| os_str.to_str())
                        .unwrap_or("<unknown>");
                    if Button::new(name.to_owned())
                        .variant(if self.selected == Some(idx) {
                            Variant::look(Emphasis::Soft, Tone::Accent)
                        } else {
                            Variant::GHOST
                        })
                        .show(ui)
                        .clicked()
                    {
                        self.selected = Some(idx);
                    }
                }
            }
        });
    }

    /// Internal workbench helper exposed across frontend crates.
    pub fn render_confirm_modal(&mut self, ui: &mut egui::Ui, drivers_dir: &std::path::Path) {
        let Some(path) = self.pending_delete.clone() else {
            return;
        };
        let name = path
            .file_name()
            .and_then(|os_str| os_str.to_str())
            .unwrap_or("<unknown>");
        let modal_outcome = ModalShell::new("driver_library_confirm_delete", "Delete Driver")
            .destructive(true)
            .primary_label("Delete")
            .cancel_label(Some("Cancel"))
            .show(ui, |ui| {
                ui.add(egui::Label::new(format!("Permanently delete driver \"{name}\"?")).wrap());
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

    /// Internal workbench helper exposed across frontend crates.
    pub fn request_delete_selected(&mut self) {
        if let Some(path) = self.selected.and_then(|idx| self.drivers.get(idx)).cloned() {
            self.pending_delete = Some(path);
        }
    }
}
