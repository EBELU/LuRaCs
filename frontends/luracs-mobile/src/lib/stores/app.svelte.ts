import {
  settings as settingsBridge,
  type BootstrapSnapshotDto,
  type SettingsDto,
  type SettingsPatchEntryDto,
  type ThemeSummaryDto,
  type ThemeTokensDto,
  type UsbAttachmentEventDto,
} from '$lib/bridge';

export type MobileTab = 'spectrum' | 'spectrogram' | 'measure' | 'map' | 'library';
export type MobileSheet =
  | 'connections'
  | 'calibration'
  | 'peakFeatures'
  | 'settings'
  | 'logs'
  | 'docs'
  | null;

export type ToastKind = 'info' | 'success' | 'warning' | 'error';

export interface ToastItem {
  id: number;
  kind: ToastKind;
  title?: string;
  message: string;
  createdAt: number;
}

export interface ConfirmModalState {
  title: string;
  message: string;
  confirmLabel: string;
  cancelLabel: string;
  destructive: boolean;
}

const ALL_TABS: readonly MobileTab[] = ['spectrum', 'spectrogram', 'measure', 'map', 'library'];
const SI_MODE_TABS: readonly MobileTab[] = ['measure', 'map'];
const MAX_TOASTS = 3;
const TOAST_TTL_MS = 3500;

export function applyThemeTokens(tokens: ThemeTokensDto): void {
  if (typeof document === 'undefined') return;
  const style = document.documentElement.style;
  const scheme = tokens.variant === 'light' ? 'light' : 'dark';
  style.setProperty('color-scheme', scheme);
  style.setProperty('--bg', tokens.background);
  style.setProperty('--surface', tokens.surface);
  style.setProperty('--surface-raised', tokens.surfaceRaised);
  style.setProperty('--text', tokens.text);
  style.setProperty('--text-muted', tokens.textMuted);
  style.setProperty('--accent', tokens.accent);
  style.setProperty('--accent-hover', tokens.accentHover);
  style.setProperty('--border', tokens.border);
  style.setProperty('--error', tokens.error);
  style.setProperty('--warning', tokens.warning);
  style.setProperty('--success', tokens.success);
  style.setProperty('--plot-bg', tokens.plotBackground);
  style.setProperty('--plot-grid', tokens.plotGrid);
  style.setProperty('--plot-axis', tokens.plotAxis);
  tokens.plotSeries.forEach((color, idx) => {
    style.setProperty(`--plot-series-${idx}`, color);
  });
  document.documentElement.dataset.theme = tokens.name;
  document.documentElement.dataset.colorScheme = scheme;
}

class AppStore {
  initialized = $state(false);
  version = $state('0.1.0');
  platform = $state('browser');
  activeTab = $state<MobileTab>('spectrum');
  siMode = $state(false);
  activeSheet = $state<MobileSheet>(null);
  usbBanner = $state<UsbAttachmentEventDto | null>(null);
  toasts = $state<ToastItem[]>([]);
  confirmModal = $state<ConfirmModalState | null>(null);
  theme = $state<ThemeTokensDto | null>(null);
  themes = $state<ThemeSummaryDto[]>([]);
  settings = $state<SettingsDto | null>(null);

  private nextToastId = 1;
  private toastTimers = new Map<number, ReturnType<typeof setTimeout>>();
  private confirmResolver: ((accepted: boolean) => void) | null = null;
  private backHandlers: Array<() => boolean> = [];

  readonly visibleTabs = $derived<readonly MobileTab[]>(
    this.siMode ? SI_MODE_TABS : ALL_TABS,
  );

  hydrate(snapshot: BootstrapSnapshotDto): void {
    this.version = snapshot.version;
    this.platform = snapshot.platform;
    this.settings = snapshot.settings;
    this.setThemeTokens(snapshot.theme);
    const savedSi = snapshot.settings?.workspace?.siMode;
    if (typeof savedSi === 'boolean') {
      this.setSiMode(savedSi);
    } else if (typeof localStorage !== 'undefined') {
      const localSi = localStorage.getItem('luracs.mobile.siMode');
      if (localSi === 'true') {
        this.setSiMode(true);
      }
    }
    this.initialized = true;
  }

  setTab(tab: MobileTab): void {
    if (this.siMode && tab !== 'measure' && tab !== 'map') {
      return;
    }
    this.activeTab = tab;
  }

