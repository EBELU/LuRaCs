import {
  core,
  type CoreEventBatchDto,
  type CoreEventDto,
  type Unsubscribe,
} from '$lib/bridge';
import { appStore, applyThemeTokens } from './app.svelte';
import { devicesStore } from './devices.svelte';
import { libraryStore } from './library.svelte';
import { mapStore } from './map.svelte';
import { measureStore } from './measure.svelte';
import { nuclidesStore } from './nuclides.svelte';
import { roisStore } from './rois.svelte';
import { spectraStore } from './spectra.svelte';
import { spectrogramStore } from './spectrogram.svelte';

export { appStore, applyThemeTokens, type ConfirmModalState, type MobileSheet, type MobileTab, type ToastItem, type ToastKind } from './app.svelte';
export { devicesStore } from './devices.svelte';
export { spectraStore, type SpectrumBufferEntry } from './spectra.svelte';
export { roisStore } from './rois.svelte';
export { spectrogramStore } from './spectrogram.svelte';
export {
  measureStore,
  type MeasurementChannelState,
  type MeasurementPhase,
  type MeasurementRunState,
} from './measure.svelte';
export { mapStore } from './map.svelte';
export { nuclidesStore } from './nuclides.svelte';
export { libraryStore, type LibraryCategory } from './library.svelte';

function dispatchCoreEvent(event: CoreEventDto, refreshFlags: {
  devices: boolean;
  spectra: boolean;
  library: boolean;
}): void {
  switch (event.type) {
    case 'deviceWrapped':
    case 'deviceConnected':
      refreshFlags.devices = true;
      break;
    case 'deviceStateUpdated':
      devicesStore.updateDeviceState(event.name, event.state);
      break;
    case 'deviceRemoved':
      devicesStore.removeDevice(event.name);
      break;
    case 'deviceError':
      appStore.pushToast(event.error, 'error', event.name);
      break;
    case 'realTimeUpdated':
      devicesStore.updateRealTime(event.name, event.data);
      measureStore.ingestRealTime(event.name, event.data);
      break;
    case 'statusUpdated':
      devicesStore.updateStatus(event.name, event.data);
      break;
    case 'realTimeBuffersUpdated':
      devicesStore.updateRealTimeBuffers(event.name, event.cps, event.dr);
      break;
    case 'acquisitionStateChanged':
      devicesStore.setAcquisitionState(event.acquiring);
      break;
    case 'bluetoothFound':
      devicesStore.setDiscoveredBle(event.devices);
      break;
    case 'bluetoothError':
      appStore.pushToast(event.message, 'error', 'Bluetooth');
      break;
    case 'gpsConnection':
      mapStore.setGpsConnection(event.connected);
      break;
    case 'gpsUpdated':
      mapStore.updateGpsFix(event.fix);
      break;
    case 'deviceGpsUpdated':
      mapStore.updateDeviceGpsFix(event.name, event.fix);
      break;
    case 'gpsError':
      appStore.pushToast(event.message, 'error', event.title);
      break;
    case 'spectrumCreated':
    case 'spectrumUpdated':
    case 'spectrumRenamed':
    case 'backgroundRemoved':
    case 'colorUpdated':
      refreshFlags.spectra = true;
      break;
    case 'spectrumRemoved':
      spectraStore.removeSpectrumLocal(event.name);
      break;
    case 'visibilityChanged':
      spectraStore.updateVisibilityLocal(event.name, event.visible);
      break;
    case 'roiCreated':
      refreshFlags.spectra = true;
      break;
    case 'roiUpdated':
      roisStore.upsertRoiLocal(event.roi);
      break;
    case 'roiDeleted':
      roisStore.removeRoiLocal(event.tag);
      break;
    case 'roiCpsChanged':
      roisStore.isCps = event.isCps;
      spectraStore.isCps = event.isCps;
      break;
    case 'roiBkgSubChanged':
      roisStore.isBkgSub = event.isBkgSub;
      spectraStore.isBkgSub = event.isBkgSub;
      break;
    case 'spectrumFitCurvesUpdated':
      roisStore.setFitCurvesLocal(event.spectrum, event.fitCurves);
      spectraStore.updateFitCurvesLocal(event.spectrum, event.fitCurves);
      break;
    case 'spectrogramStarted':
      break;
    case 'spectrogramClosed':
      spectrogramStore.removeSummaryLocal(event.name);
      break;
    case 'spectrogramDequeResized':
      break;
    case 'spectrogramUpdated':
      spectrogramStore.upsertSummaryLocal(event.summary);
      break;
    case 'spectrogramRoiAdded':
    case 'spectrogramRoiUpdated':
      spectrogramStore.upsertRoiLocal(event.roi);
      break;
    case 'spectrogramRoiRemoved':
      spectrogramStore.removeRoiLocal(event.roi.tag);
      break;
    case 'spectrogramRoiCountsUpdated':
      spectrogramStore.updateRoiCountsLocal(event.loggerName, event.counts);
      break;
    case 'mapBufferUpdated':
      mapStore.updateMappingBuffer(event.buffer);
      break;
    case 'libraryIndexUpdated':
      refreshFlags.library = true;
      break;
    case 'ioStatus':
      appStore.pushToast(event.message, 'info');
      break;
    case 'ioError':
      appStore.pushToast(event.message, 'error', event.title);
      break;
    case 'themeChanged':
      appStore.setThemeTokens(event.theme);
      break;
    case 'nuclideTrackingChanged':
      nuclidesStore.updateTrackingLocal(event.nuclide, event.show, event.color);
      refreshFlags.spectra = true;
      break;
    case 'settingsChanged':
      void appStore.refreshSettings();
      if (event.category === 'plotting' && event.field === 'tabbed_spectrum_view') {
        refreshFlags.spectra = true;
      }
      break;
    case 'usbAttachmentChanged':
      appStore.setUsbBanner(event.event);
      break;
    case 'externalFilesOpened':
      if (event.files.length > 0) {
        appStore.pushToast(
          `Opened ${event.files.map((f) => f.displayName).join(', ')}`,
          'success',
          'Imported Files',
        );
        refreshFlags.spectra = true;
        refreshFlags.library = true;
      }
      break;
  }
}

