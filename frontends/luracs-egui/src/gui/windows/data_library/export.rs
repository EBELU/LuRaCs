//! Asynchronous file-dialog export helpers (XML, CSV, XLSX, and SQLite DB)
//! for [`DataLibraryWindow`].

use std::path::{Path, PathBuf};

use eframe::egui;

use luracs_io::{DbParser, DbWriter, XmlParser, csv_export, xlsx_export};

use super::{DataLibraryWindow, PendingExport};

fn run_copy_export(selected: &[PathBuf], ext: &str, dest: &Path) -> (String, bool) {
    if selected.len() == 1 {
        let dest = dest.with_extension(ext);
        match std::fs::copy(&selected[0], &dest) {
            Ok(_) => {
                tracing::info!(src = %selected[0].display(), dst = %dest.display(), "Exported library file");
                (format!("Exported to {}", dest.display()), false)
            }
            Err(e) => {
                tracing::error!(src = %selected[0].display(), dst = %dest.display(), error = %e, "Library file copy export failed");
                (format!("Export failed: {e}"), true)
            }
        }
    } else {
        let mut count = 0;
        for src in selected {
            if let Some(fname) = src.file_name()
                && std::fs::copy(src, dest.join(fname)).is_ok()
            {
                count += 1;
            }
        }
        (
            format!("Exported {count} items to {}", dest.display()),
            false,
        )
    }
}

fn run_spectrogram_xlsx_export(
    selected: &[PathBuf],
    export_spectrum_data: bool,
    dest: &Path,
) -> (String, bool) {
    if selected.len() == 1 {
        let dest = dest.with_extension("xlsx");
        match DbParser::open(&selected[0]) {
            Ok(parser) => match DbWriter::export_full_xlsx(&parser, &dest, export_spectrum_data) {
                Ok(()) => (format!("Exported to {}", dest.display()), false),
                Err(e) => {
                    tracing::error!(path = %dest.display(), error = %e, "Spectrogram XLSX export failed");
                    (format!("Export failed: {e}"), true)
                }
            },
            Err(e) => {
                tracing::error!(path = %selected[0].display(), error = %e, "Failed to open spectrogram DB for export");
                (format!("Failed to read DB: {e}"), true)
            }
        }
    } else {
        let mut count = 0;
        for src in selected {
            if let Ok(parser) = DbParser::open(src) {
                let stem = src.file_stem().unwrap_or_default();
                let out = dest.join(stem).with_extension("xlsx");
                if DbWriter::export_full_xlsx(&parser, out, export_spectrum_data).is_ok() {
                    count += 1;
                }
            }
        }
        (
            format!("Exported {count} XLSX files to {}", dest.display()),
            false,
        )
    }
}

fn run_spectrum_export<E: std::fmt::Display>(
    selected: &[PathBuf],
    ext: &str,
    dest: &Path,
    exporter: impl Fn(&luracs_domain::Spectrum, &Path) -> Result<(), E>,
) -> (String, bool) {
    if selected.len() == 1 {
        let dest = dest.with_extension(ext);
        match XmlParser::open(&selected[0], false) {
            Ok(parser) => parser.get_spectrum().map_or_else(
                || ("File contains no foreground spectrum".into(), true),
                |spec| match exporter(&spec, &dest) {
                    Ok(()) => (format!("Exported to {}", dest.display()), false),
                    Err(e) => {
                        tracing::error!(path = %dest.display(), error = %e, "Spectrum export failed");
                        (format!("Export failed: {e}"), true)
                    }
                },
            ),
            Err(e) => {
                tracing::error!(path = %selected[0].display(), error = %e, "Failed to read spectrum XML for export");
                (format!("Failed to read XML: {e}"), true)
            }
        }
    } else {
        let mut count = 0;
        for src in selected {
            if let Ok(parser) = XmlParser::open(src, false)
                && let Some(spec) = parser.get_spectrum()
            {
                let stem = src.file_stem().unwrap_or_default();
                let out = dest.join(stem).with_extension(ext);
                if exporter(&spec, &out).is_ok() {
                    count += 1;
                }
            }
        }
        (
            format!(
                "Exported {count} {} files to {}",
                ext.to_ascii_uppercase(),
                dest.display()
            ),
            false,
        )
    }
}

