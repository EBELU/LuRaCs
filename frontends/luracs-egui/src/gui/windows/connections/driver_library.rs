use eframe::egui;

use super::show_connection_viewport;

// ---------------------------------------------------------------------------
// DriverLibraryDialog (port of luracs/gui/dialogs/driver_library_dialog.py)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct DriverLibraryDialog {
    pub open: bool,
    pub(super) drivers: Vec<std::path::PathBuf>,
    pub(super) selected: Option<usize>,
    pub(super) last_dir: Option<std::path::PathBuf>,
}

impl DriverLibraryDialog {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            open: false,
            drivers: Vec::new(),
            selected: None,
            last_dir: None,
        }
    }
    pub fn open(&mut self) {
        self.open = true;
        self.selected = None;
        self.last_dir = None;
    }
    pub fn render(&mut self, ui: &egui::Ui, drivers_dir: &std::path::Path) {
        if !self.open {
            return;
        }
        if self.last_dir.as_deref() != Some(drivers_dir) {
            self.reload(drivers_dir);
        }

        let (delete_selected, close_requested) = show_connection_viewport(
            ui,
            "driver_library_dialog",
            "Driver Library",
            [400.0, 300.0],
            true,
            |ui| self.render_contents(ui),
        );

        if delete_selected
            && let Some(idx) = self.selected.take()
            && let Some(path) = self.drivers.get(idx).cloned()
        {
            if path.is_file() {
                drop(std::fs::remove_file(&path));
            }
            self.reload(drivers_dir);
        }
        if close_requested {
            self.open = false;
        }
    }
    pub fn render_contents(&mut self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut delete_selected = false;
        let mut close_requested = false;

        egui::ScrollArea::vertical()
            .max_height(ui.available_height() - 36.0)
            .show(ui, |ui| {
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

        ui.separator();
        ui.horizontal(|ui| {
            let has_sel = self.selected.is_some();
            if ui
                .add_enabled(has_sel, egui::Button::new("Delete Selected"))
                .clicked()
            {
                delete_selected = true;
            }
            if ui.button("Close").clicked() {
                close_requested = true;
            }
        });

        (delete_selected, close_requested)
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

