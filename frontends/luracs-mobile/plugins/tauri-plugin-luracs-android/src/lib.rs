use tauri::{
    Manager, Runtime,
    plugin::{Builder, TauriPlugin},
};

pub use error::{Error, Result};
pub use models::{
    AndroidGpsFix, BleDeviceSummary, BleNotificationRead, ConnectBleRequest, ConnectedBleGatt,
    CopiedFileResult, OpenUsbFdRequest, OpenedUsbFd, PickedFileInfo, SavedFileResult,
    UsbDeviceSummary,
};

#[cfg(desktop)]
mod desktop;
#[cfg(mobile)]
mod mobile;

mod error;
mod models;

#[cfg(desktop)]
pub use desktop::LuracsAndroid;
#[cfg(mobile)]
pub use mobile::LuracsAndroid;

/// Extensions to [`tauri::App`], [`tauri::AppHandle`], and [`tauri::Window`] to access the `luracs-android` APIs.
pub trait LuracsAndroidExt<R: Runtime> {
    fn luracs_android(&self) -> &LuracsAndroid<R>;
}

impl<R: Runtime, T: Manager<R>> LuracsAndroidExt<R> for T {
    fn luracs_android(&self) -> &LuracsAndroid<R> {
        self.state::<LuracsAndroid<R>>().inner()
    }
}

/// Initializes the `luracs-android` plugin.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("luracs-android")
        .setup(|app, api| {
            #[cfg(mobile)]
            let luracs_android = mobile::init(app, api)?;
            #[cfg(desktop)]
            let luracs_android = desktop::init(app, api)?;
            app.manage(luracs_android);
            Ok(())
        })
        .build()
}
