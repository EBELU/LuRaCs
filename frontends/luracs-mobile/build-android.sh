#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

# Avoid deprecated ANDROID_SDK_ROOT conflicts with Gradle / Tauri CLI
unset ANDROID_SDK_ROOT

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Android/Sdk}"

# Auto-detect ANDROID_NDK_HOME: prefer /opt/android-ndk, then $ANDROID_HOME/ndk/*
if [[ -z "${ANDROID_NDK_HOME:-}" ]]; then
  if [[ -d "/opt/android-ndk" ]]; then
    export ANDROID_NDK_HOME="/opt/android-ndk"
  elif [[ -d "$ANDROID_HOME/ndk" ]]; then
    latest_ndk="$(ls -1d "$ANDROID_HOME"/ndk/* 2>/dev/null | sort -V | tail -n 1 || true)"
    if [[ -n "$latest_ndk" ]]; then
      export ANDROID_NDK_HOME="$latest_ndk"
    fi
  fi
fi

if [[ -z "${ANDROID_NDK_HOME:-}" || ! -d "$ANDROID_NDK_HOME" ]]; then
  echo "Error: Could not locate Android NDK." >&2
  echo "Install it at /opt/android-ndk or under \$ANDROID_HOME/ndk/<version>, or set ANDROID_NDK_HOME." >&2
  exit 1
fi

export PATH="$ANDROID_HOME/platform-tools:$PATH"

echo "ANDROID_HOME=$ANDROID_HOME"
echo "ANDROID_NDK_HOME=$ANDROID_NDK_HOME"

if [[ ! -d "$SCRIPT_DIR/src-tauri/gen/android" ]]; then
  echo "Initializing Tauri Android project..."
  npx tauri android init
fi

MODE="${1:-build}"
shift || true

case "$MODE" in
  dev)
    npx tauri android dev "$@"
    ;;
  build|build-debug)
    npx tauri android build --debug --apk --target aarch64 "$@"
    ;;
  build-release)
    npx tauri android build --apk --target aarch64 "$@"
    ;;
  build-universal|build-universal-debug)
    npx tauri android build --debug --apk "$@"
    ;;
  build-universal-release)
    npx tauri android build --apk "$@"
    ;;
  install|install-debug)
    npx tauri android build --debug --apk --target aarch64 "$@"
    adb install -r src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
    adb shell am start -n com.luracs.mobile/.MainActivity
    ;;
  install-release)
    npx tauri android build --apk --target aarch64 "$@"
    adb install -r src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk
    adb shell am start -n com.luracs.mobile/.MainActivity
    ;;
  *)
    echo "Usage: $0 [build|build-debug|build-release|install|install-debug|install-release|build-universal|build-universal-debug|build-universal-release|dev] [extra tauri android args...]" >&2
    exit 1
    ;;
esac
