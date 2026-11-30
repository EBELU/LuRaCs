//! Non-blocking file dialog runner.
//!
//! Running `rfd::FileDialog` synchronously on the main UI thread blocks the
//! `eframe`/`winit` event loop, which causes Wayland/X11 compositors to flag the
//! application as "not responding" while the user browses files. These helpers
//! run `rfd::FileDialog` on a background thread and deliver the result back on
//! the main thread via `std::sync::mpsc`, waking `egui` with `request_repaint()`.

use std::sync::mpsc;

use eframe::egui;

/// Lightweight single-slot async dialog receiver for windows and widgets.
pub struct PendingFileSlot<T> {
    rx: Option<mpsc::Receiver<T>>,
}

impl<T> Default for PendingFileSlot<T> {
    fn default() -> Self {
        Self { rx: None }
    }
}

impl<T> PendingFileSlot<T> {
    pub const fn new() -> Self {
        Self { rx: None }
    }
}

impl<T: Send + 'static> PendingFileSlot<T> {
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

    #[cfg(test)]
    pub fn set_ready_for_test(&mut self, val: T) {
        let (tx, rx) = mpsc::channel();
        drop(tx.send(val));
        self.rx = Some(rx);
    }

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
