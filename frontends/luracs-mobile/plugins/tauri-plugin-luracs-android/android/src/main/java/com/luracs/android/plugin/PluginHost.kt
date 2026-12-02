package com.luracs.android.plugin

import android.content.Intent
import app.tauri.plugin.Invoke

internal enum class PermissionCallbackId(val methodName: String) {
    BLE_SCAN("onScanBlePermissionResult"),
    NOTIFICATIONS("onNotificationPermissionResult"),
    LOCATION("onLocationPermissionResult"),
}

internal enum class ActivityCallbackId(val methodName: String) {
    PICK_FILE("onPickFileResult"),
    SAVE_FILE("onSaveFileResult"),
}

internal interface PluginHost {
    fun requestPermission(alias: String, invoke: Invoke, callback: PermissionCallbackId)
    fun isPermissionGranted(alias: String): Boolean
    fun launchActivityForResult(invoke: Invoke, intent: Intent, callback: ActivityCallbackId)
}
