package com.luracs.android.plugin

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.os.Handler
import android.os.Looper
import androidx.activity.result.ActivityResult
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.luracs.android.plugin.ble.BleController
import com.luracs.android.plugin.gps.GpsController
import com.luracs.android.plugin.saf.SafController
import com.luracs.android.plugin.service.ForegroundServiceController
import com.luracs.android.plugin.usb.UsbController
import java.util.concurrent.Executors

@InvokeArg
class PingArgs {
    var value: String? = null
}

@TauriPlugin(
    permissions = [
        Permission(
            strings = [
                Manifest.permission.BLUETOOTH_SCAN,
                Manifest.permission.BLUETOOTH_CONNECT
            ],
            alias = "ble"
        ),
        Permission(
            strings = [
                Manifest.permission.ACCESS_FINE_LOCATION,
                Manifest.permission.ACCESS_COARSE_LOCATION
            ],
            alias = "location"
        ),
        Permission(
            strings = [Manifest.permission.POST_NOTIFICATIONS],
            alias = "notifications"
        )
    ]
)
class LuracsAndroidPlugin(activity: Activity) : Plugin(activity) {

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newCachedThreadPool()

    private val host: PluginHost = object : PluginHost {
        override fun requestPermission(alias: String, invoke: Invoke, callback: PermissionCallbackId) {
            requestPermissionForAlias(alias, invoke, callback.methodName)
        }

        override fun isPermissionGranted(alias: String): Boolean =
            getPermissionState(alias) == PermissionState.GRANTED

        override fun launchActivityForResult(invoke: Invoke, intent: Intent, callback: ActivityCallbackId) {
            startActivityForResult(invoke, intent, callback.methodName)
        }
    }

    private val usb = UsbController(activity)
    private val ble = BleController(activity, mainHandler, ioExecutor, host)
    private val foregroundService = ForegroundServiceController(activity, host)
    private val gps = GpsController(activity, mainHandler, host)
    private val saf = SafController(activity, ioExecutor, host)

    @Command
    fun ping(invoke: Invoke) {
        val args = invoke.parseArgs(PingArgs::class.java)
        val value = args.value ?: ""
        val ret = JSObject()
        ret.put("value", "kotlin-pong: $value")
        invoke.resolve(ret)
    }

    // --- USB-OTG Bridge ---

    @Command
    fun listUsbDevices(invoke: Invoke) = usb.listDevices(invoke)

    @Command
    fun openUsbDeviceFd(invoke: Invoke) = usb.openDeviceFd(invoke)

    @Command
    fun closeUsbDeviceFd(invoke: Invoke) = usb.closeDeviceFd(invoke)

    // --- BLE Scanner & BluetoothGatt Bridge ---

    @Command
    fun scanBleDevices(invoke: Invoke) = ble.scanDevices(invoke)

    @PermissionCallback
    private fun onScanBlePermissionResult(invoke: Invoke) = ble.onScanPermissionResult(invoke)

    @Command
    fun connectBleGatt(invoke: Invoke) = ble.connectGatt(invoke)

    @Command
    fun writeBleCharacteristic(invoke: Invoke) = ble.writeCharacteristic(invoke)

    @Command
    fun readBleNotification(invoke: Invoke) = ble.readNotification(invoke)

    @Command
    fun disconnectBleGatt(invoke: Invoke) = ble.disconnectGatt(invoke)

    // --- Foreground Acquisition Service ---

    @Command
    fun startForegroundService(invoke: Invoke) = foregroundService.start(invoke)

    @PermissionCallback
    private fun onNotificationPermissionResult(invoke: Invoke) =
        foregroundService.onNotificationPermissionResult(invoke)

    @Command
    fun updateForegroundNotification(invoke: Invoke) = foregroundService.updateNotification(invoke)

    @Command
    fun stopForegroundService(invoke: Invoke) = foregroundService.stop(invoke)

    // --- Android LocationManager GPS Bridge ---

    @Command
    fun startGps(invoke: Invoke) = gps.start(invoke)

    @PermissionCallback
    private fun onLocationPermissionResult(invoke: Invoke) = gps.onLocationPermissionResult(invoke)

    @Command
    fun getLatestGpsFix(invoke: Invoke) = gps.getLatestFix(invoke)

    @Command
    fun stopGps(invoke: Invoke) = gps.stop(invoke)

    // --- Storage Access Framework (SAF) File I/O ---

    @Command
    fun pickFile(invoke: Invoke) = saf.pickFile(invoke)

    @ActivityCallback
    fun onPickFileResult(invoke: Invoke, result: ActivityResult) =
        saf.onPickFileResult(invoke, result)

    @Command
    fun copyContentUriToPath(invoke: Invoke) = saf.copyContentUriToPath(invoke)

    @Command
    fun saveFileWithSaf(invoke: Invoke) = saf.saveFileWithSaf(invoke)

    @ActivityCallback
    fun onSaveFileResult(invoke: Invoke, result: ActivityResult) =
        saf.onSaveFileResult(invoke, result)
}
