//! Non-blocking file dialog runner.
//!
//! Running `rfd::FileDialog` synchronously on the main UI thread blocks the
//! `eframe`/`winit` event loop, which causes Wayland/X11 compositors to flag the
//! application as "not responding" while the user browses files. These helpers
//! run `rfd::FileDialog` on a background thread and deliver the result back on
//! the main thread via `std::sync::mpsc`, waking `egui` with `request_repaint()`.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui;
use luracs_core::{ImportFilter, Importer, initial_dialog_dir};
use rfd::FileDialog;

/// Lightweight single-slot async dialog receiver for windows and widgets.
pub struct PendingFileSlot<T> {
    rx: Option<mpsc::Receiver<T>>,
}

/// Builds an `rfd::FileDialog` for exporting a zipped data library.
pub fn build_export_library_dialog(last_opened_dir: &Path) -> FileDialog {
    FileDialog::new()
        .set_directory(initial_dialog_dir(last_opened_dir))
        .set_title("Export zipped data library")
        .add_filter("Zip file", &["zip"])
}

/// Builds an `rfd::FileDialog` for importing a zipped data library.
pub fn build_import_library_dialog(last_opened_dir: &Path) -> FileDialog {
    FileDialog::new()
        .set_directory(initial_dialog_dir(last_opened_dir))
        .set_title("Import zipped data library")
        .add_filter("Zip file", &["zip"])
}

/// Builds an `rfd::FileDialog` pre-configured for `filter` and `importer.last_opened_dir`.
pub fn build_pick_files_dialog(importer: &Importer, filter: ImportFilter) -> FileDialog {
    let mut dlg = FileDialog::new()
        .set_directory(initial_dialog_dir(&importer.last_opened_dir))
        .add_filter(filter.label(), filter.extensions());
    if filter == ImportFilter::All {
        for f in [
            ImportFilter::Spectrum,
            ImportFilter::Spectrogram,
            ImportFilter::Rois,
            ImportFilter::Instrument,
        ] {
            dlg = dlg.add_filter(f.label(), f.extensions());
        }
    }
    dlg
}

/// Opens a synchronous single-file picker for `filter` starting in `importer.last_opened_dir`.
#[cfg_attr(coverage_nightly, coverage(off))]
pub fn pick_file(importer: &Importer, filter: ImportFilter) -> Option<(PathBuf, ImportFilter)> {
    let dlg = FileDialog::new()
        .set_directory(&importer.last_opened_dir)
        .add_filter(filter.label(), filter.extensions());
    let path = dlg.pick_file()?;
    Some((path, filter))
}

impl<T> PendingFileSlot<T> {
    /// Returns `true` if a background file dialog is currently running.
    pub const fn is_pending(&self) -> bool {
        self.rx.is_some()
    }

    /// Creates an idle [`PendingFileSlot`] with no active dialog.
    pub const fn new() -> Self {
        Self { rx: None }
    }
}

impl<T: Send + 'static> PendingFileSlot<T> {
    #[cfg(test)]
    pub fn set_ready_for_test(&mut self, val: T) {
        let (tx, rx) = mpsc::channel();
        drop(tx.send(val));
        self.rx = Some(rx);
    }

    /// Spawns `run` on a background thread and wakes `ctx` with a repaint when the result arrives.
    pub fn spawn(&mut self, ctx: &egui::Context, run: impl FnOnce() -> T + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let res = run();
            drop(tx.send(res));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }

    /// Polls without blocking and returns the completed dialog result, clearing the slot.
    pub fn take_ready(&mut self) -> Option<T> {
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(val) => {
                self.rx = None;
                Some(val)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                None
            }
        }
    }
}

impl<T> Default for PendingFileSlot<T> {
    fn default() -> Self {
        Self { rx: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pending_file_slot() {
        let ctx = egui::Context::default();

        // PendingFileSlot: empty -> pending -> ready -> disconnected
        let mut slot: PendingFileSlot<i32> = PendingFileSlot::new();
        assert!(slot.take_ready().is_none());

        let (tx, rx) = mpsc::channel();
        slot.rx = Some(rx);
        assert!(slot.take_ready().is_none()); // Empty
        drop(tx);
        assert!(slot.take_ready().is_none()); // Disconnected

        slot.spawn(&ctx, || 123);
        let mut got = None;
        for _ in 0..50 {
            if let Some(v) = slot.take_ready() {
                got = Some(v);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(got, Some(123));
    }
}
