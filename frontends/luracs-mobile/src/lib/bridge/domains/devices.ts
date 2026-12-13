import { invoke } from '@tauri-apps/api/core';
import type {
  BleDeviceSummary,
  ConnectBleRequestDto,
  ConnectNetworkRequestDto,
  ConnectUsbRequestDto,
  DeviceCommandRequestDto,
  DeviceSettingsSnapshotDto,
  DeviceSettingValueDto,
  UsbDeviceSummary,
} from '../types';

export type { BleDeviceSummary, UsbDeviceSummary };

export interface DevicesBridge {
  readonly listUsbDevices: () => Promise<UsbDeviceSummary[]>;
  readonly testUsbFdHandoff: (deviceName: string) => Promise<string>;
  readonly scanBleDevices: (durationMs?: number) => Promise<BleDeviceSummary[]>;
  readonly connectBleDevice: (request: ConnectBleRequestDto) => Promise<void>;
  readonly retryBluetooth: (name: string) => Promise<void>;
  readonly connectUsbDevice: (request: ConnectUsbRequestDto) => Promise<void>;
  readonly connectNetworkDevice: (request: ConnectNetworkRequestDto) => Promise<void>;
  readonly connectMockDevice: () => Promise<void>;
  readonly disconnectDevice: (name: string, removeSpectrum?: boolean) => Promise<void>;
  readonly disconnectAllDevices: () => Promise<void>;
  readonly startAcquisitionAll: () => Promise<void>;
  readonly stopAcquisitionAll: () => Promise<void>;
  readonly resetAllSpectra: () => Promise<void>;
  readonly sendDeviceCommand: (name: string, command: DeviceCommandRequestDto) => Promise<void>;
  readonly getDeviceSettings: (device: string, refresh?: boolean) => Promise<DeviceSettingsSnapshotDto>;
  readonly setDeviceSetting: (
    device: string,
    id: string,
    value: DeviceSettingValueDto,
  ) => Promise<void>;
}

export const tauriDevicesBridge: DevicesBridge = {
  listUsbDevices: () => invoke<UsbDeviceSummary[]>('list_usb_devices'),
  testUsbFdHandoff: (deviceName: string) => invoke<string>('test_usb_fd_handoff', { deviceName }),
  scanBleDevices: (durationMs = 3000) =>
    invoke<BleDeviceSummary[]>('scan_ble_devices', { durationMs }),
  connectBleDevice: (request: ConnectBleRequestDto) =>
    invoke<void>('connect_ble_device', { request }),
  retryBluetooth: (name: string) => invoke<void>('retry_bluetooth', { name }),
  connectUsbDevice: (request: ConnectUsbRequestDto) =>
    invoke<void>('connect_usb_device', { request }),
  connectNetworkDevice: (request: ConnectNetworkRequestDto) =>
    invoke<void>('connect_network_device', { request }),
  connectMockDevice: () => invoke<void>('connect_mock_device'),
  disconnectDevice: (name: string, removeSpectrum = false) =>
    invoke<void>('disconnect_device', { name, removeSpectrum }),
  disconnectAllDevices: () => invoke<void>('disconnect_all_devices'),
  startAcquisitionAll: () => invoke<void>('start_acquisition_all'),
  stopAcquisitionAll: () => invoke<void>('stop_acquisition_all'),
  resetAllSpectra: () => invoke<void>('reset_all_spectra'),
  sendDeviceCommand: (name: string, command: DeviceCommandRequestDto) =>
    invoke<void>('send_device_command', { name, command }),
  getDeviceSettings: (device: string, refresh = false) =>
    invoke<DeviceSettingsSnapshotDto>('get_device_settings', { device, refresh }),
  setDeviceSetting: (device: string, id: string, value: DeviceSettingValueDto) =>
    invoke<void>('set_device_setting', { device, id, value }),
};
