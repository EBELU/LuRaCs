package com.luracs.android.plugin.service

import android.Manifest
import android.app.Activity
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.content.ContextCompat
import app.tauri.annotation.InvokeArg
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import com.luracs.android.plugin.LuracsAcquisitionService
import com.luracs.android.plugin.PermissionCallbackId
import com.luracs.android.plugin.PluginHost

@InvokeArg
class ForegroundServiceArgs {
    var title: String = "LuRaCs Acquiring"
    var text: String = "Live spectrum acquisition active"
}

internal class ForegroundServiceController(
    private val activity: Activity,
    private val host: PluginHost
) {

    private fun hasNotificationPermission(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) ==
                PackageManager.PERMISSION_GRANTED
        } else {
            true
        }
    }

    fun start(invoke: Invoke) {
        // Launch the foreground service immediately without blocking the 20 Hz Rust runtime
        // ticker on Android 13+'s POST_NOTIFICATIONS runtime dialog (Android permits
        // startForegroundService/startForeground without POST_NOTIFICATIONS).
        launchForegroundService(invoke)
    }

    fun onNotificationPermissionResult(invoke: Invoke) {
        // Even if notification permission is denied, start the foreground service so
        // acquisition stays alive (Android simply suppresses the status-bar icon).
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
            LuracsAcquisitionService.isForegroundActive = true
            ContextCompat.startForegroundService(activity, intent)
            val ret = JSObject()
            ret.put("running", true)
            invoke.resolve(ret)
        } catch (e: Exception) {
            LuracsAcquisitionService.isForegroundActive = false
            invoke.reject("Failed to start ForegroundService: ${e.message}")
        }
    }

    fun updateNotification(invoke: Invoke) {
        val args = invoke.parseArgs(ForegroundServiceArgs::class.java)
        if (!LuracsAcquisitionService.isForegroundActive) {
            invoke.resolve(JSObject())
            return
        }
        try {
            LuracsAcquisitionService.ensureChannel(activity)
            val nm = activity.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            val notification = LuracsAcquisitionService.buildAcquisitionNotification(
                activity,
                args.title,
                args.text
            )
            nm?.notify(LuracsAcquisitionService.NOTIFICATION_ID, notification)
        } catch (_: Exception) {
            // Best-effort notification update while active; never crash backgrounded acquisition.
        }
        invoke.resolve(JSObject())
    }

    fun stop(invoke: Invoke) {
        LuracsAcquisitionService.isForegroundActive = false
        val intent = Intent(activity, LuracsAcquisitionService::class.java).apply {
            action = LuracsAcquisitionService.ACTION_STOP
        }
        try {
            activity.stopService(intent)
        } catch (_: Exception) {
            // Service was already stopped.
        }
        val ret = JSObject()
        ret.put("running", false)
        invoke.resolve(ret)
    }
}
