//! Non-blocking file dialog runner backed by [`craft_dialogs::Dialogs`].
//!
//! Running native file dialogs synchronously on the main UI thread blocks the
//! `eframe`/`winit` event loop (causing Wayland/X11 compositors to flag the app
//! as unresponsive and `AppKit` modal re-entry panics on macOS). [`PendingFileSlot`]
//! wraps [`craft_dialogs::Dialogs`] so every file picker runs asynchronously and
//! wakes `egui` via `ctx.request_repaint()` when an answer arrives.

use std::path::{Path, PathBuf};

pub use craft_dialogs::{Answer, FileDialog};
use craft_dialogs::{Dialogs, Wake};
use eframe::egui;
use luracs_core::{ImportFilter, Importer, initial_dialog_dir};

type AnswerMapper<T> = Box<dyn FnOnce(Answer) -> T>;

/// Lightweight single-slot async dialog receiver backed by [`craft_dialogs::Dialogs`].
pub struct PendingFileSlot<T> {
    dialogs: Option<Dialogs<AnswerMapper<T>>>,
    ready: Option<T>,
}

impl<T: std::fmt::Debug> std::fmt::Debug for PendingFileSlot<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingFileSlot")
            .field("has_dialogs", &self.dialogs.is_some())
            .field("ready", &self.ready)
            .finish()
    }
}

impl<T> PendingFileSlot<T> {
    /// Queues and opens `dialog` via [`craft_dialogs::Dialogs`], waking `ctx` when an answer arrives.
    pub fn ask<F: FnOnce(Answer) -> T + 'static>(
        &mut self,
        ctx: &egui::Context,
        dialog: FileDialog,
        map: F,
    ) {
        let dialogs = self.dialogs.get_or_insert_with(|| {
            let wake_ctx = ctx.clone();
            Dialogs::new(Wake::new(move || wake_ctx.request_repaint()))
        });
        dialogs.ask(dialog, Box::new(map));
        dialogs.show_pending::<eframe::Frame>(None);
    }

    /// Opens a single-file or folder picker `dialog` and maps its optional selected path to `T`.
    pub fn ask_file<F: FnOnce(Option<PathBuf>) -> T + 'static>(
        &mut self,
        ctx: &egui::Context,
        dialog: FileDialog,
        map: F,
    ) {
        self.ask(ctx, dialog, move |answer| map(answer_to_path(answer)));
    }

    /// Opens a multi-file picker `dialog` and maps its optional selected paths to `T`.
    pub fn ask_files<F: FnOnce(Option<Vec<PathBuf>>) -> T + 'static>(
        &mut self,
        ctx: &egui::Context,
        dialog: FileDialog,
        map: F,
    ) {
        self.ask(ctx, dialog, move |answer| map(answer_to_paths(answer)));
    }

    /// Opens a save-file `dialog` and maps its optional chosen path to `T`.
    pub fn ask_save<F: FnOnce(Option<PathBuf>) -> T + 'static>(
        &mut self,
        ctx: &egui::Context,
        dialog: FileDialog,
        map: F,
    ) {
        self.ask(ctx, dialog, move |answer| map(answer_to_path(answer)));
    }

    /// Returns `true` if a file dialog is currently open, queued, or has an unconsumed answer.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.ready.is_some()
            || self
                .dialogs
                .as_ref()
                .is_some_and(|dialogs| dialogs.is_open() || dialogs.queued() > 0)
    }

    /// Creates an idle [`PendingFileSlot`] with no active dialog.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            dialogs: None,
            ready: None,
        }
    }

    /// Test helper: pre-populates the slot with an immediately ready result.
    #[doc(hidden)]
    pub fn set_ready_for_test(&mut self, val: T) {
        self.ready = Some(val);
    }

    /// Polls without blocking and returns the completed dialog result, clearing the slot.
    pub fn take_ready(&mut self) -> Option<T> {
        if let Some(val) = self.ready.take() {
            return Some(val);
        }
        let dialogs = self.dialogs.as_mut()?;
        dialogs.show_pending::<eframe::Frame>(None);
        dialogs
            .take_answers()
            .into_iter()
            .next()
            .map(|(map, answer)| map(answer))
    }
}

impl PendingFileSlot<Option<PathBuf>> {
    /// Opens a single-file picker `dialog` and delivers the chosen path (or `None` if cancelled).
    pub fn open_file(&mut self, ctx: &egui::Context, dialog: FileDialog) {
        self.ask_file(ctx, dialog, |path| path);
    }

