import type { DevicesBridge } from '../domains/devices';
import { mockEngine } from './state.mock';

export const mockDevicesBridge: DevicesBridge = {
  listUsbDevices: async () => mockEngine.listUsbDevices(),
  testUsbFdHandoff: async (deviceName: string) =>
    `Mock FD handoff OK for ${deviceName} -> fd=42`,
  scanBleDevices: async () => mockEngine.scanBleDevices(),
  connectBleDevice: async (request) => mockEngine.connectBleDevice(request),
  retryBluetooth: async () => {},
  connectUsbDevice: async (request) => mockEngine.connectUsbDevice(request),
  connectNetworkDevice: async (request) => mockEngine.connectNetworkDevice(request),
  connectMockDevice: async () => mockEngine.connectMockDevice(),
  disconnectDevice: async (name, removeSpectrum) =>
    mockEngine.disconnectDevice(name, removeSpectrum),
  disconnectAllDevices: async () => mockEngine.disconnectAllDevices(),
  startAcquisitionAll: async () => mockEngine.startAcquisitionAll(),
  stopAcquisitionAll: async () => mockEngine.stopAcquisitionAll(),
  resetAllSpectra: async () => mockEngine.resetAllSpectra(),
  sendDeviceCommand: async (name, command) => mockEngine.sendDeviceCommand(name, command),
  getDeviceSettings: async (device) => ({
    device,
    model: 'Mock Detector',
    version: 1,
    schema: [],
    values: {},
    lastFeedback: null,
  }),
  setDeviceSetting: async () => {},
};
