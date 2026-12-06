import type { MeasureBridge } from '../domains/measure';
import { mockEngine } from './state.mock';

export const mockMeasureBridge: MeasureBridge = {
  exportN42Report: async (request) => mockEngine.exportN42Report(request),
};