async function handleCoreEventBatch(batch: CoreEventBatchDto): Promise<void> {
  const refreshFlags = { devices: false, spectra: false, library: false };
  for (const event of batch.events) {
    dispatchCoreEvent(event, refreshFlags);
  }
  if (refreshFlags.devices) {
    const snap = await core.getBootstrapSnapshot();
    devicesStore.hydrate(snap.detectors, snap.acquiring);
  }
  if (refreshFlags.spectra) {
    const snap = await spectraStore.refreshSnapshot();
    roisStore.hydrate(snap);
    nuclidesStore.hydrateTracked(snap.trackedNuclides);
  }
  if (refreshFlags.library) {
    void libraryStore.refresh();
  }
}

function formatBootError(err: unknown): string {
  if (typeof err === 'string') return err;
  if (err instanceof Error) return err.message;
  return String(err);
}

/**
 * On Android Tauri 2, the WebView can finish loading `index.html` while Rust's
 * `setup()` hook is still initializing `MobileState` (nuclide DB + library index).
 * Wait briefly for `app.manage(mobile_state)` to complete instead of failing boot.
 */
async function fetchBootstrapWithStartupRetry() {
  const maxAttempts = 150; // ~15s at 100ms
  for (let attempt = 1; ; attempt++) {
    try {
      return await core.getBootstrapSnapshot();
    } catch (err) {
      const msg = formatBootError(err).toLowerCase();
      const isStateNotReady = msg.includes('not managed') || msg.includes('state() called');
      if (!isStateNotReady || attempt >= maxAttempts) {
        throw err;
      }
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  }
}

/**
 * Bootstraps the LuRaCs mobile application:
 * 1. Fetches `getBootstrapSnapshot()` and hydrates all Svelte 5 stores + CSS theme tokens.
 * 2. Subscribes to Tier-2 coalesced `subscribeCoreEvents` and Tier-1 binary `subscribeSpectrumFrames`.
 * 3. Returns a cleanup function to unsubscribe all active channels.
 */
export async function initMobileApp(): Promise<Unsubscribe> {
  const snapshot = await fetchBootstrapWithStartupRetry();
  appStore.hydrate(snapshot);
  devicesStore.hydrate(snapshot.detectors, snapshot.acquiring);
  spectraStore.hydrate(snapshot.spectraSnapshot);
  roisStore.hydrate(snapshot.spectraSnapshot);
  nuclidesStore.hydrateTracked(snapshot.spectraSnapshot.trackedNuclides);
  spectrogramStore.hydrate(snapshot.spectrograms, snapshot.spectrogramRois);
  mapStore.hydrateGps(snapshot.gps);

  const [unsubEvents, unsubSpectrumFrames] = await Promise.all([
    core.subscribeCoreEvents((batch) => {
      void handleCoreEventBatch(batch);
    }),
    core.subscribeSpectrumFrames((frame) => {
      spectraStore.ingestFrame(frame);
    }),
  ]);

  // Warm non-blocking catalogs
  void appStore.loadThemes();
  void mapStore.refreshPmtiles();

  return () => {
    unsubEvents();
    unsubSpectrumFrames();
    spectrogramStore.stopFrameSubscription();
  };
}
