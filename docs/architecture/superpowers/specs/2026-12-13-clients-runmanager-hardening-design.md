# `luracs-clients` & `RunManager` Hardening — Design Specification

**Date:** 2026-12-13  
**Scope:** `crates/luracs-clients`, `crates/luracs-core` (`RunManager` / `connections` / `dispatcher` / `events` / `app_core` / `spectrogram_manager`), and minimal frontend call-site updates in `frontends/luracs-egui` (plus compile-clean compatibility for `frontends/luracs-headless` and `frontends/luracs-mobile`)  
**Status:** Approved

---

## 1. Intent & Why

A full read-only audit of `crates/luracs-clients` and `RunManager`'s client interface uncovered 56 findings (14 Critical, 23 High, 13 Medium, 6 Low), including radiation-monitoring safety and data-integrity defects:
- Silent SSE/BLE stream deaths in `identifinder` and `raysid` serve frozen radiation readings indefinitely as `Connected`.
- Truncated/empty USB reads in `digidart` are silently zero-padded as `Ok(())`, corrupting spectra and HV readbacks.
- Auto-ranged dose-rate units and scientific notation cause 1000× errors (`identifinder`) or fatal runner termination (`detective_x`).
- `$GPGSV` resets `GpsData::valid` to `false` on every GPS epoch.
- `DeviceRunner` cannot be cancelled during 120-second BLE reconnects, leaks tasks on `DeviceHandle` drop, skips `link.close()` on fatal exit, and leaves zombie entries in `RunManager::devices` that block future reconnects.
- `luracs-core` duplicates hardware VID/PID tables and `nusb` scanning from `luracs-clients`, drops `use_gps` and BLE MAC addresses, ignores live `PollConfig` settings changes, and exposes `&self` mutation methods on `RunManager` that bypass `AppCore`'s `AppCommand` contract.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- Introduce unified transport ownership and a zero-dependency `CancelToken` (built on `tokio::sync::watch<bool>`) across `RunManager`, `DeviceRunner`, BLE/USB scans, and all reconnect loops.
- Eliminate all radiation-safety, protocol-parsing, numeric-overflow, and resource-leak defects across all 6 device drivers (`radiacode`, `raysid`, `digibase`, `detective_x`, `digidart`, `identifinder`), `gps.rs`, `CpsEstimator`, and all `DeviceLink` transports.
- Clean up the `luracs-core` ↔ `luracs-clients` ↔ frontend boundary: move USB enumeration & VID/PID auto-detection into `luracs-clients`, enforce `&mut self` on mutating `RunManager` methods (routing `luracs-egui` through `AppCommand`), fix duplicate-connection tracking, event ordering, live `PollConfig` propagation, `CommandFailed`/`SettingsUpdated` events, and `SpectrogramManager` device-key matching.
- Repair the 3 broken existing driver tests, improve `MockDevice`/`MockGps` fidelity, and add comprehensive regression tests across all 4 phases.

### Non-Goals
- **No new external crate dependencies** (no `tokio-util`; build `CancelToken` on existing `tokio::sync::watch`).
- **No speculative hardware register guesses:** `digibase` `lld` (`170..180`) / `uld` (`176..192`) bit offsets were inherited verbatim from upstream `physkael/digiBase`; keep those offsets unchanged with an explicit warning doc-comment until verified on physical hardware.
- **No full push-stream rewrite of pull-based drivers:** Keep the existing `DeviceDriver` trait (`read_realtime`, `read_status`, `read_spectrum`, `read_gps`, `on_reconnect`, `read_settings`, `apply_setting`) and enhance it with unified transport access and stream-health reporting.

### Anti-Goals
- Any driver silently returning `Ok(stale_cache)` after its background worker/SSE stream dies or idles out.
- Any `RunManager::shutdown()` hanging indefinitely on a stalled transport or leaking in-flight connect/scan tasks.
- Any frontend mutating `RunManager` via `&self` behind `AppCore` or breaking compilation in `luracs-egui`, `luracs-headless`, or `luracs-mobile`.
- Touching the user's pre-existing unstaged files (`Cargo.lock`, `frontends/luracs-egui/Cargo.toml`, `crates/luracs-clients/src/devices/radiacode/mod.rs` — note: if `radiacode/mod.rs` needs edits, check `git diff` first so user edits are preserved cleanly).

---

## 3. Constraints

