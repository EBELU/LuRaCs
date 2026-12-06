import {
  library as libraryBridge,
  type DeleteLibraryItemRequestDto,
  type ExportLibraryItemsRequestDto,
  type ExportModeDto,
  type ExportResultDto,
  type ImportedSafFile,
  type LibraryInventoryDto,
  type SaveLibraryInstrumentRequestDto,
  type UpdateLibraryRoisRequestDto,
  type UpdateLibrarySpectrumRequestDto,
} from '$lib/bridge';

export type LibraryCategory =
  | 'spectra'
  | 'spectrograms'
  | 'rois'
  | 'uniqueInstruments'
  | 'genericInstruments';

const EMPTY_INVENTORY: LibraryInventoryDto = {
  spectra: [],
  spectrograms: [],
  rois: [],
  uniqueInstruments: [],
  genericInstruments: [],
};

class LibraryStore {
  inventory = $state<LibraryInventoryDto>(EMPTY_INVENTORY);
  activeCategory = $state<LibraryCategory>('spectra');
  searchQuery = $state('');
  loading = $state(false);

  async refresh(): Promise<LibraryInventoryDto> {
    this.loading = true;
    try {
      const next = await libraryBridge.listLibraryItems();
      this.inventory = next;
      return next;
    } finally {
      this.loading = false;
    }
  }

  async loadItem(kind: string, path: string, target?: string | null): Promise<void> {
    await libraryBridge.loadLibraryItem(kind, path, target);
  }

  async updateSpectrum(request: UpdateLibrarySpectrumRequestDto): Promise<void> {
    await libraryBridge.updateLibrarySpectrum(request);
    await this.refresh();
  }

  async renameSpectrogram(oldPath: string, newName: string): Promise<void> {
    await libraryBridge.renameLibrarySpectrogram(oldPath, newName);
    await this.refresh();
  }

  async updateRois(request: UpdateLibraryRoisRequestDto): Promise<void> {
    await libraryBridge.updateLibraryRois(request);
    await this.refresh();
  }

  async saveInstrument(request: SaveLibraryInstrumentRequestDto): Promise<void> {
    await libraryBridge.saveLibraryInstrument(request);
    await this.refresh();
  }

  async deleteItems(items: DeleteLibraryItemRequestDto[]): Promise<void> {
    await libraryBridge.deleteLibraryItems(items);
    await this.refresh();
  }

  async importFiles(mimeTypes?: string[] | null): Promise<ImportedSafFile[]> {
    const files = await libraryBridge.importFilesViaSaf(mimeTypes);
    await this.refresh();
    return files;
  }

  async importLibraryZip(): Promise<ImportedSafFile | null> {
    const file = await libraryBridge.importLibraryZipViaSaf();
    await this.refresh();
    return file;
  }

  async exportItems(request: ExportLibraryItemsRequestDto): Promise<ExportResultDto> {
    return libraryBridge.exportLibraryItems(request);
  }

  async exportFullZip(mode?: ExportModeDto | null): Promise<ExportResultDto> {
    return libraryBridge.exportFullLibraryZip(mode);
  }
}

export const libraryStore = new LibraryStore();