impl DataLibraryWindow {
    /// Polls the background export file-dialog slot and runs the pending export
    /// once a destination path or directory has been chosen.
    pub fn poll_export(&mut self) {
        let Some(Some(dest)) = self.export_slot.take_ready() else {
            return;
        };
        let Some(pending) = self.pending_export.take() else {
            return;
        };

        self.status_message = Some(match pending {
            PendingExport::Copy { selected, ext } => run_copy_export(&selected, &ext, &dest),
            PendingExport::CsvSpectrum { selected } => {
                run_spectrum_export(&selected, "csv", &dest, |s, p| csv_export::spectrum(s, p))
            }
            PendingExport::XlsxSpectrum { selected } => {
                run_spectrum_export(&selected, "xlsx", &dest, |s, p| xlsx_export::spectrum(s, p))
            }
            PendingExport::XlsxSpectrogram {
                selected,
                export_spectrum_data,
            } => run_spectrogram_xlsx_export(&selected, export_spectrum_data, &dest),
        });
    }

    pub(super) fn spawn_export_dialog(
        &mut self,
        ctx: &egui::Context,
        selected: &[PathBuf],
        ext: &str,
        filter_label: &str,
        use_file_name: bool,
        pending: PendingExport,
    ) {
        if selected.is_empty() {
            return;
        }
        self.pending_export = Some(pending);
        if selected.len() == 1 {
            let src = &selected[0];
            let default_name = if use_file_name {
                src.file_name().unwrap_or_default()
            } else {
                src.file_stem().unwrap_or_default()
            }
            .to_string_lossy()
            .to_string();
            let dlg = rfd::FileDialog::new()
                .set_file_name(&default_name)
                .add_filter(filter_label, &[ext]);
            self.export_slot.spawn(ctx, move || dlg.save_file());
        } else {
            let dlg = rfd::FileDialog::new().set_title("Select Destination Folder");
            self.export_slot.spawn(ctx, move || dlg.pick_folder());
        }
    }

    pub(super) fn start_export_csv_spectrum(&mut self, ctx: &egui::Context, selected: &[PathBuf]) {
        self.spawn_export_dialog(
            ctx,
            selected,
            "csv",
            "CSV (*.csv)",
            false,
            PendingExport::CsvSpectrum {
                selected: selected.to_vec(),
            },
        );
    }

    pub(super) fn start_export_same(
        &mut self,
        ctx: &egui::Context,
        selected: &[PathBuf],
        ext: &str,
        filter_label: &str,
    ) {
        self.spawn_export_dialog(
            ctx,
            selected,
            ext,
            filter_label,
            true,
            PendingExport::Copy {
                selected: selected.to_vec(),
                ext: ext.to_string(),
            },
        );
    }

    pub(super) fn start_export_xlsx_spectrogram(
        &mut self,
        ctx: &egui::Context,
        selected: &[PathBuf],
    ) {
        self.spawn_export_dialog(
            ctx,
            selected,
            "xlsx",
            "Excel Workbook (*.xlsx)",
            false,
            PendingExport::XlsxSpectrogram {
                selected: selected.to_vec(),
                export_spectrum_data: self.export_spectrum_data,
            },
        );
    }

    pub(super) fn start_export_xlsx_spectrum(&mut self, ctx: &egui::Context, selected: &[PathBuf]) {
        self.spawn_export_dialog(
            ctx,
            selected,
            "xlsx",
            "Excel Workbook (*.xlsx)",
            false,
            PendingExport::XlsxSpectrum {
                selected: selected.to_vec(),
            },
        );
    }
}
