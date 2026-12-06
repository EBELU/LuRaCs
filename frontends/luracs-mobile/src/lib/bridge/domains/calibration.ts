import { invoke } from '@tauri-apps/api/core';
import type {
  ApplyEnergyCalibrationRequestDto,
  CalcEnergyCalibrationRequestDto,
  EnergyCalibrationResultDto,
} from '../types';

export interface CalibrationBridge {
  readonly calcEnergyCalibration: (
    request: CalcEnergyCalibrationRequestDto,
  ) => Promise<EnergyCalibrationResultDto>;
  readonly applyEnergyCalibration: (request: ApplyEnergyCalibrationRequestDto) => Promise<void>;
}

export const tauriCalibrationBridge: CalibrationBridge = {
  calcEnergyCalibration: (request: CalcEnergyCalibrationRequestDto) =>
    invoke<EnergyCalibrationResultDto>('calc_energy_calibration', { request }),
  applyEnergyCalibration: (request: ApplyEnergyCalibrationRequestDto) =>
    invoke<void>('apply_energy_calibration', { request }),
};
