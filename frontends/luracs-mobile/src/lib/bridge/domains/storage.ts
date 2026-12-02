import { invoke } from '@tauri-apps/api/core';

export interface LocalPmtilesFile {
  name: string;
  size_bytes: number;
}

export interface SavedFileResult {
  uri: string;
  display_name: string;
  bytes_written: number;
}

export interface PmtilesRangeProbeResult {
  url: string;
  status: number;
  content_range: string | null;
  byte_length: number;
  preview: string;
}

export interface StorageBridge {
  readonly listLocalPmtiles: () => Promise<LocalPmtilesFile[]>;
  readonly importPmtilesViaSaf: () => Promise<LocalPmtilesFile>;
  readonly exportSampleSpectrumViaSaf: () => Promise<SavedFileResult>;
  readonly probePmtilesRange: (
    name: string,
    start?: number,
    end?: number,
  ) => Promise<PmtilesRangeProbeResult>;
}

export const tauriStorageBridge: StorageBridge = {
  listLocalPmtiles: () => invoke<LocalPmtilesFile[]>('list_local_pmtiles'),
  importPmtilesViaSaf: () => invoke<LocalPmtilesFile>('import_pmtiles_via_saf'),
  exportSampleSpectrumViaSaf: () => invoke<SavedFileResult>('export_sample_spectrum_via_saf'),
  probePmtilesRange: async (
    name: string,
    start = 0,
    end = 31,
  ): Promise<PmtilesRangeProbeResult> => {
    const encoded = encodeURIComponent(name);
    const candidates = [
      `http://pmtiles-local.localhost/${encoded}`,
      `pmtiles-local://localhost/${encoded}`,
    ];

    let lastError: unknown = null;
    for (const url of candidates) {
      try {
        const resp = await fetch(url, {
          method: 'GET',
          headers: { Range: `bytes=${start}-${end}` },
        });
        const buf = new Uint8Array(await resp.arrayBuffer());
        const preview = Array.from(buf.slice(0, 32))
          .map((b) =>
            b >= 32 && b <= 126
              ? String.fromCharCode(b)
              : `\\x${b.toString(16).padStart(2, '0')}`,
          )
          .join('');
        return {
          url,
          status: resp.status,
          content_range: resp.headers.get('content-range'),
          byte_length: buf.byteLength,
          preview,
        };
      } catch (err) {
        lastError = err;
      }
    }

    throw lastError instanceof Error ? lastError : new Error(String(lastError));
  },
};
