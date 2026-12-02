# LuRaCs Mobile

Tauri v2 + Svelte 5 + Kotlin bridge mobile application for LuRaCs radiation spectroscopy and mapping.

## Layout

- `src/` — Svelte 5 + Vite + TypeScript SPA (`uPlot` 1D spectrum, mobile tab shell, Tauri IPC bridge)
- `src-tauri/` — Standalone Rust Tauri v2 backend (`luracs_mobile_lib`), binary `Channel` spectrum streaming, and `pmtiles-local://` Range-request protocol scaffold
- `plugins/tauri-plugin-luracs-android/` — Tauri v2 Android Kotlin plugin (`UsbManager` / USB-OTG bridge)

## Prerequisites

- Node.js 20+ and npm
- Rust toolchain (`rustup`) with Android targets for phone builds:
  ```bash
  rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
  ```
- Android SDK (`$HOME/Android/Sdk`) and Android NDK (`/opt/android-ndk` or `$ANDROID_HOME/ndk/<version>`)

## Desktop Preview

```bash
cd mobile
npm install
npm run tauri dev
```

For browser-only UI iteration (uses mock fallbacks in `src/lib/bridge.ts`):

```bash
npm run dev
```

## Android Phone Build & Run

Connect an Android device with USB debugging enabled (`adb devices`), then run:

```bash
cd mobile
# Build a debug APK (runs `npx tauri android init` on first run)
./build-android.sh

# Or launch live dev server directly on the connected device
./build-android.sh dev
```

`build-android.sh` unsets `ANDROID_SDK_ROOT`, configures `ANDROID_HOME`, auto-detects `ANDROID_NDK_HOME` (`/opt/android-ndk` first, then `$ANDROID_HOME/ndk/*`), and adds `platform-tools` to `PATH`.