- **Workspace & Lints:** Rust 2024 edition; must pass `cargo test --workspace` and `cargo clippy --workspace --all-targets` under strict workspace clippy (`complexity`, `correctness`, `nursery`, `perf`, `style`, `suspicious` = `deny`).
- **Zero New Dependencies:** Use only existing workspace crates (`tokio`, `reqwest`, `nusb`, `serialport`, `btleplug`, `tracing`, `serde`, etc.).
- **Git Commit Discipline:** Atomic Conventional Commits per verified task; never push to remote; never stage `Cargo.lock` or `frontends/luracs-egui/Cargo.toml`.

---

## 4. Approaches Considered

| Approach | Summary | Trade-offs | Verdict |
|---|---|---|---|
| **A (Chosen): Unified Transport Ownership + `CancelToken` + Clean Crate Boundary** | Drivers own/expose their real transport (`Arc<dyn DeviceLink>` or `fn link(&self)`), push-worker drivers report stream health via `DeviceError::Link`, zero-dep `CancelToken` wired through `RunManager` & `DeviceRunner`, USB/VID-PID moved to `luracs-clients`, mutating `RunManager` methods `&mut self`. | Solves every structural root cause cleanly without rewriting working driver protocols; keeps `DeviceDriver` ergonomic and testable with `MockLink`. | **Selected** |
| **B: Minimal Patches on Split Ownership** | Keep separate `driver` + dummy `link` in `DeviceRunner`, keep `nusb`/VID-PID in `luracs-core`, keep `&self` mutations on `RunManager`. | Leaves HTTP/Mock reconnect/close broken, perpetuates VID/PID drift, and leaves `AppCore`'s command boundary bypassed. | Rejected |
| **C: Full Push-Stream Rewrite (`Stream<Item = DeviceEvent>`)** | Rewrite all 6 drivers from pull `read_*` into async event streams. | Huge churn across 6 working hardware protocols with high regression risk and no benefit over pull + stream-health reporting. | Rejected |

---

## 5. Detailed Design

### 5.1 Phase 1 — Lifecycle, Cancellation & Transport Safety

#### Zero-Dependency `CancelToken` (`crates/luracs-clients/src/runner/cancel.rs` or `runner/mod.rs`)
- Thin `Clone` wrapper around `tokio::sync::watch::Sender<bool>` / `Receiver<bool>`:
  - `CancelToken::new() -> Self`
  - `cancel(&self)` (sets `true`)
  - `is_cancelled(&self) -> bool`
  - `cancelled(&self) -> impl Future<Output = ()>` (resolves immediately if already `true`, otherwise waits until changed to `true`)
  - `child(&self) -> Self` (or shared parent token passed into `DeviceRunner`, `add_device_async`, and BLE scans).

#### Unified Transport Ownership & `DeviceRunner` Resilience
- **Transport ownership:** `HttpLink` is wrapped in `Arc<HttpLink>` and shared between `DetectiveXDriver`/`IdentifinderDriver` and `DeviceRunner` (or `DeviceDriver` exposes `fn link(&self) -> Option<&dyn DeviceLink>` / `connect_device` returns the real shared link). `HttpLink` gets:
  - A real `ReconnectPolicy::network_default()` (exponential backoff) instead of `ReconnectPolicy::never()`.
  - A configurable health probe path (e.g., `/remote/v1/instrumentStatus` for Detective X, `/` or status endpoint for IdentiFINDER) verified with `.error_for_status()`.
  - HTTP `502`/`503`/`504` mapped to recoverable `LinkError::Transient`.
  - No fallback to timeout-less `reqwest::Client::default()`.
