# LuRaCs Mobile

Tauri v2 + Svelte 5 + Kotlin bridge mobile application for LuRaCs radiation spectroscopy, spectrogram analysis, measurement, and GPS mapping.

## Layout

- `src/` — Svelte 5 + Vite + TypeScript + Tailwind CSS SPA (`uPlot` 1D spectrum & projection, 2D waterfall canvas, MapLibre + PMTiles map, typed 3-tier IPC bridge under `src/lib/bridge/`)
- `src-tauri/` — Standalone Rust Tauri v2 backend (`luracs_mobile_lib`), 20 Hz `AppCore` runtime, binary `Channel` spectrum/spectrogram streaming, bundled resources, and `pmtiles-local://` Range-request protocol
- `plugins/tauri-plugin-luracs-android/` — Tauri v2 Android Kotlin plugin (USB-OTG, BLE GATT, Android 14+ Foreground Service, Phone GPS, Storage Access Framework, and FileProvider share)

## Prerequisites

### Common (Frontend & Rust)

- **Node.js 20+** and **npm**
- **Rust toolchain** (`rustup`)

### Android Phone Builds

- **Java JDK 17 or 21** (required by Gradle / Android Gradle Plugin)
- **Android SDK** (`$ANDROID_HOME`, defaults to `$HOME/Android/Sdk`) with:
  - `platform-tools` (`adb`)
  - `platforms;android-37` (`compileSdk = 37`)
  - Matching `build-tools`
- **Android NDK** (`/opt/android-ndk` or `$ANDROID_HOME/ndk/<version>`)
- **Rust Android targets**:
  ```bash
  # Required for arm64 phones (`./build-android.sh`, `./build-android.sh install`)
  rustup target add aarch64-linux-android

  # Additional targets if building a universal APK (`./build-android.sh build-universal`)
  rustup target add armv7-linux-androideabi i686-linux-android x86_64-linux-android
  ```

### Linux Desktop Preview (`npm run tauri dev`)

Tauri v2 on Linux requires system development libraries: `webkit2gtk-4.1`, `gtk3`, `librsvg`, `openssl`, `pkg-config`, and `libudev` (for `luracs-clients` USB/serial support).

## Desktop & Browser Preview

```bash
cd frontends/luracs-mobile
npm install

# Full Tauri desktop window with Rust backend
npm run tauri dev

# Browser-only UI iteration (uses mock bridge in src/lib/bridge/mocks/)
npm run dev

# Type & Svelte diagnostics
npm run check
```

## Android Phone Build & Run

Connect an Android 7.0+ (`minSdk = 24`) device with USB debugging enabled (`adb devices`), then run:

```bash
cd frontends/luracs-mobile
npm install

# Build a debug arm64 APK (runs `npx tauri android init` on first run)
./build-android.sh

# Build, install via adb, and launch on the connected phone
./build-android.sh install

# Build a universal debug APK across all ABIs
./build-android.sh build-universal

# Or launch a live dev server directly on the connected device
./build-android.sh dev
```

`build-android.sh` unsets `ANDROID_SDK_ROOT`, configures `ANDROID_HOME`, auto-detects `ANDROID_NDK_HOME` (`/opt/android-ndk` first, then `$ANDROID_HOME/ndk/*`), and adds `platform-tools` to `PATH`.

### Running on a Phone

The built APK is self-contained (Rust core, Svelte UI, MapLibre worker, nuclides, themes, and docs are all bundled). On the phone, grant USB-OTG, Bluetooth, and Location permissions as prompted when using hardware detectors or Phone GPS.

## License & Attributions

LuRaCs Mobile is licensed under GPL-3.0 (see [LICENSE](../../LICENSE)). For third-party library licenses (`Tauri v2`, `Svelte 5`, `uPlot`, `MapLibre GL JS`, `PMTiles`, `Lucide`, `marked`, and Rust crates), nuclear decay data credits (LNHB), and map tile attributions (`© OpenStreetMap contributors`), see [Acknowledgements.md](../../resources/docs/documentation/Acknowledgements.md) and [bibliography.md](../../resources/docs/bibliography.md).
