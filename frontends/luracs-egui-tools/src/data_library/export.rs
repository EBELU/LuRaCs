//! Asynchronous file-dialog export helpers (XML, CSV, XLSX, and SQLite DB)
//! for [`DataLibraryWindow`].

use std::path::{Path, PathBuf};

use eframe::egui;

use luracs_io::{DbParser, DbWriter, XmlParser, csv_export, xlsx_export};

use super::{DataLibraryWindow, PendingExport};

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
                run_spectrum_export(&selected, "csv", &dest, |spec, path| {
                    csv_export::spectrum(spec, path)
                })
            }
            PendingExport::XlsxSpectrum { selected } => {
                run_spectrum_export(&selected, "xlsx", &dest, |spec, path| {
                    xlsx_export::spectrum(spec, path)
                })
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
        let Some(first) = selected.first() else {
            return;
        };
        self.pending_export = Some(pending);
        if selected.len() == 1 {
            let default_name = if use_file_name {
                first.file_name().unwrap_or_default()
            } else {
                first.file_stem().unwrap_or_default()
            }
            .to_string_lossy()
            .into_owned();
            let dlg = luracs_egui_kit::FileDialog::save()
                .file_name(default_name)
                .filter(filter_label, &[ext]);
            self.export_slot.save_file(ctx, dlg);
        } else {
            let dlg = luracs_egui_kit::FileDialog::folder().title("Select Destination Folder");
            self.export_slot.pick_folder(ctx, dlg);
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
                ext: ext.to_owned(),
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
                export_spectrum_data: self.options.export_spectrum_data,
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

fn run_copy_export(selected: &[PathBuf], ext: &str, dest: &Path) -> (String, bool) {
    if let [first] = selected {
        let dest = dest.with_extension(ext);
        match std::fs::copy(first, &dest) {
            Ok(_) => {
                tracing::info!(src = %first.display(), dst = %dest.display(), "Exported library file");
                (format!("Exported to {}", dest.display()), false)
            }
            Err(err) => {
                tracing::error!(src = %first.display(), dst = %dest.display(), error = %err, "Library file copy export failed");
                (format!("Export failed: {err}"), true)
            }
        }
    } else {
        let count = selected
            .iter()
            .filter(|src| {
                src.file_name()
                    .is_some_and(|fname| std::fs::copy(src, dest.join(fname)).is_ok())
            })
            .count();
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
    if let [first] = selected {
        let dest = dest.with_extension("xlsx");
        match DbParser::open(first) {
            Ok(parser) => match DbWriter::export_full_xlsx(&parser, &dest, export_spectrum_data) {
                Ok(()) => (format!("Exported to {}", dest.display()), false),
                Err(err) => {
                    tracing::error!(path = %dest.display(), error = %err, "Spectrogram XLSX export failed");
                    (format!("Export failed: {err}"), true)
                }
            },
            Err(err) => {
                tracing::error!(path = %first.display(), error = %err, "Failed to open spectrogram DB for export");
                (format!("Failed to read DB: {err}"), true)
            }
        }
    } else {
        let count = selected
            .iter()
            .filter(|src| {
                DbParser::open(src).is_ok_and(|parser| {
                    let stem = src.file_stem().unwrap_or_default();
                    let out = dest.join(stem).with_extension("xlsx");
                    DbWriter::export_full_xlsx(&parser, out, export_spectrum_data).is_ok()
                })
            })
            .count();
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
    if let [first] = selected {
        let dest = dest.with_extension(ext);
        match XmlParser::open(first, false) {
            Ok(parser) => parser.get_spectrum().map_or_else(
                || ("File contains no foreground spectrum".into(), true),
                |spec| match exporter(&spec, &dest) {
                    Ok(()) => (format!("Exported to {}", dest.display()), false),
                    Err(err) => {
                        tracing::error!(path = %dest.display(), error = %err, "Spectrum export failed");
                        (format!("Export failed: {err}"), true)
                    }
                },
            ),
            Err(err) => {
                tracing::error!(path = %first.display(), error = %err, "Failed to read spectrum XML for export");
                (format!("Failed to read XML: {err}"), true)
            }
        }
    } else {
        let count = selected
            .iter()
            .filter(|src| {
                XmlParser::open(src, false)
                    .ok()
                    .and_then(|parser| parser.get_spectrum())
                    .is_some_and(|spec| {
                        let stem = src.file_stem().unwrap_or_default();
                        let out = dest.join(stem).with_extension(ext);
                        exporter(&spec, &out).is_ok()
                    })
            })
            .count();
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
