package com.luracs.android.plugin.ble

import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCharacteristic
import app.tauri.annotation.InvokeArg
import java.util.UUID
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean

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

internal val CCCD_UUID: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")

internal class BleSession(
    val gatt: BluetoothGatt,
    val writeChar: BluetoothGattCharacteristic,
    val notifyUuid: UUID
) {
    val notifyQueue = LinkedBlockingQueue<ByteArray>(256)
    val disconnected = AtomicBoolean(false)
}
