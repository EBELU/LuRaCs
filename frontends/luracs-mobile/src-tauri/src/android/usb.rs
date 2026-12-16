//! Android USB Host file-descriptor bridge registering a `UsbFdHandle` opener
//! backed by `tauri-plugin-luracs-android` and `UsbDeviceConnection`.

use std::os::fd::BorrowedFd;
use std::sync::Arc;

use luracs_clients::link::LinkError;
use luracs_clients::link::usb::{UsbFdHandle, register_usb_fd_opener};
use tauri::AppHandle;
use tauri_plugin_luracs_android::{LuracsAndroidExt, OpenUsbFdRequest};

struct KotlinUsbCloseGuard {
    app: AppHandle,
    fd: i32,
}

impl Drop for KotlinUsbCloseGuard {
    fn drop(&mut self) {
        if let Err(e) = self.app.luracs_android().close_usb_device_fd(self.fd) {
            tracing::warn!(fd = self.fd, error = %e, "Failed to close Android USB fd in Kotlin");
        }
    }
}

pub fn register_usb_bridge(app: &AppHandle) {
    let app_handle = app.clone();
    register_usb_fd_opener(Arc::new(move |vendor_id, product_id, serial| {
        // NOTE: Android USB-OTG passes `/dev/bus/usb/...` node paths in the `serial` slot
        // when hardware serials are unreadable before permission grant.
        let (device_name, clean_serial) = match serial {
            Some(s) if s.starts_with("/dev/") => (Some(s.to_owned()), None),
            Some(s) if !s.is_empty() => (None, Some(s.to_owned())),
            _ => (None, None),
        };
        let opened = app_handle
            .luracs_android()
            .open_usb_device_fd(OpenUsbFdRequest {
                device_name,
                vendor_id: Some(vendor_id),
                product_id: Some(product_id),
                serial: clean_serial,
            })
            .map_err(|e| LinkError::PermissionDenied(e.to_string()))?;

        if opened.fd < 0 {
            return Err(LinkError::Fatal(format!(
                "Android USB plugin returned invalid fd: {}",
                opened.fd
            )));
        }

        // Guard Kotlin's `UsbDeviceConnection` immediately so a `dup` failure
        // still closes the original descriptor instead of leaking it.
        let close_guard = KotlinUsbCloseGuard {
            app: app_handle.clone(),
            fd: opened.fd,
        };

        // SAFETY: `opened.fd` was just checked non-negative and was returned by
        // `open_usb_device_fd`, which keeps the underlying Android
        // `UsbDeviceConnection` open until `close_guard` is dropped.
        // NOTE: Duplicate via `dup` so Rust's `OwnedFd` and Kotlin's `UsbDeviceConnection`
        // close independent descriptors without double-closing.
        let owned_fd = unsafe { BorrowedFd::borrow_raw(opened.fd) }
            .try_clone_to_owned()
            .map_err(|e| LinkError::Fatal(format!("failed to dup Android USB fd: {e}")))?;

        Ok(UsbFdHandle {
            fd: owned_fd,
            close_guard: Some(Box::new(close_guard)),
        })
    }));
}
