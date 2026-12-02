use serde::de::DeserializeOwned;
use tauri::{AppHandle, Runtime, plugin::PluginApi};

use crate::models::UsbDeviceSummary;

pub fn init<R: Runtime, C: DeserializeOwned>(
    app: &AppHandle<R>,
    _api: PluginApi<R, C>,
) -> crate::Result<LuracsAndroid<R>> {
    Ok(LuracsAndroid(app.clone()))
}

/// Access to the `luracs-android` APIs on desktop targets (stub implementation).
pub struct LuracsAndroid<R: Runtime>(AppHandle<R>);

impl<R: Runtime> LuracsAndroid<R> {
    pub fn ping(&self, value: String) -> crate::Result<String> {
        Ok(format!("desktop-stub: {value}"))
    }

    pub fn list_usb_devices(&self) -> crate::Result<Vec<UsbDeviceSummary>> {
        Ok(Vec::new())
    }
}
