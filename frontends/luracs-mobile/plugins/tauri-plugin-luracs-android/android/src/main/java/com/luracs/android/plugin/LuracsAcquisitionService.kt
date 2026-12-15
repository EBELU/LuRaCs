package com.luracs.android.plugin

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

/**
 * Foreground service keeping the shared Rust/Tokio process alive during
 * screen-off or background radiation spectroscopy & GPS mapping.
 */
class LuracsAcquisitionService : Service() {

    companion object {
        const val CHANNEL_ID = "luracs_acquisition"
        const val NOTIFICATION_ID = 4201
        const val ACTION_START = "com.luracs.android.ACTION_START_ACQUISITION"
        const val ACTION_UPDATE = "com.luracs.android.ACTION_UPDATE_ACQUISITION"
        const val ACTION_STOP = "com.luracs.android.ACTION_STOP_ACQUISITION"
        const val EXTRA_TITLE = "title"
        const val EXTRA_TEXT = "text"

        private const val WAKELOCK_TIMEOUT_MS = 6 * 60 * 60 * 1000L
        private const val WAKELOCK_RENEWAL_INTERVAL_MS = 4 * 60 * 60 * 1000L

        @Volatile
        internal var isForegroundActive: Boolean = false

        internal fun ensureChannel(context: Context) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val channel = NotificationChannel(
                    CHANNEL_ID,
                    "LuRaCs Acquisition",
                    NotificationManager.IMPORTANCE_LOW
                ).apply {
                    description = "Persistent notification while acquiring spectra or GPS tracks"
                    setShowBadge(false)
                }
                val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
                nm?.createNotificationChannel(channel)
            }
        }

        internal fun buildAcquisitionNotification(
            context: Context,
            title: String,
            text: String
        ): Notification {
            val launchIntent = context.packageManager.getLaunchIntentForPackage(context.packageName)
            val pendingIntent = if (launchIntent != null) {
                PendingIntent.getActivity(
                    context,
                    0,
                    launchIntent,
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
                )
            } else {
                null
            }

            return NotificationCompat.Builder(context, CHANNEL_ID)
                .setContentTitle(title)
                .setContentText(text)
                .setSmallIcon(android.R.drawable.ic_menu_compass)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(pendingIntent)
                .build()
        }

        internal fun buildFallbackServiceTypes(preferredType: Int, sdkInt: Int): List<Int> {
            val candidates = ArrayList<Int>(3)
            if (preferredType != 0) {
                candidates.add(preferredType)
            }
            if (sdkInt >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                val withoutConnectedDevice =
                    preferredType and ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE.inv()
                if (withoutConnectedDevice != 0 &&
                    withoutConnectedDevice != preferredType &&
                    withoutConnectedDevice != ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
                ) {
                    candidates.add(withoutConnectedDevice)
                }
            }
            if (!candidates.contains(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)) {
                candidates.add(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            }
            return candidates
        }
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private var wakeLock: PowerManager.WakeLock? = null

    @Volatile
    private var isServiceRunning = false

    private val wakeLockRenewalRunnable = object : Runnable {
        override fun run() {
            if (!isServiceRunning) return
            acquireOrRenewWakeLock()
            mainHandler.postDelayed(this, WAKELOCK_RENEWAL_INTERVAL_MS)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                releaseWakeLockAndCancelRenewal()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            ACTION_UPDATE -> {
                if (!isForegroundActive || !isServiceRunning) {
                    releaseWakeLockAndCancelRenewal()
                    stopSelf(startId)
                    return START_NOT_STICKY
                }
                val title = intent.getStringExtra(EXTRA_TITLE) ?: "LuRaCs Acquiring"
                val text = intent.getStringExtra(EXTRA_TEXT) ?: "Detector acquisition active"
                val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
                nm?.notify(NOTIFICATION_ID, buildAcquisitionNotification(this, title, text))
                return START_STICKY
            }
            else -> {
                isServiceRunning = true
                isForegroundActive = true
                acquireOrRenewWakeLock()
                scheduleWakeLockRenewal()
                val title = intent?.getStringExtra(EXTRA_TITLE) ?: "LuRaCs Acquiring"
                val text = intent?.getStringExtra(EXTRA_TEXT) ?: "Live spectrum acquisition active"
                val notification = buildAcquisitionNotification(this, title, text)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    startForegroundWithFallback(notification)
                } else {
                    startForeground(NOTIFICATION_ID, notification)
                }
                return START_STICKY
            }
        }
    }

    override fun onDestroy() {
        releaseWakeLockAndCancelRenewal()
        super.onDestroy()
    }

    private fun acquireOrRenewWakeLock() {
        val wl = wakeLock ?: run {
            val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
            pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "LuRaCs::AcquisitionWakeLock")?.apply {
                setReferenceCounted(false)
            }?.also { wakeLock = it }
        }
        wl?.acquire(WAKELOCK_TIMEOUT_MS)
    }

    private fun scheduleWakeLockRenewal() {
        mainHandler.removeCallbacks(wakeLockRenewalRunnable)
        mainHandler.postDelayed(wakeLockRenewalRunnable, WAKELOCK_RENEWAL_INTERVAL_MS)
    }

    private fun releaseWakeLockAndCancelRenewal() {
        isForegroundActive = false
        isServiceRunning = false
        mainHandler.removeCallbacks(wakeLockRenewalRunnable)
        wakeLock?.let { wl ->
            if (wl.isHeld) {
                wl.release()
            }
        }
        wakeLock = null
    }

    private fun startForegroundWithFallback(notification: Notification) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, notification)
            return
        }
        val candidates = buildFallbackServiceTypes(computeServiceType(), Build.VERSION.SDK_INT)
        for (i in candidates.indices) {
            val serviceType = candidates[i]
            val isLast = i == candidates.lastIndex
            try {
                startForeground(NOTIFICATION_ID, notification, serviceType)
                return
            } catch (e: SecurityException) {
                if (isLast) throw e
            } catch (e: IllegalArgumentException) {
                if (isLast) throw e
            }
        }
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        releaseWakeLockAndCancelRenewal()
        try {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } catch (_: Exception) {
            // Already stopped.
        }
        stopSelf(startId)
    }

    private fun computeServiceType(): Int {
        var mask = 0
        val hasLocation = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.ACCESS_FINE_LOCATION
        ) == PackageManager.PERMISSION_GRANTED || ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.ACCESS_COARSE_LOCATION
        ) == PackageManager.PERMISSION_GRANTED
        if (hasLocation) {
            mask = mask or ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val hasBtConnect = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.BLUETOOTH_CONNECT
            ) == PackageManager.PERMISSION_GRANTED
            val hasUsbHost = packageManager.hasSystemFeature(PackageManager.FEATURE_USB_HOST)
            if (hasBtConnect || hasUsbHost) {
                mask = mask or ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
            }
        }
        // Only fall back to DATA_SYNC when neither CONNECTED_DEVICE nor LOCATION applies,
        // avoiding Android 15/16's 6-hour dataSync timeout during long hardware acquisitions.
        if (mask == 0) {
            mask = ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        }
        return mask
    }
}
