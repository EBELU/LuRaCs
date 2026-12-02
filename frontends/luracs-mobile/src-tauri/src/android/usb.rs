use std::os::fd::BorrowedFd;
use std::sync::Arc;

use luracs_clients::link::LinkError;
use luracs_clients::link::usb::{AndroidUsbFdHandle, register_android_usb_fd_opener};
use tauri::AppHandle;
use tauri_plugin_luracs_android::{LuracsAndroidExt, OpenUsbFdRequest};

struct KotlinUsbCloseGuard {
    app: AppHandle,
    fd: i32,
}

impl Drop for KotlinUsbCloseGuard {
    fn drop(&mut self) {
        let _ = self.app.luracs_android().close_usb_device_fd(self.fd);
    }
}

pub fn register_usb_bridge(app: &AppHandle) {
    let app_handle = app.clone();
    register_android_usb_fd_opener(Arc::new(move |vendor_id, product_id, serial| {
        let opened = app_handle
            .luracs_android()
            .open_usb_device_fd(OpenUsbFdRequest {
                device_name: None,
                vendor_id: Some(vendor_id),
                product_id: Some(product_id),
                serial: serial.map(str::to_owned),
            })
            .map_err(|e| LinkError::PermissionDenied(e.to_string()))?;

        // Duplicate the raw fd so `nusb::Device::from_fd` owns its own fd while
        // Kotlin keeps `UsbDeviceConnection` alive until `KotlinUsbCloseGuard` drops.
        let owned_fd = unsafe { BorrowedFd::borrow_raw(opened.fd) }
            .try_clone_to_owned()
            .map_err(|e| LinkError::Fatal(format!("failed to dup Android USB fd: {e}")))?;

        Ok(AndroidUsbFdHandle {
            fd: owned_fd,
            close_guard: Some(Box::new(KotlinUsbCloseGuard {
                app: app_handle.clone(),
                fd: opened.fd,
            })),
        })
    }));
}
