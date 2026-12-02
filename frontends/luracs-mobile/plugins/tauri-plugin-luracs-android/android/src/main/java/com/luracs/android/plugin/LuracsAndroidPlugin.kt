package com.luracs.android.plugin

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbManager
import android.os.Build
import androidx.core.content.ContextCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

@InvokeArg
class PingArgs {
    var value: String? = null
}

@InvokeArg
class OpenUsbFdArgs {
    var device_name: String? = null
    var vendor_id: Int? = null
    var product_id: Int? = null
    var serial: String? = null
}

@InvokeArg
class CloseUsbFdArgs {
    var fd: Int = -1
}

@TauriPlugin
class LuracsAndroidPlugin(private val activity: Activity) : Plugin(activity) {

    private val openConnections = ConcurrentHashMap<Int, UsbDeviceConnection>()
    private val permissionReqSeq = AtomicInteger(1)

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

    @Command
    fun openUsbDeviceFd(invoke: Invoke) {
        val args = invoke.parseArgs(OpenUsbFdArgs::class.java)
        val usbManager = activity.getSystemService(Context.USB_SERVICE) as? UsbManager
        if (usbManager == null) {
            invoke.reject("Android UsbManager service unavailable")
            return
        }

        val device = findUsbDevice(usbManager, args)
        if (device == null) {
            invoke.reject(
                "Matching USB device not found (name=${args.device_name}, vid=${args.vendor_id}, pid=${args.product_id})"
            )
            return
        }

        if (usbManager.hasPermission(device)) {
            openPermittedDevice(usbManager, device, invoke)
            return
        }

        val reqId = permissionReqSeq.getAndIncrement()
        val action = "${activity.packageName}.USB_PERMISSION.$reqId"
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                if (intent?.action != action) return
                try {
                    activity.unregisterReceiver(this)
                } catch (_: IllegalArgumentException) {
                    // Already unregistered
                }

                val granted = intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)
                if (!granted) {
                    invoke.reject("USB permission denied by user for ${device.deviceName}")
                    return
                }
                openPermittedDevice(usbManager, device, invoke)
            }
        }

        ContextCompat.registerReceiver(
            activity,
            receiver,
            IntentFilter(action),
            ContextCompat.RECEIVER_NOT_EXPORTED
        )

        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        } else {
            PendingIntent.FLAG_UPDATE_CURRENT
        }
        val permissionIntent = PendingIntent.getBroadcast(
            activity,
            reqId,
            Intent(action).setPackage(activity.packageName),
            flags
        )
        usbManager.requestPermission(device, permissionIntent)
    }

    @Command
    fun closeUsbDeviceFd(invoke: Invoke) {
        val args = invoke.parseArgs(CloseUsbFdArgs::class.java)
        val conn = openConnections.remove(args.fd)
        conn?.close()
        val ret = JSObject()
        ret.put("closed", conn != null)
        invoke.resolve(ret)
    }

    private fun findUsbDevice(usbManager: UsbManager, args: OpenUsbFdArgs): UsbDevice? {
        val devices = usbManager.deviceList.values
        if (!args.device_name.isNullOrEmpty()) {
            return devices.firstOrNull { it.deviceName == args.device_name }
        }
        val vid = args.vendor_id
        val pid = args.product_id
        return devices.firstOrNull { dev ->
            val vidMatch = vid == null || dev.vendorId == vid
            val pidMatch = pid == null || dev.productId == pid
            val serialMatch = args.serial.isNullOrEmpty() || try {
                dev.serialNumber == args.serial
            } catch (_: SecurityException) {
                // serialNumber throws SecurityException before USB permission is granted on API 29+
                true
            }
            vidMatch && pidMatch && serialMatch
        }
    }

    private fun openPermittedDevice(
        usbManager: UsbManager,
        device: UsbDevice,
        invoke: Invoke
    ) {
        // IMPORTANT: Do NOT call `conn.claimInterface(...)` in Kotlin — Rust `nusb::Device::from_fd`
        // claims interfaces directly and would get EBUSY if Kotlin claimed them first.
        val conn = usbManager.openDevice(device)
        if (conn == null) {
            invoke.reject("UsbManager.openDevice returned null for ${device.deviceName}")
            return
        }
        val fd = conn.fileDescriptor
        if (fd < 0) {
            conn.close()
            invoke.reject("Invalid USB file descriptor ($fd) for ${device.deviceName}")
            return
        }

        openConnections[fd] = conn
        val ret = JSObject()
        ret.put("fd", fd)
        ret.put("device_name", device.deviceName)
        ret.put("vendor_id", device.vendorId)
        ret.put("product_id", device.productId)
        invoke.resolve(ret)
    }

    // TODO(ble): Implement BLE `BluetoothGatt` bridge commands (`scanBleDevices`, `connectBleGatt`,
    // `disconnectBleGatt`, `writeBleCharacteristic`) using Android `BluetoothManager` / `BluetoothLeScanner`
    // and `BluetoothGattCallback`, forwarding characteristic notifications to Rust/WebView via plugin events.

    // TODO(foreground-service): Implement Android `ForegroundService` lifecycle commands
    // (`startAcquisitionService`, `stopAcquisitionService`) with `FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE`
    // (and optional `location` for mapping surveys) so live spectrum acquisition continues when backgrounded
    // or with the screen locked.
}
