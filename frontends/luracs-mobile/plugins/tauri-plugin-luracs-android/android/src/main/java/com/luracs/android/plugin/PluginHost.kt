package com.luracs.android.plugin

import android.content.Intent
import app.tauri.plugin.Invoke

internal enum class PermissionCallbackId(val methodName: String) {
    BLE_SCAN("onScanBlePermissionResult"),
    BLE_CONNECT("onConnectBlePermissionResult"),
    NOTIFICATIONS("onNotificationPermissionResult"),
    LOCATION("onLocationPermissionResult"),
}

internal enum class ActivityCallbackId(val methodName: String) {
    PICK_FILE("onPickFileResult"),
    PICK_MULTIPLE_FILES("onPickMultipleFilesResult"),
    SAVE_FILE("onSaveFileResult"),
    EXPORT_FILE("onExportFileResult"),
}

internal interface PluginHost {
    fun requestPermission(alias: String, invoke: Invoke, callback: PermissionCallbackId)
    fun isPermissionGranted(alias: String): Boolean
    fun launchActivityForResult(invoke: Invoke, intent: Intent, callback: ActivityCallbackId)
    fun runOnMainThread(action: () -> Unit)
}
