import { invoke } from '@tauri-apps/api/core';

export interface UsbDeviceSummary {
  device_name: string;
  vendor_id: number;
  product_id: number;
  product_name: string | null;
}

export interface BleDeviceSummary {
  name: string | null;
  address: string;
  rssi: number | null;
}

export interface DevicesBridge {
  readonly listUsbDevices: () => Promise<UsbDeviceSummary[]>;
  readonly testUsbFdHandoff: (deviceName: string) => Promise<string>;
  readonly scanBleDevices: (durationMs?: number) => Promise<BleDeviceSummary[]>;
}

export const tauriDevicesBridge: DevicesBridge = {
  listUsbDevices: () => invoke<UsbDeviceSummary[]>('list_usb_devices'),
  testUsbFdHandoff: (deviceName: string) => invoke<string>('test_usb_fd_handoff', { deviceName }),
  scanBleDevices: (durationMs = 3000) =>
    invoke<BleDeviceSummary[]>('scan_ble_devices', { durationMs }),
};
