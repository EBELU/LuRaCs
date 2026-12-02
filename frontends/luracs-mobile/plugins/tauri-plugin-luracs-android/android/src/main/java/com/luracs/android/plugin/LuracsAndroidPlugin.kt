package com.luracs.android.plugin

import android.app.Activity
import android.content.Context
import android.hardware.usb.UsbManager
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONObject

@InvokeArg
class PingArgs {
    var value: String? = null
}

@TauriPlugin
class LuracsAndroidPlugin(private val activity: Activity) : Plugin(activity) {

    @Command
    fun ping(invoke: Invoke) {
        val args = invoke.parseArgs(PingArgs::class.java)
        val value = args.value ?: ""
        val ret = JSObject()
        ret.put("value", "kotlin-pong: $value")
        invoke.resolve(ret)
    }

    @Command
    fun listUsbDevices(invoke: Invoke) {
        val usbManager = activity.getSystemService(Context.USB_SERVICE) as? UsbManager
        val devicesArray = JSArray()

        usbManager?.deviceList?.values?.forEach { device ->
            val item = JSObject()
            item.put("device_name", device.deviceName)
            item.put("vendor_id", device.vendorId)
            item.put("product_id", device.productId)
            if (device.productName != null) {
                item.put("product_name", device.productName)
            } else {
                item.put("product_name", JSONObject.NULL)
            }
            devicesArray.put(item)
        }

        val ret = JSObject()
        ret.put("devices", devicesArray)
        invoke.resolve(ret)
    }

    // TODO(usb-fd): Implement `openUsbDeviceFd(invoke: Invoke)` for USB-OTG detector links:
    // 1. Look up UsbDevice by `device_name` via `UsbManager.deviceList`.
    // 2. Request runtime USB permission (`UsbManager.requestPermission`) via PendingIntent + BroadcastReceiver if `!usbManager.hasPermission(device)`.
    // 3. Call `val conn = usbManager.openDevice(device)` and keep `conn` referenced for the session lifetime.
    // 4. IMPORTANT: Do NOT call `conn.claimInterface(...)` in Kotlin — return `conn.fileDescriptor` (raw fd)
    //    to Rust so `nusb::Device::from_fd(OwnedFd)` can claim interfaces and run bulk/interrupt transfers cleanly.

    // TODO(ble): Implement BLE `BluetoothGatt` bridge commands (`scanBleDevices`, `connectBleGatt`,
    // `disconnectBleGatt`, `writeBleCharacteristic`) using Android `BluetoothManager` / `BluetoothLeScanner`
    // and `BluetoothGattCallback`, forwarding characteristic notifications to Rust/WebView via plugin events.

    // TODO(foreground-service): Implement Android `ForegroundService` lifecycle commands
    // (`startAcquisitionService`, `stopAcquisitionService`) with `FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE`
    // (and optional `location` for mapping surveys) so live spectrum acquisition continues when backgrounded
    // or with the screen locked.
}
