import type { CalibrationBridge } from '../domains/calibration';
import { mockEngine } from './state.mock';

export const mockCalibrationBridge: CalibrationBridge = {
  calcEnergyCalibration: async (request) => mockEngine.calcEnergyCalibration(request),
  applyEnergyCalibration: async (request) => mockEngine.applyEnergyCalibration(request),
};