- **Cooperative cancellation in `DeviceLink::reconnect` *(Builder-check call)*:** Update `DeviceLink::reconnect(&self, cancel: &CancelToken)` across all 5 in-crate `DeviceLink` implementations (`BleLink`, `TcpLink`, `UsbLink`, `HttpLink`, `MockLink`) so `reconnect()` observes `cancel.cancelled()` cooperatively during backoff sleeps and BLE scans — allowing `BleLink` to always run `adapter.stop_scan().await` before returning `Err(LinkError::Closed)` instead of being abruptly dropped mid-scan by `tokio::select!`.
- **`DeviceRunner` lifecycle (`crates/luracs-clients/src/runner/mod.rs`):**
  - Accepts a `CancelToken` (cancelled by `DeviceCommand::Shutdown`, `DeviceHandle::drop`, `events_tx.is_closed()`, or parent `RunManager` shutdown).
  - Passes `&self.cancel` into `self.link.reconnect(&self.cancel).await` and wraps driver poll calls in `tokio::select!` with `self.cancel.cancelled()`.
  - Handles `cmd = self.command_rx.recv()` explicitly: `None` exits cleanly (fixes task leak on `DeviceHandle` drop).
  - **Unified cleanup on every exit path** (normal shutdown, fatal error, cancellation): calls `stop_acquisition().await` (with short timeout) and `link.close().await`.
  - **Consecutive transient-error tolerance:** Tolerate up to `MAX_CONSECUTIVE_TRANSIENT_ERRORS = 3` consecutive `LinkError::Timeout` or `DeviceError::Protocol` errors before tearing down & triggering reconnect (reset counter on any successful poll).
  - **Propagate `on_reconnect()` errors:** Do not emit `DeviceEvent::Reconnected` / `DeviceState::Connected` if `driver.on_reconnect().await` returns `Err`; treat it as a failed reconnect attempt.
  - **Sanitize `PollConfig` delays:** Clamp finite delays to `0.05..=3600.0` (fallback `1.0` for non-finite), and remove dead `PollConfig::spectrum_interval` in `device_wrapper_base.rs`.
  - **Emit `DeviceEvent::CommandFailed { device, command, message }`:** When `handle_command` fails on any command (`ResetSpectrum`, `StartAcquisition`, `StopAcquisition`, `SetCalibration`, `SetHv*`, `SetLld`, `SetUld`, `SetFineGain`, `RefreshSettings`), emit `CommandFailed` instead of only logging `warn!`.

#### Transport & Policy Hardening
- **`BackoffStrategy` & `ReconnectPolicy` (`link/policy.rs`):**
  - `Linear`: use `initial.saturating_add(added).min(*max)`.
  - `Exponential`: compute in `f64` seconds, guard `!secs.is_finite() || secs < 0.0`, clamp to `max.as_secs_f64()`, convert via `Duration::from_secs_f64`.
  - `ReconnectLimit::is_exceeded`: compare `elapsed >= *max` (no `as_millis()` truncation); `is_reconnectable()` handles `MaxElapsed(ZERO)` and distinguishes `ReconnectPolicy::never()` explicitly from `constant(ZERO)`.
- **`BleLink` (`link/ble.rs`):**
  - Always call `adapter.stop_scan().await` in `connect()` on both success and error paths; check pre-cancelled `watch::Receiver<bool>` in `scan()`.
  - Disconnect peripheral on partial-connect failure (`discover_services`/`subscribe`/`notifications`) and disconnect old peripheral before replacing `inner` in `reconnect()`.
  - Track notification pump task `JoinHandle` / `CancelToken` in `BleLinkInner` and abort/cancel on `close()` / `Drop`.
  - Classify "peripheral not advertising during reconnect scan" as `LinkError::Transient` (retryable under `ReconnectPolicy`), keeping "no Bluetooth adapter" as `Fatal`.
  - Store `LinkStatus` independently of `inner` mutex (no `try_lock` -> `Connecting` lie) and guard `reconnect()` vs `close()` with a closed flag/token.
  - Prefer exact peripheral name match before substring fallback; add structured `tracing` logs; make chunk size/write type configurable with current defaults preserved.
- **`TcpLink` (`link/tcp.rs`):**
  - Implement full `ReconnectPolicy` backoff loop (respecting `CancelToken`), add write timeout on `send()`, and serialize `reconnect()` vs `close()` with a generation/state guard so reader/writer never split across sockets.
- **`UsbLink` (`link/usb.rs`):**
  - Add write timeout to `bulk_out`, verify `completion.actual_len == data.len()`, map OS permission errors on `dev_info.open()` to `LinkError::PermissionDenied`, replace `.lock().unwrap()` with poison-safe recovery, and add structured `tracing`.

---

### 5.2 Phase 2 — Radiation Safety, Protocol Parsing & Physics Correctness

