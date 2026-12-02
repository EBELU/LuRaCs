package com.luracs.android.plugin

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.PendingIntent
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanResult
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import androidx.activity.result.ActivityResult
import androidx.core.content.ContextCompat
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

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

@InvokeArg
class ScanBleArgs {
    var duration_ms: Long = 3000L
}

@InvokeArg
class ConnectBleArgs {
    var target_name: String = ""
    var write_uuid: String = ""
    var notify_uuid: String = ""
    var scan_timeout_ms: Long = 4000L
}

@InvokeArg
class WriteBleArgs {
    var connection_id: Int = -1
    var data: List<Int> = emptyList()
}

@InvokeArg
class ReadBleArgs {
    var connection_id: Int = -1
    var timeout_ms: Long = 500L
}

@InvokeArg
class DisconnectBleArgs {
    var connection_id: Int = -1
}

@InvokeArg
class ForegroundServiceArgs {
    var title: String = "LuRaCs Acquiring"
    var text: String = "Live spectrum acquisition active"
}

@InvokeArg
class StartGpsArgs {
    var min_time_ms: Long = 1000L
    var min_distance_m: Float = 0.0f
}

@InvokeArg
class PickFileArgs {
    var mime_type: String = "*/*"
}

@InvokeArg
class CopyContentUriArgs {
    var uri: String = ""
    var dest_path: String = ""
}

@InvokeArg
class SaveFileWithSafArgs {
    var suggested_name: String = "luracs-export.txt"
    var mime_type: String = "text/plain"
    var content: String = ""
}

