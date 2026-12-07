package com.luracs.android.plugin

import android.Manifest
import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import app.tauri.Logger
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
import com.luracs.android.plugin.ble.BleController
import com.luracs.android.plugin.gps.GpsController
import com.luracs.android.plugin.saf.ImportedSafFileData
import com.luracs.android.plugin.saf.SafController
import com.luracs.android.plugin.service.ForegroundServiceController
import com.luracs.android.plugin.usb.UsbController
import org.json.JSONObject
import java.util.LinkedHashSet
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

@InvokeArg
class PingArgs {
    var value: String? = null
}

private data class UsbAttachmentEventData(
    val attached: Boolean,
    val vendorId: Int,
    val productId: Int,
    val deviceName: String,
    val productName: String?,
    val isSupportedDetector: Boolean
) {
    fun toJSObject(): JSObject {
        val obj = JSObject()
        obj.put("attached", attached)
        obj.put("vendorId", vendorId)
        obj.put("productId", productId)
        obj.put("deviceName", deviceName)
        if (productName != null) {
            obj.put("productName", productName)
        } else {
            obj.put("productName", JSONObject.NULL)
        }
        obj.put("isSupportedDetector", isSupportedDetector)
        return obj
    }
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
class LuracsAndroidPlugin(private val pluginActivity: Activity) : Plugin(pluginActivity) {

    companion object {
        private const val INTENT_IMPORTS_DIR = "intent_imports"
        private const val EXTRA_INTENT_CONSUMED = "com.luracs.android.INTENT_CONSUMED"
        private const val VID_STM_RADIACODE = 0x0483
        private const val VID_ORTEC_DIGIBASE = 0x0A2D
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newCachedThreadPool()
    private val intentImportExecutor = Executors.newSingleThreadExecutor()

    private val initialized = AtomicBoolean(false)
    private val inFlightIntentImports = AtomicInteger(0)
    private val usbReceiverRef = AtomicReference<BroadcastReceiver?>(null)
    private val pendingOpenedFiles = ConcurrentLinkedQueue<ImportedSafFileData>()
    private val pendingUsbEvents = ConcurrentLinkedQueue<UsbAttachmentEventData>()

    private val host: PluginHost = object : PluginHost {
        override fun requestPermission(alias: String, invoke: Invoke, callback: PermissionCallbackId) {
            runOnMainThread {
                try {
                    requestPermissionForAlias(alias, invoke, callback.methodName)
                } catch (e: Exception) {
                    invoke.reject("Failed to request permission '$alias': ${e.message}")
                }
            }
        }

        override fun isPermissionGranted(alias: String): Boolean =
            getPermissionState(alias) == PermissionState.GRANTED

        override fun launchActivityForResult(invoke: Invoke, intent: Intent, callback: ActivityCallbackId) {
            runOnMainThread {
                try {
                    startActivityForResult(invoke, intent, callback.methodName)
                } catch (e: Exception) {
                    invoke.reject("Failed to launch activity '${callback.methodName}': ${e.message}")
                }
            }
        }

        override fun runOnMainThread(action: () -> Unit) {
            if (Looper.myLooper() == Looper.getMainLooper()) {
                action()
            } else {
                mainHandler.post(action)
            }
        }
    }

    private val usb = UsbController(pluginActivity)
    private val ble = BleController(pluginActivity, mainHandler, ioExecutor, host)
    private val foregroundService = ForegroundServiceController(pluginActivity, host)
    private val gps = GpsController(pluginActivity, mainHandler, host)
    private val saf = SafController(pluginActivity, ioExecutor, host)

    override fun load(webView: WebView) {
        super.load(webView)
        if (!initialized.compareAndSet(false, true)) {
            return
        }
        registerUsbAttachmentReceiver()
        pluginActivity.intent?.let { initialIntent ->
            captureIncomingIntent(initialIntent)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        captureIncomingIntent(intent)
    }

    override fun onDestroy(activity: AppCompatActivity) {
        if (activity !== pluginActivity) {
            super.onDestroy(activity)
            return
        }
        unregisterUsbAttachmentReceiver()
        initialized.set(false)
        intentImportExecutor.shutdown()
        if (!LuracsAcquisitionService.isForegroundActive) {
            ioExecutor.shutdown()
        }
        super.onDestroy(activity)
    }

    private fun registerUsbAttachmentReceiver() {
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                val action = intent?.action ?: return
                val attached = when (action) {
                    UsbManager.ACTION_USB_DEVICE_ATTACHED -> true
                    UsbManager.ACTION_USB_DEVICE_DETACHED -> false
                    else -> return
                }
                val device = IntentCompat.getParcelableExtra(
                    intent,
                    UsbManager.EXTRA_DEVICE,
                    UsbDevice::class.java
                ) ?: return
                val vendorId = device.vendorId and 0xFFFF
                val productId = device.productId and 0xFFFF
                val isSupported =
                    vendorId == VID_STM_RADIACODE || vendorId == VID_ORTEC_DIGIBASE
                val productName = try {
                    device.productName
                } catch (_: SecurityException) {
                    null
                }
                pendingUsbEvents.offer(
                    UsbAttachmentEventData(
                        attached = attached,
                        vendorId = vendorId,
                        productId = productId,
                        deviceName = device.deviceName ?: "",
                        productName = productName,
                        isSupportedDetector = isSupported
                    )
                )
            }
        }

        val previous = usbReceiverRef.getAndSet(receiver)
        if (previous != null) {
            try {
                pluginActivity.unregisterReceiver(previous)
            } catch (_: IllegalArgumentException) {
            }
        }

        val filter = IntentFilter().apply {
            addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
            addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
        }
        ContextCompat.registerReceiver(
            pluginActivity,
            receiver,
            filter,
            ContextCompat.RECEIVER_NOT_EXPORTED
        )
    }

    private fun unregisterUsbAttachmentReceiver() {
        val receiver = usbReceiverRef.getAndSet(null) ?: return
        try {
            pluginActivity.unregisterReceiver(receiver)
        } catch (_: IllegalArgumentException) {
            // Receiver was already unregistered.
        }
    }

    private fun captureIncomingIntent(intent: Intent) {
        if ((intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) {
            return
        }
        if (intent.getBooleanExtra(EXTRA_INTENT_CONSUMED, false)) {
            return
        }
        val uris = extractIntentFileUris(intent)
        if (uris.isEmpty()) {
            return
        }
        intent.putExtra(EXTRA_INTENT_CONSUMED, true)
        inFlightIntentImports.incrementAndGet()
        try {
            intentImportExecutor.execute {
                try {
                    for (uri in uris) {
                        try {
                            val imported = saf.importUriToCacheSubdir(uri, INTENT_IMPORTS_DIR)
                            pendingOpenedFiles.offer(imported)
                        } catch (e: Exception) {
                            Logger.error(
                                getLogTag(),
                                "Failed to stage incoming intent URI $uri: ${e.message}",
                                e
                            )
                        }
                    }
                } finally {
                    inFlightIntentImports.decrementAndGet()
                }
            }
        } catch (_: RejectedExecutionException) {
            inFlightIntentImports.decrementAndGet()
        }
    }

    private fun extractIntentFileUris(intent: Intent): Set<Uri> {
        val uris = LinkedHashSet<Uri>()
        when (intent.action) {
            Intent.ACTION_VIEW -> {
                intent.data?.let { uris.add(it) }
                intent.clipData?.let { clip ->
                    for (i in 0 until clip.itemCount) {
                        clip.getItemAt(i)?.uri?.let { uris.add(it) }
                    }
                }
            }
            Intent.ACTION_SEND -> {
                IntentCompat.getParcelableExtra(
                    intent,
                    Intent.EXTRA_STREAM,
                    Uri::class.java
                )?.let { uris.add(it) }
                if (uris.isEmpty()) {
                    intent.clipData?.let { clip ->
                        for (i in 0 until clip.itemCount) {
                            clip.getItemAt(i)?.uri?.let { uris.add(it) }
                        }
                    }
                }
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                IntentCompat.getParcelableArrayListExtra(
                    intent,
                    Intent.EXTRA_STREAM,
                    Uri::class.java
                )?.forEach { uris.add(it) }
                if (uris.isEmpty()) {
                    intent.clipData?.let { clip ->
                        for (i in 0 until clip.itemCount) {
                            clip.getItemAt(i)?.uri?.let { uris.add(it) }
                        }
                    }
                }
            }
        }
        return uris
    }

    private fun resolveDrainedEvents(invoke: Invoke) {
        val openedFilesArray = JSArray()
        while (true) {
            val item = pendingOpenedFiles.poll() ?: break
            openedFilesArray.put(item.toJSObject())
        }

        val usbEventsArray = JSArray()
        while (true) {
            val ev = pendingUsbEvents.poll() ?: break
            usbEventsArray.put(ev.toJSObject())
        }

        val ret = JSObject()
        ret.put("openedFiles", openedFilesArray)
        ret.put("usbEvents", usbEventsArray)
        invoke.resolve(ret)
    }

    @Command
    fun ping(invoke: Invoke) {
        val args = invoke.parseArgs(PingArgs::class.java)
        val value = args.value ?: ""
        val ret = JSObject()
        ret.put("value", "kotlin-pong: $value")
        invoke.resolve(ret)
    }

    @Command
    fun drainPendingEvents(invoke: Invoke) {
        if (inFlightIntentImports.get() > 0) {
            try {
                intentImportExecutor.execute {
                    resolveDrainedEvents(invoke)
                }
                return
            } catch (_: RejectedExecutionException) {
                // Executor shut down during teardown; resolve any already-queued items immediately.
            }
        }
        resolveDrainedEvents(invoke)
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

    @PermissionCallback
    private fun onConnectBlePermissionResult(invoke: Invoke) = ble.onConnectPermissionResult(invoke)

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

    // --- Storage Access Framework (SAF) & Share Sheet ---

    @Command
    fun pickFile(invoke: Invoke) = saf.pickFile(invoke)

    @ActivityCallback
    fun onPickFileResult(invoke: Invoke, result: ActivityResult) =
        saf.onPickFileResult(invoke, result)

    @Command
    fun pickMultipleFiles(invoke: Invoke) = saf.pickMultipleFiles(invoke)

    @ActivityCallback
    fun onPickMultipleFilesResult(invoke: Invoke, result: ActivityResult) =
        saf.onPickMultipleFilesResult(invoke, result)

    @Command
    fun copyContentUriToPath(invoke: Invoke) = saf.copyContentUriToPath(invoke)

    @Command
    fun saveFileWithSaf(invoke: Invoke) = saf.saveFileWithSaf(invoke)

    @ActivityCallback
    fun onSaveFileResult(invoke: Invoke, result: ActivityResult) =
        saf.onSaveFileResult(invoke, result)

    @Command
    fun exportFileToSaf(invoke: Invoke) = saf.exportFileToSaf(invoke)

    @ActivityCallback
    fun onExportFileResult(invoke: Invoke, result: ActivityResult) =
        saf.onExportFileResult(invoke, result)

    @Command
    fun shareFiles(invoke: Invoke) = saf.shareFiles(invoke)
}