- **`CpsEstimator` (`driver/rate_estimator.rs`):** Reject non-finite (`NaN`/`Inf`) `total_counts` or `livetime_secs` without poisoning baseline; return `None` when `delta_live < MIN_DT` (`1e-3`s) without advancing baseline instead of clamping `dt` to `1e-4`.
- **`Gps` (`gps.rs`):**
  - Change parsed sentence validity to `Option<bool>` (set only by GGA/RMC/GSA) so `$GPGSV`/other sentences never reset `GpsData::valid` to `false`.
  - Cap `self.buffer` at `4096` bytes, split on `\n` (trimming `\r`), verify `*XX` NMEA XOR checksum when present, validate hemisphere (`N`/`S`, `E`/`W`), finiteness, and lat/lon bounds (`-90..=90`, `-180..=180`), accept all GNSS talker prefixes (`$GP`, `$GN`, `$GL`, `$GA`, `$GB`, `$BD`).
  - Propagate fatal (non-`TimedOut`/`WouldBlock`) serial I/O errors from `PlatformSerialPort::read_available` so `RunManager` detects unplugged USB GPS and emits `GpsConnection(false)` + `GpsError`.
- **`radiacode`:**
  - Add `io_lock: tokio::sync::Mutex<()>` around all link transactions.
  - Enforce `MAX_PACKET_LEN = 65_536` and `checked_add(4)` in `execute_transaction`; preserve trailing coalesced bytes in a persistent RX buffer; avoid busy-spinning on empty chunks.
  - Use `checked_add` and cap `counts.len() <= 4096` in `decode_counts_v1`; fix `battery_pct` to `(charge_level / 100).min(100) as u8`.
  - Validate `counts.len() == self.channels` in `read_spectrum()`, reject `NaN`/`Inf` in `set_calibration()`, propagate/log `read_configuration()` errors in `on_reconnect()`, clear stale caches on reconnect, remove dead `latest_spectrum` field, and recover poisoned mutexes cleanly.
- **`raysid`:**
  - Call `driver.on_reconnect().await?` in `connect_ble` so background workers start immediately on connect.
  - Add shared stream-health error state written by `rx_task`/`ping_task` on non-timeout link failure and checked by `read_realtime()`/`read_status()`/`read_spectrum()` (returning `Err(DeviceError::Link(err))` so `DeviceRunner` triggers reconnect).
  - Fix `verify_cps_checksum` to slice `&packet[1..packet.len() - 4]` (requiring `len >= 6`).
  - Fix `decode_spectrum_packet`: `checked_add`, clamp counts `.max(0.0)`, exclude 3-byte trailing checksum before delta decoding; fix `SpectrumAccumulator::insert` OOB guard (`start_ch >= len`) and `build_tx2_packet` length validation (`<= 247`).
  - Accept `cps >= 0.0 && dose_rate >= 0.0` (both `is_finite()`); validate `buf[1]` packet type before waiting 257 bytes on resync.
  - Store `energy_range: Mutex<EnergyRange>`, implement `read_settings()`, reject unknown strings in `apply_setting()`, preserve selected range in `reset_spectrum()`, and clear stale caches on `on_reconnect()`.
- **`digibase`:**
  - Document `lld` (`170..180`) / `uld` (`176..192`) overlap with explicit warning comment (do NOT change offsets without physical hardware verification).
  - Call `sync_read_status().await?` (or enforce `initialized` guard) in `read_hv_adc_locked()` and `clear_counters_locked()` so an uninitialized all-zero `StatusRegister` can never be written to hardware.
  - Propagate non-timeout `LinkError`s in `write_status_register` and `clear_spectrum` (using a short 50 ms ack timeout instead of 500 ms).
  - Keep looping on empty USB ZLP chunks in `send_and_read` until timeout expires.
  - Align `hv_and_amp_schema` bounds with hardware limits (`0.0..=1198.75`, `0.25..2.0`, `0..=1023`), validate finiteness/range in `set_lld`/`set_uld` (no silent `1024 -> 0` bitmask wrap), fix HV rounding `(volts / 1.25).round() as u32`, guard `StatusRegister` bit accessors against release panics, move `hv_ramping` under `io_lock` with RAII `Drop` guard, reset `cps_estimator` when `hv_readback < 10.0`, and populate `dead_time`.
- **`digidart`:**
  - Remove silent zero-padding in `send_recv` (`protocol.rs:88-90`); return `Err(DeviceError::Link(LinkError::Disconnected(...)))` or `DeviceError::Protocol` on short/empty reads, and reject/warn on unexpected trailing bytes.
  - Align `hv_and_amp_schema` fine-gain range with `protocol::FINE_GAIN_MIN` (`0.45..=1.0`).
  - Implement `read_settings()` decoding HV enabled/volts, fine gain, LLD/ULD.
  - Validate `conv_gain` (power of two in `256..=16384`, capped `<= 32768`) to prevent OOM.
  - Validate `is_finite()` and range before casting `f64 -> u32` in `set_hv`, `set_lld`, `set_uld`.
  - Guard `hv_ramping` with an RAII `Drop` guard and clear in `on_reconnect()`; reset `cps_estimator` when `hv_actual < 10`; populate `dead_time` and avoid redundant double full-spectrum USB reads per poll.
