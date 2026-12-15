package com.luracs.android.plugin

import android.content.pm.ServiceInfo
import android.os.Build
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class LuracsAcquisitionServiceTest {

    @Test
    fun connectedDeviceOnlyFallsBackDirectlyToDataSyncWithoutTypeNone() {
        val types = LuracsAcquisitionService.buildFallbackServiceTypes(
            preferredType = ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
            sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE
        )

        assertFalse(
            "Fallback list must never contain FOREGROUND_SERVICE_TYPE_NONE (0)",
            types.contains(0)
        )
        assertEquals(
            listOf(
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            ),
            types
        )
    }

    @Test
    fun locationAndConnectedDeviceFallsBackThroughLocationThenDataSync() {
        val preferred = ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION or
            ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
        val types = LuracsAcquisitionService.buildFallbackServiceTypes(
            preferredType = preferred,
            sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE
        )

        assertEquals(
            listOf(
                preferred,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            ),
            types
        )
    }

    @Test
    fun locationOnlyFallsBackToDataSync() {
        val types = LuracsAcquisitionService.buildFallbackServiceTypes(
            preferredType = ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION,
            sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE
        )

        assertEquals(
            listOf(
                ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
            ),
            types
        )
    }

    @Test
    fun dataSyncOnlyDoesNotDuplicate() {
        val types = LuracsAcquisitionService.buildFallbackServiceTypes(
            preferredType = ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
            sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE
        )

        assertEquals(
            listOf(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC),
            types
        )
    }

    @Test
    fun zeroPreferredTypeStillResolvesToDataSync() {
        val types = LuracsAcquisitionService.buildFallbackServiceTypes(
            preferredType = 0,
            sdkInt = Build.VERSION_CODES.UPSIDE_DOWN_CAKE
        )

        assertEquals(
            listOf(ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC),
            types
        )
    }
}
