import {
  devices as devicesBridge,
  type BleDeviceSummary,
  type BleDiscoveredDeviceDto,
  type ConnectBleRequestDto,
  type ConnectNetworkRequestDto,
  type ConnectUsbRequestDto,
  type DetectorRealTimeDto,
  type DetectorStatusDto,
  type DetectorSummaryDto,
  type DeviceCommandRequestDto,
  type UsbDeviceSummary,
} from '$lib/bridge';

function isPriorityBleName(name: string | null): boolean {
  if (!name) return false;
  const lower = name.toLowerCase();
  return lower.includes('radiacode') || lower.includes('raysid');
}

function sortBleDevices(list: BleDeviceSummary[]): BleDeviceSummary[] {
  return list
    .map((d) => ({
      ...d,
      isPriority: d.isPriority ?? isPriorityBleName(d.name),
    }))
    .sort((a, b) => {
      if (Boolean(a.isPriority) !== Boolean(b.isPriority)) {
        return a.isPriority ? -1 : 1;
      }
      return (b.rssi ?? -999) - (a.rssi ?? -999);
    });
}

class DevicesStore {
  detectors = $state<DetectorSummaryDto[]>([]);
  acquiring = $state(false);
  bleDevices = $state<BleDeviceSummary[]>([]);
  usbDevices = $state<UsbDeviceSummary[]>([]);
  scanningBle = $state(false);
  scanningUsb = $state(false);
  selectedDetectorName = $state<string | null>(null);

  readonly activeDetector = $derived<DetectorSummaryDto | null>(
    this.detectors.find((d) => d.name === this.selectedDetectorName) ?? this.detectors[0] ?? null,
  );

  readonly connectedCount = $derived<number>(this.detectors.length);

  hydrate(detectors: DetectorSummaryDto[], acquiring: boolean): void {
    this.detectors = detectors;
    this.acquiring = acquiring;
    if (!this.selectedDetectorName || !detectors.some((d) => d.name === this.selectedDetectorName)) {
      this.selectedDetectorName = detectors[0]?.name ?? null;
    }
  }

  selectDetector(name: string | null): void {
    this.selectedDetectorName = name;
  }

  updateDeviceState(name: string, state: string): void {
    const lower = state.toLowerCase();
    const isTerminal =
      lower.includes('stop') ||
      lower.includes('disconnect') ||
      lower.includes('error') ||
      lower.includes('failed') ||
      lower.includes('lost');
    this.detectors = this.detectors.map((d) =>
      d.name === name
        ? {
            ...d,
            state,
            acquiring: lower.includes('acquir') ? true : isTerminal ? false : d.acquiring,
          }
        : d,
    );
  }

  updateRealTime(name: string, data: DetectorRealTimeDto): void {
    this.detectors = this.detectors.map((d) =>
      d.name === name
        ? {
            ...d,
            realTime: data,
            cpsHistory: [...d.cpsHistory.slice(-119), data.cps],
            drHistory: [...d.drHistory.slice(-119), data.dr],
          }
        : d,
    );
  }

  updateStatus(name: string, data: DetectorStatusDto): void {
    this.detectors = this.detectors.map((d) => (d.name === name ? { ...d, status: data } : d));
  }

  updateRealTimeBuffers(
    name: string,
    cps: Array<number | null>,
    dr: Array<number | null>,
  ): void {
    this.detectors = this.detectors.map((d) =>
      d.name === name ? { ...d, cpsHistory: cps, drHistory: dr } : d,
    );
  }

  removeDevice(name: string): void {
    this.detectors = this.detectors.filter((d) => d.name !== name);
    if (this.selectedDetectorName === name) {
      this.selectedDetectorName = this.detectors[0]?.name ?? null;
    }
  }

  setAcquisitionState(acquiring: boolean): void {
    this.acquiring = acquiring;
    if (!acquiring) {
      this.detectors = this.detectors.map((d) => (d.acquiring ? { ...d, acquiring: false } : d));
    }
  }

  setDiscoveredBle(devices: BleDiscoveredDeviceDto[]): void {
    this.bleDevices = sortBleDevices(devices);
  }

  async scanBle(durationMs = 3000): Promise<BleDeviceSummary[]> {
    this.scanningBle = true;
    try {
      const found = await devicesBridge.scanBleDevices(durationMs);
      this.bleDevices = sortBleDevices(found);
      return this.bleDevices;
    } finally {
      this.scanningBle = false;
    }
  }

  async refreshUsb(): Promise<UsbDeviceSummary[]> {
    this.scanningUsb = true;
    try {
      const found = await devicesBridge.listUsbDevices();
      this.usbDevices = found;
      return found;
    } finally {
      this.scanningUsb = false;
    }
  }

  async connectBle(request: ConnectBleRequestDto): Promise<void> {
    await devicesBridge.connectBleDevice(request);
  }

  async retryBluetooth(name: string): Promise<void> {
    await devicesBridge.retryBluetooth(name);
  }

  async connectUsb(request: ConnectUsbRequestDto): Promise<void> {
    await devicesBridge.connectUsbDevice(request);
  }

  async connectNetwork(request: ConnectNetworkRequestDto): Promise<void> {
    await devicesBridge.connectNetworkDevice(request);
  }

  async connectMock(): Promise<void> {
    await devicesBridge.connectMockDevice();
  }

  async disconnect(name: string, removeSpectrum = false): Promise<void> {
    await devicesBridge.disconnectDevice(name, removeSpectrum);
  }

  async disconnectAll(): Promise<void> {
    await devicesBridge.disconnectAllDevices();
  }

  async startAll(): Promise<void> {
    await devicesBridge.startAcquisitionAll();
    this.acquiring = true;
    this.detectors = this.detectors.map((d) =>
      d.state.toLowerCase().includes('connect') || d.state.toLowerCase().includes('acquir')
        ? { ...d, acquiring: true }
        : d,
    );
  }

  async stopAll(): Promise<void> {
    await devicesBridge.stopAcquisitionAll();
    this.acquiring = false;
    this.detectors = this.detectors.map((d) => (d.acquiring ? { ...d, acquiring: false } : d));
  }

  async resetAll(): Promise<void> {
    await devicesBridge.resetAllSpectra();
  }

  async sendCommand(name: string, command: DeviceCommandRequestDto): Promise<void> {
    await devicesBridge.sendDeviceCommand(name, command);
    if (command.action === 'startAcquisition') {
      this.detectors = this.detectors.map((d) => (d.name === name ? { ...d, acquiring: true } : d));
      this.acquiring = true;
    } else if (command.action === 'stopAcquisition') {
      this.detectors = this.detectors.map((d) => (d.name === name ? { ...d, acquiring: false } : d));
      this.acquiring = this.detectors.some((d) => d.acquiring);
    }
  }
}

export const devicesStore = new DevicesStore();