- **`detective_x`:**
  - Support all SI dose-rate units (`nSv/h`, `µSv/h`, `mSv/h`, `Sv/h`) normalized to `µSv/h` and case-insensitive `count_rate.unit`.
  - Extend `parse_iso_duration` to handle `<days>D` (`P1DT...`), reject negative/non-finite durations, and reject duplicate/out-of-order designators.
  - Fix Kelvin-to-Celsius offset (`273.15` instead of `273.0`), fix GPS validity check (`!(lat == 0.0 && lon == 0.0)` + finiteness + bounds so Equator/Prime Meridian fixes are accepted), plumb `use_gps` through `connect_device`, and populate `dead_time`.
- **`identifinder`:**
  - Wrap `resp.chunk().await` in `tokio::time::timeout` (idle timeout, e.g. 15s); record stream exit/timeout errors in shared stream-health state and return `Err(DeviceError::Link(LinkError::Disconnected(...)))` from `read_*`.
  - Cap `line_buf` at `1 MiB` (aborting on overflow) and flush non-empty trailing buffer on clean EOF.
  - Restart `start_stream()` in `start_acquisition()`; clear stale caches in `reset_spectrum()` and `on_reconnect()`; process `Misc`-only frames even when `payload.spectrum` is `None`.
  - Return `Vec<SignalRPayload>` from `parse_stream_line` to process all batched `"M"` messages.
  - Upgrade `parse_leading_number` to parse full floats (including scientific notation `e`/`E`) + unit suffixes normalized to `µSv/h` / `cps`; make `parse_seconds` case-insensitive (`s`, `ms`, `min`, `h`); inspect JSON `success` field in `command()`.
- **`devices/mod.rs`:**
  - Validate `conn_type` per `DeviceKind` (returning `DeviceError::NotSupported` on mismatch), bracket IPv6 hosts in `address_string` and fix `DeviceAddress::from_network_str` for IPv6, plumb `ConnectOptions { use_gps }` and `DeviceAddress::Ble { name, address: Option<String> }`, and recover poisoned registry locks cleanly.
  - *(Builder-check call)* Keep `BleBackend::connect(&self, target_name: &str, ...)` signature unchanged so `frontends/luracs-mobile`'s `KotlinBleBackend` / Kotlin bridge requires zero changes. `DeviceAddress::Ble.address` is used for `addr_key` deduplication and passed to `BtleplugBackend` (which matches by peripheral address, then exact `local_name`, then substring fallback).

---

### 5.3 Phase 3 — `RunManager` ↔ Client Boundary & Event Hygiene

- **Crate boundary (`luracs-clients` vs `luracs-core`):**
  - *(Builder-check call)* Expose a synchronous `luracs_clients::scan_usb_devices() -> Vec<UsbDeviceInfo>` and VID/PID/name auto-detection helpers in `crates/luracs-clients` (removing duplicated VID/PID tables from `crates/luracs-core/src/core/connections.rs`). `luracs-headless` calls `scan_usb_devices()` synchronously for immediate script output, `RunManager::find_usb()` offloads `scan_usb_devices()` to `spawn_blocking` (emitting `RunManagerEvent::UsbFound`), and `luracs-egui`'s `windows/connections/usb.rs` delegates to `luracs_clients::scan_usb_devices()` on its scan thread so VID/PID detection lives in one place. Keep `Cargo.toml`/`Cargo.lock` untouched so pre-existing local edits remain clean.
  - Handle serial GPS open/disconnect cleanly (open new port before closing old; emit `GpsConnection(false)` + `GpsError` on fatal read error; replace `set_gps(bool)` with `disconnect_gps()`).
