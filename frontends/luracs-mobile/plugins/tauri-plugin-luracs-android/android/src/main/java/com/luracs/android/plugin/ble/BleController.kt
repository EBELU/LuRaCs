package com.luracs.android.plugin.ble

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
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
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import androidx.core.content.ContextCompat
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import com.luracs.android.plugin.PermissionCallbackId
import com.luracs.android.plugin.PluginHost
import org.json.JSONObject
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutorService
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

internal class BleController(
    private val activity: Activity,
    private val mainHandler: Handler,
    private val ioExecutor: ExecutorService,
    private val host: PluginHost
) {

    private val bleSessions = ConcurrentHashMap<Int, BleSession>()
    private val bleConnSeq = AtomicInteger(1)
    private val seenBleDevices = ConcurrentHashMap<String, BluetoothDevice>()

    private fun hasBluetoothConnectPermission(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            ContextCompat.checkSelfPermission(activity, Manifest.permission.BLUETOOTH_CONNECT) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            true
        }
    }

    private fun hasBluetoothScanPermission(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            ContextCompat.checkSelfPermission(activity, Manifest.permission.BLUETOOTH_SCAN) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            ContextCompat.checkSelfPermission(activity, Manifest.permission.ACCESS_FINE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED
        }
    }

    private fun hasBlePermissions(): Boolean =
        hasBluetoothConnectPermission() && hasBluetoothScanPermission()

    private fun blePermissionAlias(): String =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) "ble" else "location"

    fun scanDevices(invoke: Invoke) {
        if (!hasBlePermissions()) {
            host.requestPermission(blePermissionAlias(), invoke, PermissionCallbackId.BLE_SCAN)
            return
        }
        performBleScan(invoke)
    }

    fun onScanPermissionResult(invoke: Invoke) {
        if (host.isPermissionGranted(blePermissionAlias()) || hasBlePermissions()) {
            performBleScan(invoke)
        } else {
            invoke.reject("Bluetooth permissions denied by user")
        }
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

    fun connectGatt(invoke: Invoke) {
        if (!hasBlePermissions()) {
            host.requestPermission(blePermissionAlias(), invoke, PermissionCallbackId.BLE_CONNECT)
            return
        }
        performConnectGatt(invoke)
    }

    fun onConnectPermissionResult(invoke: Invoke) {
        if (!hasBluetoothConnectPermission()) {
            invoke.reject("Bluetooth connect permission denied by user")
            return
        }
        performConnectGatt(invoke)
    }

    @SuppressLint("MissingPermission")
    private fun performConnectGatt(invoke: Invoke) {
        if (!hasBluetoothConnectPermission()) {
            invoke.reject("BLUETOOTH_CONNECT permission is required")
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

        val cached = try {
            findCachedBleDevice(adapter, args.target_name)
        } catch (e: SecurityException) {
            invoke.reject("BLE connect SecurityException reading cached devices: ${e.message}")
            return
        }
        if (cached != null) {
            connectGattToDevice(cached, writeUuid, notifyUuid, invoke)
            return
        }

        if (!hasBluetoothScanPermission()) {
            invoke.reject("Bluetooth scan permission denied; cannot discover '${args.target_name}'")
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
                val name = try {
                    result.scanRecord?.deviceName ?: dev.name ?: ""
                } catch (_: SecurityException) {
                    result.scanRecord?.deviceName ?: ""
                }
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

        try {
            scanner.startScan(callback)
        } catch (e: SecurityException) {
            invoke.reject("BLE discovery scan SecurityException: ${e.message}")
            return
        }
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

        var gattRef: BluetoothGatt? = null
        val connectTimeout = Runnable {
            if (settled.compareAndSet(false, true)) {
                bleSessions.remove(connId)
                seenBleDevices.remove(device.address)
                try {
                    gattRef?.disconnect()
                    gattRef?.close()
                } catch (_: Exception) {
                    // Best-effort cleanup on timeout
                }
                invoke.reject("BLE GATT connection timed out for ${device.address}")
            }
        }
        mainHandler.postDelayed(connectTimeout, 12_000L)

        host.runOnMainThread {
            try {
                gattRef = device.connectGatt(activity, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
            } catch (e: SecurityException) {
                mainHandler.removeCallbacks(connectTimeout)
                bleSessions.remove(connId)
                if (settled.compareAndSet(false, true)) {
                    invoke.reject("BLE connectGatt SecurityException: ${e.message}")
                }
            }
        }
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

    @SuppressLint("MissingPermission")
    fun writeCharacteristic(invoke: Invoke) {
        val args = invoke.parseArgs(WriteBleArgs::class.java)
        val session = bleSessions[args.connection_id]
        if (session == null || session.disconnected.get()) {
            invoke.reject("BLE connection ${args.connection_id} is not connected")
            return
        }

        val payload = ByteArray(args.data.size) { i -> args.data[i].toByte() }
        val ok = synchronized(session) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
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
        }

        if (ok) {
            invoke.resolve(JSObject())
        } else {
            invoke.reject("BLE writeCharacteristic failed for connection ${args.connection_id}")
        }
    }

    fun readNotification(invoke: Invoke) {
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

    @SuppressLint("MissingPermission")
    fun disconnectGatt(invoke: Invoke) {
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
}
