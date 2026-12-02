import type { DevicesBridge } from '../domains/devices';

export const mockDevicesBridge: DevicesBridge = {
  listUsbDevices: async () => [
    {
      device_name: '/dev/bus/usb/001/002 (mock)',
      vendor_id: 0x0a2d,
      product_id: 0x001f,
      product_name: 'ORTEC digiBASE-E (Simulated)',
    },
  ],
  testUsbFdHandoff: async (deviceName: string) => `[mock] opened USB FD for ${deviceName}`,
  scanBleDevices: async () => [
    {
      name: 'RadiaCode-103 (Simulated)',
      address: 'AA:BB:CC:DD:EE:01',
      rssi: -58,
    },
  ],
};