- **`RunManager` lifecycle & concurrency (`run_manager.rs`):**
  - Store a root `CancelToken` on `RunManagerShared` cancelled by `RunManager::shutdown()`, propagated to all `DeviceRunner`s, `add_device_async`, and BLE scans (`find_bluetooth` / `connect_bluetooth_list` cancel handles tracked in `RunManagerShared`).
  - Wrap `entry.handle.shutdown().await` in `tokio::time::timeout(Duration::from_secs(5), ...)` with `handle.abort()` fallback so `shutdown()` never hangs.
  - Update `entry.latest_state` on `PollFailed` and `TaskPanicked`; allow `add_device_async` to replace any existing entry where `entry.handle.is_finished()` is `true` (closing/removing the old entry first).
  - Track `addr_key` on `DeviceEntry` (and keep `addr_key` in `pending_adds` until after `devices.insert`) so pre-connect duplicate detection matches `addr_key` accurately without race windows.
  - Emit `DeviceConnected` and `DeviceSpectrumRequested` *before* `DeviceRunner::spawn(...)` and remove the duplicate `Connecting` emission.
  - Gate `DeviceRemoved` / `DeviceSpectrumRemovalRequested` on `if removed`; drop non-terminal `DeviceEvent`s in `handle_device_event` if the device is no longer in `shared.devices` (eliminating post-removal empty `RealTimeBuffersUpdated`).
  - Coalesce stale `SpectrumUpdated` (and `StatusUpdated`) per device during `RunManager::poll()` so UI stalls don't trigger redundant ROI refits on every queued frame.
  - Forward `DeviceEvent::CommandFailed` as `RunManagerEvent::DeviceError`, emit `RunManagerEvent::DeviceSettingsUpdated` / `DeviceSettingApplied`, and report `try_send_command` errors in `*_all` bulk methods.
  - Subscribe `EventDispatcher` / `RunManager` to `SettingsEvent::SettingChanged` for `Category::Scanning` to call `run_mgr.set_poll_config(...)` live.
  - Store `RunManager` device key separately from display/instrument `device_id` on `Spectrogram` (`dispatcher.rs`, `spectrogram_manager.rs`) so `SpectrogramManager` never drops data when `UniqueInstrument::name` differs.
  - Log `tracing::error!` when recovering from poisoned locks; prune dead `RunManagerError` variants (`UnknownDevice`, `Factory`, `BluetoothNotImplemented`).
- **Frontend `&mut self` command boundary (`app_core.rs`, `run_manager.rs`, `luracs-egui`, `luracs-headless`, `luracs-mobile`):**
  - Make mutating `RunManager` methods `&mut self` (or `pub(crate)`), routing `luracs-egui`'s direct calls in `detectors.rs` and `detector_settings.rs` through `AppCommand` (already supported by `AppCommand::SendDeviceCommand`, `DisconnectDevice`, etc.), and verify `luracs-egui`, `luracs-headless`, and `luracs-mobile` compile cleanly.

---

### 5.4 Phase 4 — Mock Fidelity, Broken Test Repairs & Regression Suite

- Repair the 3 broken existing tests:
  - `raysid/tests.rs`: call `start_workers()` in `test_raysid_driver_active_tab_and_keepalive_packets` and assert parsed packets.
  - `digidart/tests.rs`: fix shifted mock reply queue in `test_digidart_controls_and_error_replies`.
  - `radiacode/tests.rs`: fix `duration_secs` fixture (`10u32` instead of `10.0f32`) and assert `spec.live_time`.
- Upgrade `MockDevice` (in-memory `HvControl`, `set_calibration`, `read_settings`, derive name from `address` when non-empty, time-scaled counts) and add an NMEA round-trip path for `MockGps` testing.
- Add targeted unit & integration tests for every Critical/High finding: cancellation during reconnect, `DeviceHandle` drop exit, `BackoffStrategy` overflow, `$GPGSV` validity persistence + XOR checksum + buffer cap, `raysid` worker startup & CPS checksum residues, `digidart` short-read error (no zero-pad), `identifinder` SSE death/timeout + `line_buf` cap + unit/sci-notation + batched `M`, `detective_x` SI units + `P1DT...`, `RunManager` zombie replacement, duplicate `addr_key` guard, event ordering, and live `PollConfig` propagation.

---

## 6. What's Left to the Builder

- Exact internal helper names and module organization (`cancel.rs` vs inline in `runner/mod.rs`, `usb_scan.rs` in `luracs-clients`).
- Exact timeout constants within the specified ranges (e.g., 15s SSE idle timeout, 5s per-device shutdown timeout, 50ms digiBase ack timeout).
- Exact `AppCommand` variant names for any missing GUI-to-RunManager commands (e.g., `StartAcquisitionAll`, `StopAcquisitionAll`, `RefreshDeviceSettings`).
