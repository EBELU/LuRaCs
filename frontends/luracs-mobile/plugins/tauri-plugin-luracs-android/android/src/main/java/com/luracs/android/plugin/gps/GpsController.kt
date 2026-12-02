package com.luracs.android.plugin.gps

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.os.Handler
import android.os.Looper
import androidx.core.content.ContextCompat
import app.tauri.annotation.InvokeArg
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import com.luracs.android.plugin.PermissionCallbackId
import com.luracs.android.plugin.PluginHost
import org.json.JSONObject

@InvokeArg
class StartGpsArgs {
    var min_time_ms: Long = 1000L
    var min_distance_m: Float = 0.0f
}

internal class GpsController(
    private val activity: Activity,
    private val mainHandler: Handler,
    private val host: PluginHost
) {

    @Volatile
    private var latestGpsLocation: Location? = null
    private var activeLocationListener: LocationListener? = null

    private fun hasLocationPermission(): Boolean {
        return ContextCompat.checkSelfPermission(activity, Manifest.permission.ACCESS_FINE_LOCATION) ==
            PackageManager.PERMISSION_GRANTED ||
            ContextCompat.checkSelfPermission(activity, Manifest.permission.ACCESS_COARSE_LOCATION) ==
            PackageManager.PERMISSION_GRANTED
    }

    fun start(invoke: Invoke) {
        if (!hasLocationPermission()) {
            host.requestPermission("location", invoke, PermissionCallbackId.LOCATION)
            return
        }
        beginGpsUpdates(invoke)
    }

    fun onLocationPermissionResult(invoke: Invoke) {
        if (host.isPermissionGranted("location") || hasLocationPermission()) {
            beginGpsUpdates(invoke)
        } else {
            invoke.reject("Location permission denied by user")
        }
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

    fun getLatestFix(invoke: Invoke) {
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

    @SuppressLint("MissingPermission")
    fun stop(invoke: Invoke) {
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
}