private class BleSession(
    val gatt: BluetoothGatt,
    val writeChar: BluetoothGattCharacteristic,
    val notifyUuid: UUID
) {
    val notifyQueue = LinkedBlockingQueue<ByteArray>(256)
    val disconnected = AtomicBoolean(false)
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
class LuracsAndroidPlugin(private val activity: Activity) : Plugin(activity) {

    companion object {
        private val CCCD_UUID: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newCachedThreadPool()

    // USB-OTG session table
    private val openConnections = ConcurrentHashMap<Int, UsbDeviceConnection>()
    private val permissionReqSeq = AtomicInteger(1)

    // BLE GATT session table
    private val bleSessions = ConcurrentHashMap<Int, BleSession>()
    private val bleConnSeq = AtomicInteger(1)
    private val seenBleDevices = ConcurrentHashMap<String, BluetoothDevice>()

    // Android LocationManager GPS state
    @Volatile
    private var latestGpsLocation: Location? = null
    private var activeLocationListener: LocationListener? = null

    @Command
    fun ping(invoke: Invoke) {
        val args = invoke.parseArgs(PingArgs::class.java)
        val value = args.value ?: ""
        val ret = JSObject()
        ret.put("value", "kotlin-pong: $value")
        invoke.resolve(ret)
    }

    // -----------------------------------------------------------------------
    // USB-OTG Bridge
    // -----------------------------------------------------------------------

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

    // -----------------------------------------------------------------------
    // BLE Scanner & BluetoothGatt Bridge
    // -----------------------------------------------------------------------

    private fun hasBlePermissions(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            ContextCompat.checkSelfPermission(activity, Manifest.permission.BLUETOOTH_SCAN) ==
                PackageManager.PERMISSION_GRANTED &&
                ContextCompat.checkSelfPermission(activity, Manifest.permission.BLUETOOTH_CONNECT) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            ContextCompat.checkSelfPermission(activity, Manifest.permission.ACCESS_FINE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED
        }
    }

    private fun blePermissionAlias(): String =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) "ble" else "location"

    @PermissionCallback
    private fun onScanBlePermissionResult(invoke: Invoke) {
        if (getPermissionState(blePermissionAlias()) == PermissionState.GRANTED || hasBlePermissions()) {
            performBleScan(invoke)
        } else {
            invoke.reject("Bluetooth permissions denied by user")
        }
    }

    @Command
    fun scanBleDevices(invoke: Invoke) {
        if (!hasBlePermissions()) {
            requestPermissionForAlias(blePermissionAlias(), invoke, "onScanBlePermissionResult")
            return
        }
        performBleScan(invoke)
    }

    @SuppressLint("MissingPermission")
    private fun performBleScan(invoke: Invoke) {
        val args = invoke.parseArgs(ScanBleArgs::class.java)
        val durationMs = args.duration_ms.coerceIn(500L, 15_000L)

        val btManager = activity.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        val adapter: BluetoothAdapter? = btManager?.adapter
        val scanner = adapter?.bluetoothLeScanner
        if (adapter == null || !adapter.isEnabled || scanner == null) {
            invoke.reject("Bluetooth adapter is disabled or unavailable")
            return
        }

        val discovered = ConcurrentHashMap<String, Pair<String?, Int>>()
        val finished = AtomicBoolean(false)

        val callback = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                val dev = result.device ?: return
                val addr = dev.address ?: return
                seenBleDevices[addr] = dev
                val name = result.scanRecord?.deviceName ?: dev.name
                discovered[addr] = Pair(name, result.rssi)
            }

            override fun onScanFailed(errorCode: Int) {
                if (finished.compareAndSet(false, true)) {
                    invoke.reject("BLE scan failed with Android error code $errorCode")
                }
            }
        }

        try {
            scanner.startScan(callback)
        } catch (e: SecurityException) {
            invoke.reject("BLE scan SecurityException: ${e.message}")
            return
        }

        mainHandler.postDelayed({
            if (!finished.compareAndSet(false, true)) return@postDelayed
            try {
                scanner.stopScan(callback)
            } catch (_: Exception) {
                // Ignore stop errors if adapter turned off mid-scan
            }

            val arr = JSArray()
            discovered.entries
                .sortedByDescending { it.value.second }
                .forEach { (addr, pair) ->
                    val item = JSObject()
                    if (pair.first != null) {
                        item.put("name", pair.first)
                    } else {
                        item.put("name", JSONObject.NULL)
                    }
                    item.put("address", addr)
                    item.put("rssi", pair.second)
                    arr.put(item)
                }

            val ret = JSObject()
            ret.put("devices", arr)
            invoke.resolve(ret)
        }, durationMs)
    }

    @Command
    @SuppressLint("MissingPermission")
    fun connectBleGatt(invoke: Invoke) {
        if (!hasBlePermissions()) {
            invoke.reject("Bluetooth permissions not granted; run scanBleDevices first")
            return
        }

        val args = invoke.parseArgs(ConnectBleArgs::class.java)
        val writeUuid = try {
            UUID.fromString(args.write_uuid)
        } catch (e: Exception) {
            invoke.reject("Invalid write_uuid '${args.write_uuid}': ${e.message}")
            return
        }
        val notifyUuid = try {
            UUID.fromString(args.notify_uuid)
        } catch (e: Exception) {
            invoke.reject("Invalid notify_uuid '${args.notify_uuid}': ${e.message}")
            return
        }

        val btManager = activity.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        val adapter = btManager?.adapter
        if (adapter == null || !adapter.isEnabled) {
            invoke.reject("Bluetooth adapter is disabled or unavailable")
            return
        }

        val cached = findCachedBleDevice(adapter, args.target_name)
        if (cached != null) {
            connectGattToDevice(cached, writeUuid, notifyUuid, invoke)
            return
        }

        val scanner = adapter.bluetoothLeScanner
        if (scanner == null) {
            invoke.reject("BluetoothLeScanner unavailable")
            return
        }

        val found = AtomicBoolean(false)
        val callback = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                val dev = result.device ?: return
                val addr = dev.address ?: return
                seenBleDevices[addr] = dev
                val name = result.scanRecord?.deviceName ?: dev.name ?: ""
                if (name.contains(args.target_name, ignoreCase = true) ||
                    addr.equals(args.target_name, ignoreCase = true)
                ) {
                    if (found.compareAndSet(false, true)) {
                        try {
                            scanner.stopScan(this)
                        } catch (_: Exception) {}
                        connectGattToDevice(dev, writeUuid, notifyUuid, invoke)
                    }
                }
            }

            override fun onScanFailed(errorCode: Int) {
                if (found.compareAndSet(false, true)) {
                    invoke.reject("BLE discovery scan failed (code $errorCode)")
                }
            }
        }

        scanner.startScan(callback)
        mainHandler.postDelayed({
            if (found.compareAndSet(false, true)) {
                try {
                    scanner.stopScan(callback)
                } catch (_: Exception) {}
                invoke.reject("BLE peripheral '${args.target_name}' not found within ${args.scan_timeout_ms}ms")
            }
        }, args.scan_timeout_ms.coerceIn(1000L, 15_000L))
    }

    @SuppressLint("MissingPermission")
    private fun findCachedBleDevice(adapter: BluetoothAdapter, target: String): BluetoothDevice? {
        seenBleDevices.values.firstOrNull { dev ->
            (dev.name?.contains(target, ignoreCase = true) == true) ||
                dev.address.equals(target, ignoreCase = true)
        }?.let { return it }

        return adapter.bondedDevices?.firstOrNull { dev ->
            (dev.name?.contains(target, ignoreCase = true) == true) ||
                dev.address.equals(target, ignoreCase = true)
        }
    }

    @SuppressLint("MissingPermission")
    private fun connectGattToDevice(
        device: BluetoothDevice,
        writeUuid: UUID,
        notifyUuid: UUID,
        invoke: Invoke
    ) {
        val settled = AtomicBoolean(false)
        val connId = bleConnSeq.getAndIncrement()
        var activeSession: BleSession? = null

        val gattCallback = object : BluetoothGattCallback() {
            override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
                if (newState == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
                    if (!gatt.requestMtu(512)) {
                        gatt.discoverServices()
                    }
                } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                    activeSession?.disconnected?.set(true)
                    bleSessions.remove(connId)
                    gatt.close()
                    if (settled.compareAndSet(false, true)) {
                        invoke.reject("BLE GATT disconnected during connect (status=$status)")
                    }
                }
            }

            override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
                gatt.discoverServices()
            }

            override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
                if (status != BluetoothGatt.GATT_SUCCESS) {
                    gatt.close()
                    if (settled.compareAndSet(false, true)) {
                        invoke.reject("BLE service discovery failed (status=$status)")
                    }
                    return
                }

                var writeChar: BluetoothGattCharacteristic? = null
                var notifyChar: BluetoothGattCharacteristic? = null
                for (service in gatt.services) {
                    for (c in service.characteristics) {
                        if (c.uuid == writeUuid) writeChar = c
                        if (c.uuid == notifyUuid) notifyChar = c
                    }
                }

                if (writeChar == null || notifyChar == null) {
                    gatt.close()
                    if (settled.compareAndSet(false, true)) {
                        invoke.reject("Required BLE characteristics not found (write=$writeUuid, notify=$notifyUuid)")
                    }
                    return
                }

                val session = BleSession(gatt, writeChar, notifyUuid)
                activeSession = session
                bleSessions[connId] = session

                gatt.setCharacteristicNotification(notifyChar, true)
                val cccd = notifyChar.getDescriptor(CCCD_UUID)
                if (cccd != null) {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        gatt.writeDescriptor(cccd, BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE)
                    } else {
                        @Suppress("DEPRECATION")
                        cccd.value = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
                        @Suppress("DEPRECATION")
                        gatt.writeDescriptor(cccd)
                    }
                } else if (settled.compareAndSet(false, true)) {
                    resolveBleConnected(invoke, connId, device)
                }
            }

            override fun onDescriptorWrite(
                gatt: BluetoothGatt,
                descriptor: BluetoothGattDescriptor,
                status: Int
            ) {
                if (settled.compareAndSet(false, true)) {
                    if (status == BluetoothGatt.GATT_SUCCESS) {
                        resolveBleConnected(invoke, connId, device)
                    } else {
                        bleSessions.remove(connId)
                        gatt.close()
                        invoke.reject("BLE CCCD notification subscribe failed (status=$status)")
                    }
                }
            }

            override fun onCharacteristicChanged(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
                value: ByteArray
            ) {
                val session = activeSession ?: return
                if (characteristic.uuid == session.notifyUuid) {
                    if (!session.notifyQueue.offer(value.copyOf())) {
                        session.notifyQueue.poll()
                        session.notifyQueue.offer(value.copyOf())
                    }
                }
            }

            @Deprecated("Deprecated in API 33")
            override fun onCharacteristicChanged(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic
            ) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
                    @Suppress("DEPRECATION")
                    val bytes = characteristic.value ?: return
                    onCharacteristicChanged(gatt, characteristic, bytes)
                }
            }
        }

        device.connectGatt(activity, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
    }

    @SuppressLint("MissingPermission")
    private fun resolveBleConnected(invoke: Invoke, connId: Int, device: BluetoothDevice) {
        val ret = JSObject()
        ret.put("connection_id", connId)
        ret.put("address", device.address)
        if (device.name != null) {
            ret.put("name", device.name)
        } else {
            ret.put("name", JSONObject.NULL)
        }
        invoke.resolve(ret)
    }

    @Command
    @SuppressLint("MissingPermission")
    fun writeBleCharacteristic(invoke: Invoke) {
        val args = invoke.parseArgs(WriteBleArgs::class.java)
        val session = bleSessions[args.connection_id]
        if (session == null || session.disconnected.get()) {
            invoke.reject("BLE connection ${args.connection_id} is not connected")
            return
        }

        val payload = ByteArray(args.data.size) { i -> args.data[i].toByte() }
        val ok = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            session.gatt.writeCharacteristic(
                session.writeChar,
                payload,
                BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
            ) == android.bluetooth.BluetoothStatusCodes.SUCCESS
        } else {
            @Suppress("DEPRECATION")
            session.writeChar.writeType = BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
            @Suppress("DEPRECATION")
            session.writeChar.value = payload
            @Suppress("DEPRECATION")
            session.gatt.writeCharacteristic(session.writeChar)
        }

        if (ok) {
            invoke.resolve(JSObject())
        } else {
            invoke.reject("BLE writeCharacteristic failed for connection ${args.connection_id}")
        }
    }

    @Command
    fun readBleNotification(invoke: Invoke) {
        val args = invoke.parseArgs(ReadBleArgs::class.java)
        val session = bleSessions[args.connection_id]
        if (session == null) {
            val ret = JSObject()
            ret.put("data", JSONObject.NULL)
            ret.put("disconnected", true)
            invoke.resolve(ret)
            return
        }

        ioExecutor.execute {
            val bytes = try {
                session.notifyQueue.poll(args.timeout_ms.coerceIn(10L, 5000L), TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
                null
            }
            val ret = JSObject()
            if (bytes != null) {
                val arr = JSArray()
                for (b in bytes) {
                    arr.put(b.toInt() and 0xFF)
                }
                ret.put("data", arr)
                ret.put("disconnected", false)
            } else {
                ret.put("data", JSONObject.NULL)
                ret.put("disconnected", session.disconnected.get())
            }
            invoke.resolve(ret)
        }
    }

    @Command
    @SuppressLint("MissingPermission")
    fun disconnectBleGatt(invoke: Invoke) {
        val args = invoke.parseArgs(DisconnectBleArgs::class.java)
        val session = bleSessions.remove(args.connection_id)
        if (session != null) {
            session.disconnected.set(true)
            session.gatt.disconnect()
            session.gatt.close()
        }
        val ret = JSObject()
        ret.put("disconnected", session != null)
        invoke.resolve(ret)
    }

    // -----------------------------------------------------------------------
    // Foreground Acquisition Service
    // -----------------------------------------------------------------------

    private fun hasNotificationPermission(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            true
        }
    }

    @PermissionCallback
    private fun onNotificationPermissionResult(invoke: Invoke) {
        // Even if notification permission is denied, start the foreground service so
        // acquisition stays alive (Android simply suppresses the status-bar icon).
        launchForegroundService(invoke)
    }

    @Command
    fun startForegroundService(invoke: Invoke) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && !hasNotificationPermission()) {
            requestPermissionForAlias("notifications", invoke, "onNotificationPermissionResult")
            return
        }
        launchForegroundService(invoke)
    }

    private fun launchForegroundService(invoke: Invoke) {
        val args = invoke.parseArgs(ForegroundServiceArgs::class.java)
        val intent = Intent(activity, LuracsAcquisitionService::class.java).apply {
            action = LuracsAcquisitionService.ACTION_START
            putExtra(LuracsAcquisitionService.EXTRA_TITLE, args.title)
            putExtra(LuracsAcquisitionService.EXTRA_TEXT, args.text)
        }
        try {
            ContextCompat.startForegroundService(activity, intent)
            val ret = JSObject()
            ret.put("running", true)
            invoke.resolve(ret)
        } catch (e: Exception) {
            invoke.reject("Failed to start ForegroundService: ${e.message}")
        }
    }

    @Command
    fun updateForegroundNotification(invoke: Invoke) {
        val args = invoke.parseArgs(ForegroundServiceArgs::class.java)
        val intent = Intent(activity, LuracsAcquisitionService::class.java).apply {
            action = LuracsAcquisitionService.ACTION_UPDATE
            putExtra(LuracsAcquisitionService.EXTRA_TITLE, args.title)
            putExtra(LuracsAcquisitionService.EXTRA_TEXT, args.text)
        }
        activity.startService(intent)
        invoke.resolve(JSObject())
    }

    @Command
    fun stopForegroundService(invoke: Invoke) {
        val intent = Intent(activity, LuracsAcquisitionService::class.java).apply {
            action = LuracsAcquisitionService.ACTION_STOP
        }
        activity.stopService(intent)
        val ret = JSObject()
        ret.put("running", false)
        invoke.resolve(ret)
    }

    // -----------------------------------------------------------------------
    // Android LocationManager GPS Bridge
    // -----------------------------------------------------------------------

    private fun hasLocationPermission(): Boolean {
        return ContextCompat.checkSelfPermission(activity, Manifest.permission.ACCESS_FINE_LOCATION) ==
            PackageManager.PERMISSION_GRANTED ||
            ContextCompat.checkSelfPermission(activity, Manifest.permission.ACCESS_COARSE_LOCATION) ==
            PackageManager.PERMISSION_GRANTED
    }

    @PermissionCallback
    private fun onLocationPermissionResult(invoke: Invoke) {
        if (getPermissionState("location") == PermissionState.GRANTED || hasLocationPermission()) {
            beginGpsUpdates(invoke)
        } else {
            invoke.reject("Location permission denied by user")
        }
    }

    @Command
    fun startGps(invoke: Invoke) {
        if (!hasLocationPermission()) {
            requestPermissionForAlias("location", invoke, "onLocationPermissionResult")
            return
        }
        beginGpsUpdates(invoke)
    }

    @SuppressLint("MissingPermission")
    private fun beginGpsUpdates(invoke: Invoke) {
        val args = invoke.parseArgs(StartGpsArgs::class.java)
        val lm = activity.getSystemService(Context.LOCATION_SERVICE) as? LocationManager
        if (lm == null) {
            invoke.reject("Android LocationManager unavailable")
            return
        }

        mainHandler.post {
            try {
                activeLocationListener?.let { lm.removeUpdates(it) }

                val listener = LocationListener { location ->
                    latestGpsLocation = location
                }
                activeLocationListener = listener

                val minTimeMs = args.min_time_ms.coerceAtLeast(250L)
                val minDistM = args.min_distance_m.coerceAtLeast(0.0f)

                var subscribed = false
                if (lm.isProviderEnabled(LocationManager.GPS_PROVIDER)) {
                    lm.requestLocationUpdates(
                        LocationManager.GPS_PROVIDER,
                        minTimeMs,
                        minDistM,
                        listener,
                        Looper.getMainLooper()
                    )
                    lm.getLastKnownLocation(LocationManager.GPS_PROVIDER)?.let {
                        latestGpsLocation = it
                    }
                    subscribed = true
                }
                if (lm.isProviderEnabled(LocationManager.NETWORK_PROVIDER)) {
                    lm.requestLocationUpdates(
                        LocationManager.NETWORK_PROVIDER,
                        minTimeMs,
                        minDistM,
                        listener,
                        Looper.getMainLooper()
                    )
                    if (latestGpsLocation == null) {
                        lm.getLastKnownLocation(LocationManager.NETWORK_PROVIDER)?.let {
                            latestGpsLocation = it
                        }
                    }
                    subscribed = true
                }

                if (!subscribed) {
                    invoke.reject("No location provider enabled (enable GPS/Location in Android settings)")
                    return@post
                }

                val ret = JSObject()
                ret.put("active", true)
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to start GPS updates: ${e.message}")
            }
        }
    }

    @Command
    fun getLatestGpsFix(invoke: Invoke) {
        val loc = latestGpsLocation
        val ret = JSObject()
        if (loc != null) {
            val fix = JSObject()
            fix.put("latitude", loc.latitude)
            fix.put("longitude", loc.longitude)
            if (loc.hasAltitude()) fix.put("altitude", loc.altitude) else fix.put("altitude", JSONObject.NULL)
            if (loc.hasSpeed()) fix.put("speed_mps", loc.speed.toDouble()) else fix.put("speed_mps", JSONObject.NULL)
            if (loc.hasBearing()) fix.put("bearing", loc.bearing.toDouble()) else fix.put("bearing", JSONObject.NULL)
            if (loc.hasAccuracy()) fix.put("accuracy_m", loc.accuracy.toDouble()) else fix.put("accuracy_m", JSONObject.NULL)
            fix.put("timestamp_ms", loc.time)
            fix.put("provider", loc.provider ?: "android")
            ret.put("fix", fix)
        } else {
            ret.put("fix", JSONObject.NULL)
        }
        invoke.resolve(ret)
    }

    @Command
    @SuppressLint("MissingPermission")
    fun stopGps(invoke: Invoke) {
        val lm = activity.getSystemService(Context.LOCATION_SERVICE) as? LocationManager
        mainHandler.post {
            activeLocationListener?.let { listener ->
                lm?.removeUpdates(listener)
            }
            activeLocationListener = null
            val ret = JSObject()
            ret.put("active", false)
            invoke.resolve(ret)
        }
    }

    // --- Storage Access Framework (SAF) file I/O ---

    private val pendingSaveBytes = AtomicReference<ByteArray?>(null)

    private fun queryDocumentMetadata(uri: Uri): Pair<String, Long?> {
        var displayName = uri.lastPathSegment?.substringAfterLast('/') ?: "document"
        var sizeBytes: Long? = null
        try {
            activity.contentResolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
                null,
                null,
                null
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (nameIdx >= 0 && !cursor.isNull(nameIdx)) {
                        displayName = cursor.getString(nameIdx)
                    }
                    val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                    if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                        sizeBytes = cursor.getLong(sizeIdx)
                    }
                }
            }
        } catch (_: Exception) {
            // Fall back to URI segment if provider doesn't expose OpenableColumns.
        }
        return Pair(displayName, sizeBytes)
    }

    @Command
    fun pickFile(invoke: Invoke) {
        val args = invoke.parseArgs(PickFileArgs::class.java)
        val mime = args.mime_type.ifBlank { "*/*" }
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mime
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        }
        startActivityForResult(invoke, intent, "onPickFileResult")
    }

    @ActivityCallback
    fun onPickFileResult(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK) {
            invoke.reject("File selection cancelled")
            return
        }
        val uri = result.data?.data
        if (uri == null) {
            invoke.reject("No document URI returned")
            return
        }
        try {
            activity.contentResolver.takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION
            )
        } catch (_: SecurityException) {
            // Not all document providers support persistable grants; transient grant still works.
        }

        val (displayName, sizeBytes) = queryDocumentMetadata(uri)
        val resolvedMime = activity.contentResolver.getType(uri)

        val ret = JSObject()
        ret.put("uri", uri.toString())
        ret.put("display_name", displayName)
        if (sizeBytes != null) ret.put("size_bytes", sizeBytes) else ret.put("size_bytes", JSONObject.NULL)
        if (resolvedMime != null) ret.put("mime_type", resolvedMime) else ret.put("mime_type", JSONObject.NULL)
        invoke.resolve(ret)
    }

    @Command
    fun copyContentUriToPath(invoke: Invoke) {
        val args = invoke.parseArgs(CopyContentUriArgs::class.java)
        if (args.uri.isBlank() || args.dest_path.isBlank()) {
            invoke.reject("uri and dest_path are required")
            return
        }
        bleExecutor.execute {
            try {
                val uri = Uri.parse(args.uri)
                val destFile = File(args.dest_path)
                destFile.parentFile?.mkdirs()

                val input = activity.contentResolver.openInputStream(uri)
                    ?: throw IllegalStateException("Unable to open input stream for $uri")

                var totalCopied = 0L
                input.use { src ->
                    FileOutputStream(destFile).use { dst ->
                        val buf = ByteArray(64 * 1024)
                        while (true) {
                            val n = src.read(buf)
                            if (n <= 0) break
                            dst.write(buf, 0, n)
                            totalCopied += n.toLong()
                        }
                        dst.flush()
                    }
                }

                val ret = JSObject()
                ret.put("dest_path", destFile.absolutePath)
                ret.put("bytes_copied", totalCopied)
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to copy SAF URI: ${e.message}")
            }
        }
    }

    @Command
    fun saveFileWithSaf(invoke: Invoke) {
        val args = invoke.parseArgs(SaveFileWithSafArgs::class.java)
        val mime = args.mime_type.ifBlank { "application/octet-stream" }
        val suggested = args.suggested_name.ifBlank { "luracs-export.txt" }
        pendingSaveBytes.set(args.content.toByteArray(Charsets.UTF_8))

        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mime
            putExtra(Intent.EXTRA_TITLE, suggested)
        }
        startActivityForResult(invoke, intent, "onSaveFileResult")
    }

    @ActivityCallback
    fun onSaveFileResult(invoke: Invoke, result: ActivityResult) {
        val payload = pendingSaveBytes.getAndSet(null)
        if (result.resultCode != Activity.RESULT_OK) {
            invoke.reject("Save cancelled")
            return
        }
        val uri = result.data?.data
        if (uri == null || payload == null) {
            invoke.reject("No destination URI returned")
            return
        }

        bleExecutor.execute {
            try {
                val out = activity.contentResolver.openOutputStream(uri, "wt")
                    ?: throw IllegalStateException("Unable to open output stream for $uri")
                out.use { stream ->
                    stream.write(payload)
                    stream.flush()
                }
                val (displayName, _) = queryDocumentMetadata(uri)
                val ret = JSObject()
                ret.put("uri", uri.toString())
                ret.put("display_name", displayName)
                ret.put("bytes_written", payload.size.toLong())
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to write SAF document: ${e.message}")
            }
        }
    }
}
