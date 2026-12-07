package com.luracs.android.plugin.usb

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
import app.tauri.annotation.InvokeArg
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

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

internal class UsbController(private val activity: Activity) {

    private val openConnections = ConcurrentHashMap<Int, UsbDeviceConnection>()
    private val permissionReqSeq = AtomicInteger(1)

    fun listDevices(invoke: Invoke) {
        val usbManager = activity.getSystemService(Context.USB_SERVICE) as? UsbManager
        val devicesArray = JSArray()

        usbManager?.deviceList?.values?.forEach { device ->
            val item = JSObject()
            item.put("device_name", device.deviceName)
            item.put("vendor_id", device.vendorId)
            item.put("product_id", device.productId)
            val prodName = try {
                device.productName
            } catch (_: SecurityException) {
                null
            }
            if (prodName != null) {
                item.put("product_name", prodName)
            } else {
                item.put("product_name", JSONObject.NULL)
            }
            devicesArray.put(item)
        }

        val ret = JSObject()
        ret.put("devices", devicesArray)
        invoke.resolve(ret)
    }

    fun openDeviceFd(invoke: Invoke) {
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
        val settled = java.util.concurrent.atomic.AtomicBoolean(false)
        val timeoutHandler = android.os.Handler(android.os.Looper.getMainLooper())
        lateinit var timeoutRunnable: Runnable
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                val intentAction = intent?.action ?: return
                if (intentAction == UsbManager.ACTION_USB_DEVICE_DETACHED) {
                    if (settled.compareAndSet(false, true)) {
                        timeoutHandler.removeCallbacks(timeoutRunnable)
                        try {
                            activity.unregisterReceiver(this)
                        } catch (_: IllegalArgumentException) {
                            // Already unregistered
                        }
                        invoke.reject("USB device detached while awaiting permission for ${device.deviceName}")
                    }
                    return
                }
                if (intentAction != action) return
                if (!settled.compareAndSet(false, true)) return
                timeoutHandler.removeCallbacks(timeoutRunnable)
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
        timeoutRunnable = Runnable {
            if (settled.compareAndSet(false, true)) {
                try {
                    activity.unregisterReceiver(receiver)
                } catch (_: IllegalArgumentException) {
                    // Already unregistered
                }
                invoke.reject("USB permission request timed out for ${device.deviceName}")
            }
        }

        val filter = IntentFilter().apply {
            addAction(action)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
        }
        ContextCompat.registerReceiver(
            activity,
            receiver,
            filter,
            ContextCompat.RECEIVER_NOT_EXPORTED
        )
        timeoutHandler.postDelayed(timeoutRunnable, 30_000L)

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

    fun closeDeviceFd(invoke: Invoke) {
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
}