    /// Opens a folder picker `dialog` and delivers the chosen folder (or `None` if cancelled).
    pub fn pick_folder(&mut self, ctx: &egui::Context, dialog: FileDialog) {
        self.ask_file(ctx, dialog, |path| path);
    }

    /// Opens a save-file `dialog` and delivers the chosen destination (or `None` if cancelled).
    pub fn save_file(&mut self, ctx: &egui::Context, dialog: FileDialog) {
        self.ask_save(ctx, dialog, |path| path);
    }
}

impl<T> Default for PendingFileSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Builds a [`craft_dialogs::FileDialog`] for exporting a zipped data library.
#[must_use]
pub fn build_export_library_dialog(last_opened_dir: &Path) -> FileDialog {
    FileDialog::save()
        .directory(initial_dialog_dir(last_opened_dir))
        .title("Export zipped data library")
        .filter("Zip file", &["zip"])
}

/// Builds a [`craft_dialogs::FileDialog`] for importing a zipped data library.
#[must_use]
pub fn build_import_library_dialog(last_opened_dir: &Path) -> FileDialog {
    FileDialog::open()
        .directory(initial_dialog_dir(last_opened_dir))
        .title("Import zipped data library")
        .filter("Zip file", &["zip"])
}

/// Builds a single-file [`craft_dialogs::FileDialog`] for `filter` starting in `importer.last_opened_dir`.
#[must_use]
pub fn build_pick_file_dialog(importer: &Importer, filter: ImportFilter) -> FileDialog {
    FileDialog::open()
        .directory(initial_dialog_dir(&importer.last_opened_dir))
        .filter(filter.label(), filter.extensions())
}

/// Builds a [`craft_dialogs::FileDialog`] pre-configured for `filter` and `importer.last_opened_dir`.
#[must_use]
pub fn build_pick_files_dialog(importer: &Importer, filter: ImportFilter) -> FileDialog {
    let mut dlg = FileDialog::open_many()
        .directory(initial_dialog_dir(&importer.last_opened_dir))
        .filter(filter.label(), filter.extensions());
    if filter == ImportFilter::All {
        for item in [
            ImportFilter::Spectrum,
            ImportFilter::Spectrogram,
            ImportFilter::Rois,
            ImportFilter::Instrument,
        ] {
            dlg = dlg.filter(item.label(), item.extensions());
        }
    }
    dlg
}

fn answer_to_path(answer: Answer) -> Option<PathBuf> {
    match answer {
        Answer::Paths(paths) => paths.into_iter().next(),
        Answer::Saved { path, .. } => Some(path),
        Answer::Cancelled | Answer::Message(_) | Answer::Unavailable(_) => None,
    }
}

fn answer_to_paths(answer: Answer) -> Option<Vec<PathBuf>> {
    match answer {
        Answer::Paths(paths) if !paths.is_empty() => Some(paths),
        Answer::Saved { path, .. } => Some(vec![path]),
        Answer::Paths(_) | Answer::Cancelled | Answer::Message(_) | Answer::Unavailable(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_file_slot() {
        let ctx = egui::Context::default();

        let mut slot: PendingFileSlot<Option<PathBuf>> = PendingFileSlot::new();
        assert!(!slot.is_pending());
        assert!(slot.take_ready().is_none());

        slot.set_ready_for_test(Some(PathBuf::from("/tmp/example.xml")));
        assert!(slot.is_pending());
        assert_eq!(
            slot.take_ready(),
            Some(Some(PathBuf::from("/tmp/example.xml")))
        );
        assert!(!slot.is_pending());

        // Exercise craft_dialogs override path end-to-end without opening a native OS dialog.
        let mut dialogs = Dialogs::new(Wake::none());
        dialogs.set_override(Some(Box::new(|_| {
            Answer::Paths(vec![PathBuf::from("/tmp/picked.npz")])
        })));
        slot.dialogs = Some(dialogs);
        slot.open_file(&ctx, FileDialog::open().filter("NPZ", &["npz"]));
        assert_eq!(
            slot.take_ready(),
            Some(Some(PathBuf::from("/tmp/picked.npz")))
        );
    }

    #[test]
    fn dialog_builders_succeed() {
        let dir = Path::new(".");
        let importer = Importer {
            last_opened_dir: PathBuf::new(),
            tabbed_spectrum_view: false,
        };
        drop(build_export_library_dialog(dir));
        drop(build_import_library_dialog(dir));
        drop(build_pick_file_dialog(&importer, ImportFilter::Spectrum));
        drop(build_pick_files_dialog(&importer, ImportFilter::All));
    }
}