  setSiMode(enabled: boolean): void {
    this.siMode = enabled;
    if (typeof localStorage !== 'undefined') {
      try {
        localStorage.setItem('luracs.mobile.siMode', enabled ? 'true' : 'false');
      } catch {
        // Ignore storage quota / private-mode errors
      }
    }
    if (enabled && this.activeTab !== 'measure' && this.activeTab !== 'map') {
      this.activeTab = 'measure';
    }
  }

  pushBackHandler(handler: () => boolean): () => void {
    this.backHandlers.push(handler);
    return () => {
      const idx = this.backHandlers.lastIndexOf(handler);
      if (idx >= 0) {
        this.backHandlers.splice(idx, 1);
      }
    };
  }

  /**
   * Handles Android hardware/gesture Back navigation in LIFO overlay order.
   * Returns `true` if a modal/sheet/tab transition consumed the back press.
   */
  handleBackNavigation(): boolean {
    if (this.confirmModal) {
      this.resolveConfirm(false);
      return true;
    }
    for (let i = this.backHandlers.length - 1; i >= 0; i--) {
      if (this.backHandlers[i]()) {
        return true;
      }
    }
    if (this.activeSheet !== null) {
      this.closeSheet();
      return true;
    }
    const homeTab: MobileTab = this.siMode ? 'measure' : 'spectrum';
    if (this.activeTab !== homeTab) {
      this.activeTab = homeTab;
      return true;
    }
    return false;
  }

  openSheet(sheet: Exclude<MobileSheet, null>): void {
    this.activeSheet = sheet;
  }

  closeSheet(): void {
    this.activeSheet = null;
  }

  setUsbBanner(event: UsbAttachmentEventDto | null): void {
    if (event && !event.attached) {
      if (this.usbBanner?.deviceName === event.deviceName) {
        this.usbBanner = null;
      }
      return;
    }
    this.usbBanner = event;
  }

  dismissUsbBanner(): void {
    this.usbBanner = null;
  }

  pushToast(message: string, kind: ToastKind = 'info', title?: string): number {
    const id = this.nextToastId++;
    const item: ToastItem = { id, kind, title, message, createdAt: Date.now() };
    const next = [...this.toasts, item];
    while (next.length > MAX_TOASTS) {
      const dropped = next.shift();
      if (dropped) this.clearToastTimer(dropped.id);
    }
    this.toasts = next;

    const timer = setTimeout(() => {
      this.dismissToast(id);
    }, TOAST_TTL_MS);
    this.toastTimers.set(id, timer);
    return id;
  }

  dismissToast(id: number): void {
    this.clearToastTimer(id);
    this.toasts = this.toasts.filter((t) => t.id !== id);
  }

  private clearToastTimer(id: number): void {
    const timer = this.toastTimers.get(id);
    if (timer) {
      clearTimeout(timer);
      this.toastTimers.delete(id);
    }
  }

  confirm(options: {
    title: string;
    message: string;
    confirmLabel?: string;
    cancelLabel?: string;
    destructive?: boolean;
  }): Promise<boolean> {
    if (this.confirmResolver) {
      this.confirmResolver(false);
      this.confirmResolver = null;
    }
    this.confirmModal = {
      title: options.title,
      message: options.message,
      confirmLabel: options.confirmLabel ?? 'Confirm',
      cancelLabel: options.cancelLabel ?? 'Cancel',
      destructive: options.destructive ?? false,
    };
    return new Promise<boolean>((resolve) => {
      this.confirmResolver = resolve;
    });
  }

  resolveConfirm(accepted: boolean): void {
    const resolver = this.confirmResolver;
    this.confirmResolver = null;
    this.confirmModal = null;
    resolver?.(accepted);
  }

  setThemeTokens(tokens: ThemeTokensDto): void {
    this.theme = tokens;
    applyThemeTokens(tokens);
    if (this.themes.length > 0) {
      this.themes = this.themes.map((t) => ({ ...t, active: t.name === tokens.name }));
    }
  }

  async loadThemes(): Promise<ThemeSummaryDto[]> {
    const list = await settingsBridge.listThemes();
    this.themes = list;
    return list;
  }

  async selectTheme(name: string): Promise<ThemeTokensDto> {
    const tokens = await settingsBridge.setTheme(name);
    this.setThemeTokens(tokens);
    return tokens;
  }

  async refreshSettings(): Promise<SettingsDto> {
    const next = await settingsBridge.getSettings();
    this.settings = next;
    return next;
  }

  async patchSettings(patches: SettingsPatchEntryDto[]): Promise<SettingsDto> {
    const next = await settingsBridge.updateSettings(patches);
    this.settings = next;
    return next;
  }
}

export const appStore = new AppStore();
