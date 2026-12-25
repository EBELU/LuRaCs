# `luracs-clients` & `RunManager` Hardening Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Eliminate all 56 audit findings across `crates/luracs-clients` and `RunManager`'s client interface in `crates/luracs-core` by unifying transport ownership and cooperative `CancelToken` cancellation, fixing radiation-safety/protocol/physics bugs across all 6 device drivers and GPS, hardening `RunManager`'s lifecycle and crate boundary, and upgrading mock fidelity and regression tests.

**Architecture:** Introduce a zero-dependency `CancelToken` (`tokio::sync::watch<bool>`) passed cooperatively into `DeviceLink::reconnect(&self, cancel: &CancelToken)`, `DeviceRunner`, and `RunManager` scans/connects; unify HTTP transport ownership via `Arc<HttpLink>`; add stream-health error reporting on push-worker drivers (`raysid`, `identifinder`); centralize USB enumeration & VID/PID auto-detection in `luracs-clients`; and enforce `&mut self` on mutating `RunManager` methods so all frontends route device actions through `AppCommand`.

**Tech Stack:** Rust 2024, `tokio`, `reqwest`, `nusb`, `serialport`, `btleplug`, `serde`, `tracing`.

**Spec:** `docs/superpowers/specs/2026-12-13-clients-runmanager-hardening-design.md`

## Global Constraints

- Zero new crate dependencies; never modify `Cargo.toml` or `Cargo.lock` (the user has pre-existing unstaged edits in `Cargo.lock`, `frontends/luracs-egui/Cargo.toml`, and a 1-line comment in `crates/luracs-clients/src/devices/radiacode/mod.rs` — leave those untouched and unstaged).
- Keep `BleBackend::connect(&self, target_name: &str, ...)` signature unchanged so `frontends/luracs-mobile`'s Kotlin bridge requires zero changes.
- Keep `digibase` `lld` (`170..180`) / `uld` (`176..192`) bit offsets unchanged with an explicit warning doc-comment until verified on physical hardware.
- Must pass `cargo test --workspace` and `cargo clippy --workspace --all-targets` under strict workspace clippy (`complexity`, `correctness`, `nursery`, `perf`, `style`, `suspicious` = `deny`).
- Atomic Conventional Commits after each verified task; never push to remote.

## Review Focus

1. **Cancelling `BleLink::reconnect` mid-scan:** Cancelling `CancelToken` during a 3-second BLE scan must run `adapter.stop_scan().await` before returning `Err(LinkError::Closed)` without leaking the scan or peripheral — pinned in Task 1 tests.
2. **Push-worker silent death (`raysid` & `identifinder`):** When `rx_task`/`ping_task` exits on BLE error or `identifinder` SSE hits idle timeout/EOF, the very next `read_realtime()`/`read_spectrum()` call must return `Err(DeviceError::Link(_))` instead of stale `Ok(...)` — pinned in Tasks 4 and 6 tests.
3. **Malformed / adversarial hardware frames:** Truncated USB replies (`digidart`), USB ZLPs (`digibase`), oversized `resp_len` / `i32` overflow (`radiacode`), newline-less SSE >1 MiB (`identifinder`), and `$GPGSV` + garbage serial streams (`gps.rs`) must never panic, OOM, or return false `Ok(())` — pinned in Tasks 3, 4, 5, and 6 tests.
4. **Zombie `DeviceEntry` & duplicate-connect race in `RunManager`:** Reconnecting a detector whose runner exited fatally (`PollFailed`/`TaskPanicked`) must succeed (replacing the finished entry), while concurrent connects to the same `addr_key` must be deduplicated cleanly before opening a second session — pinned in Tasks 8 and 10 tests.
5. **Frontend `&mut self` command boundary across workspace:** Making mutating `RunManager` methods `&mut self` must keep `luracs-egui`, `luracs-headless`, and `luracs-core` tests compiling and passing with zero direct `&self` mutations from `luracs-egui` render code — pinned in Task 9 verification.

---

## Phase 1: Lifecycle, Cancellation & Transport Safety

### Task 1: Zero-Dep `CancelToken`, `BackoffStrategy`/`ReconnectPolicy` Fixes, and `DeviceLink::reconnect` Hardening

**Files:**
- Create: `crates/luracs-clients/src/runner/cancel.rs`
- Modify: `crates/luracs-clients/src/runner/mod.rs` (export `cancel`)
- Modify: `crates/luracs-clients/src/link/{mod.rs, policy.rs, ble.rs, tcp.rs, usb.rs, mock.rs}`
- Modify: `crates/luracs-clients/src/devices/detective_x/driver.rs` (`HttpLink` impl)

**Interfaces:**
- Produces:
  - `pub struct CancelToken` (`new`, `cancel`, `is_cancelled`, `cancelled(&self) -> impl Future<Output = ()>`, `child(&self) -> Self`)
  - `DeviceLink::reconnect(&self, cancel: &CancelToken) -> Result<(), LinkError>` across all 5 links
  - `ReconnectPolicy::network_default() -> Self`
  - `HttpLink::new_with_probe(base_url, probe_path, policy)` (returning `Result<Self, DeviceError>` with no timeout-less fallback, probing with `error_for_status()`)

- [ ] **Step 1: Write failing unit tests for `CancelToken`, `BackoffStrategy`, `ReconnectPolicy`, `BleLink`, `TcpLink`, and `UsbLink`**

Pin:
- `cancel_token_resolves_when_already_cancelled_and_propagates_to_child`
- `backoff_exponential_and_linear_never_panic_on_huge_attempt` (`attempt = 1000`, `multiplier = 2.0`, `Linear` near `Duration::MAX`)
- `reconnect_policy_sub_ms_and_constant_zero_not_misidentified_as_never`
- `ble_reconnect_retries_not_found_and_stops_scan_on_cancel` *(Review Focus #1)*
- `tcp_link_reconnect_respects_policy_and_cancel_and_send_has_timeout`
- `usb_link_checks_short_write_and_maps_permission_denied`

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients link:: runner::cancel`
Expected: FAIL.

- [ ] **Step 3: Implement `CancelToken`, `policy.rs` fixes, and `DeviceLink::reconnect(&self, cancel: &CancelToken)` across all 5 links**

- `link/policy.rs`: `saturating_add` for `Linear`; `f64`-seconds clamped computation for `Exponential`; `elapsed >= *max` in `ReconnectLimit::is_exceeded`; explicit `enabled: bool` (or `MaxAttempts(0)`) for `never()` so `constant(Duration::ZERO)` works; add `ReconnectPolicy::network_default()`.
- `link/ble.rs`: always call `adapter.stop_scan().await` on success/error/cancel; check pre-cancelled watch in `scan()`; disconnect peripheral on partial-connect failure and before replacing `inner` in `reconnect()`; track notification pump `JoinHandle` and abort on `close()`/`Drop`; retry `NotFound` during `reconnect()` as `Transient` (keep missing adapter as `Fatal`); store `LinkStatus` in its own `std::sync::RwLock<LinkStatus>`; serialize `reconnect()` vs `close()` with closed flag; prefer exact `local_name` match before substring fallback; add structured `tracing`.
- `link/tcp.rs`: implement `ReconnectPolicy` backoff loop observing `cancel.cancelled()`; wrap `write_all` in timeout; guard `reconnect()` vs `close()` with generation/closed state.
- `link/usb.rs`: add write timeout to `bulk_out` and check `actual_len == data.len()`; map OS `PermissionDenied` on `dev_info.open()`; recover poisoned mutexes; add `tracing`.
- `detective_x/driver.rs` (`HttpLink`): implement `reconnect(&self, cancel: &CancelToken)` with policy backoff + `error_for_status()` health probe; map 502/503/504 to `LinkError::Transient`; remove `.unwrap_or_default()` timeout-less fallback.

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-clients && cargo clippy -p luracs-clients --all-targets`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/src/runner/cancel.rs crates/luracs-clients/src/runner/mod.rs crates/luracs-clients/src/link/ crates/luracs-clients/src/devices/detective_x/driver.rs
git commit -m "feat(clients): add CancelToken and harden BackoffStrategy and DeviceLink reconnect/timeouts"
```

---

### Task 2: Harden `DeviceRunner`, Unified Transport Ownership & `devices/mod.rs`

**Files:**
- Modify: `crates/luracs-clients/src/runner/{mod.rs, events.rs}`
- Modify: `crates/luracs-clients/src/device_wrapper_base.rs`
- Modify: `crates/luracs-clients/src/devices/mod.rs`
- Modify: `crates/luracs-clients/src/lib.rs`

**Interfaces:**
- Consumes: `CancelToken`, `DeviceLink::reconnect(&self, cancel: &CancelToken)`
- Produces:
  - `DeviceRunner::spawn_with_cancel(driver, link, poll_config, events_tx, cancel)` (and `spawn` delegating with a fresh token)
  - `DeviceEvent::CommandFailed { device: String, command: String, message: String }`
  - `pub struct ConnectOptions { pub use_gps: bool }` (with `Default`)
  - `DeviceAddress::Ble { name: String, address: Option<String> }`
  - `connect_device_with_options(kind, conn_type, address, options)` (with `connect_device` delegating with `Default`)

- [ ] **Step 1: Write failing tests in `runner/mod.rs`, `device_wrapper_base.rs`, and `devices/mod.rs`**

Pin:
- `runner_cancels_during_reconnect_and_exits_on_handle_drop_with_link_close`
- `runner_tolerates_three_consecutive_transient_errors_before_reconnect`
- `runner_does_not_emit_reconnected_when_on_reconnect_fails`
- `runner_emits_command_failed_on_driver_error_and_sanitizes_infinite_poll_config`
- `device_address_handles_ipv6_and_ble_address_and_conn_type_validation`

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients runner:: device_wrapper_base devices::`
Expected: FAIL.

- [ ] **Step 3: Implement `DeviceRunner` and `devices/mod.rs` hardening**

- Wire `CancelToken` into `DeviceRunner` and `DeviceHandle::drop`; match `cmd = self.command_rx.recv()` exiting on `None` or `events_tx.is_closed()`; run `stop_acquisition()` (bounded timeout) + `link.close().await` on every exit path (normal, fatal, cancel).
- Add `MAX_CONSECUTIVE_TRANSIENT_ERRORS = 3` for `LinkError::Timeout` / `DeviceError::Protocol`; propagate `on_reconnect()` errors into retry/failure; sanitize `PollConfig` (`0.05..=3600.0`, fallback `1.0`); remove dead `PollConfig::spectrum_interval`.
- Emit `DeviceEvent::CommandFailed` when `handle_command` returns `Err`; log `read_settings()` failure after `SetSetting`.
- Fix IPv6 parsing in `DeviceAddress::from_network_str` and bracketing in `devices::address_string`; validate `conn_type` per `DeviceKind`; add `DeviceAddress::Ble { name, address: Option<String> }` and `ConnectOptions { use_gps }`; recover poisoned driver registry locks; remove crate-wide `#![allow(dead_code)]` if clean (or scope tightly).

- [ ] **Step 4: Run workspace check & tests**

Run: `cargo test -p luracs-clients && cargo clippy -p luracs-clients --all-targets`
Expected: PASS (note: update any `DeviceAddress::Ble` pattern matches in `luracs-core`/`luracs-egui`/`luracs-headless` to compile cleanly in the same commit or keep `address: None` helper).

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/ crates/luracs-core/ frontends/
git commit -m "feat(clients): harden DeviceRunner cancellation, error tolerance, CommandFailed, and addressing"
```

---

### Task 3: Harden `CpsEstimator` & `Gps` + Phase 1 Cohesion Checkpoint

**Files:**
- Modify: `crates/luracs-clients/src/driver/rate_estimator.rs`
- Modify: `crates/luracs-clients/src/gps.rs`

**Interfaces:**
- Produces:
  - `CpsEstimator::update` rejecting non-finite inputs and sub-`1e-3`s `delta_live` without poisoning baseline
  - `Gps::poll_checked(&mut self) -> Result<Option<GpsData>, String>` (or `Gps::poll` propagating fatal serial I/O errors cleanly)

- [ ] **Step 1: Write failing tests in `rate_estimator.rs` and `gps.rs`**

Pin:
- `cps_estimator_ignores_nan_and_inf_without_poisoning_baseline`
- `gps_gpgsv_does_not_reset_valid_to_false` *(Review Focus #3)*
- `gps_rejects_bad_xor_checksum_invalid_coords_and_caps_buffer_at_4kib` *(Review Focus #3)*
- `gps_supports_all_gnss_talkers_and_lf_only_sentences`
- `gps_propagates_fatal_serial_io_error`

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients rate_estimator gps`
Expected: FAIL.

- [ ] **Step 3: Implement `CpsEstimator` and `Gps` fixes**

- `rate_estimator.rs`: guard `!total_counts.is_finite() || !livetime_secs.is_finite()`, reject `delta_live < 1e-3` without advancing baseline.
- `gps.rs`: `valid: Option<bool>` in parsed sentence merged via `new.valid.unwrap_or(self.data.valid)`; 4 KiB buffer cap dropping oldest bytes; split on `\n` (trim `\r`); verify `*XX` XOR checksum when present; strict hemisphere (`N`/`S`, `E`/`W`), finite, and `-90..=90`/`-180..=180` checks; accept `$GP`/`$GN`/`$GL`/`$GA`/`$GB`/`$BD`; propagate non-`TimedOut`/`WouldBlock` errors from `PlatformSerialPort::read_available`.

- [ ] **Step 4: Phase 1 Cohesion Checkpoint**

Run: `cargo test -p luracs-clients && cargo clippy -p luracs-clients --all-targets`
Expected: All `luracs-clients` tests PASS, 0 clippy warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/src/driver/rate_estimator.rs crates/luracs-clients/src/gps.rs
git commit -m "fix(clients): harden CpsEstimator NaN safety and GPS NMEA/checksum/validity handling"
```

---

## Phase 2: Radiation Safety, Protocol Parsing & Physics Correctness

### Task 4: Harden `radiacode` & `raysid` Drivers (and Repair Broken Tests)

**Files:**
- Modify: `crates/luracs-clients/src/devices/radiacode/{driver.rs, protocol.rs, tests.rs}` (preserve unstaged comment in `radiacode/mod.rs`)
- Modify: `crates/luracs-clients/src/devices/raysid/{mod.rs, driver.rs, protocol.rs, tests.rs}`

**Interfaces:**
- Produces:
  - `RadiacodeDriver` serialized with `io_lock`, bounded `MAX_PACKET_LEN = 65_536`, persistent RX buffer, safe `decode_counts_v1`, fixed `battery_pct`
  - `raysid::connect_ble` starting workers via `on_reconnect()`, stream-health `LinkError` propagation on `read_*`, fixed `verify_cps_checksum`, `read_settings()` + persisted `EnergyRange`

- [ ] **Step 1: Write failing tests in `radiacode/tests.rs` and `raysid/tests.rs`**

Pin:
- `radiacode`: fix `duration_secs` fixture (`10u32`) and assert `spec.live_time == 10.0`; add tests for `resp_len > MAX_PACKET_LEN`, coalesced frames, `decode_counts_v1` `i32` overflow, `charge_level >= 25600` -> `100%`, `set_calibration` rejecting `NaN`/`Inf`.
- `raysid`: fix `test_raysid_driver_active_tab_and_keepalive_packets` to call `start_workers()` and assert parsed values; add tests for `verify_cps_checksum` with `(len - 4) % 3 != 0` (including `len == 20` and `len > 20`), `rx_task` disconnect returning `Err(DeviceError::Link(_))` from `read_realtime()` *(Review Focus #2)*, `cps == 0.0` accepted, `SpectrumAccumulator::insert` with `start_ch > len`, `read_settings()`/`apply_setting()`/`reset_spectrum()` preserving `EnergyRange`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients devices::radiacode devices::raysid`
Expected: FAIL.

- [ ] **Step 3: Implement `radiacode` and `raysid` fixes per Section 5.2 of the spec**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-clients devices::radiacode devices::raysid && cargo clippy -p luracs-clients --all-targets`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/src/devices/radiacode/driver.rs crates/luracs-clients/src/devices/radiacode/protocol.rs crates/luracs-clients/src/devices/radiacode/tests.rs crates/luracs-clients/src/devices/raysid/
git commit -m "fix(clients): harden RadiaCode and RaySID protocol parsing, worker startup, and disconnect reporting"
```

---

### Task 5: Harden `digibase` & `digidart` Drivers (and Repair Broken Tests)

**Files:**
- Modify: `crates/luracs-clients/src/devices/digibase/{driver.rs, protocol.rs, tests.rs}`
- Modify: `crates/luracs-clients/src/devices/digidart/{driver.rs, protocol.rs, tests.rs}`

**Interfaces:**
- Produces:
  - `DigiBaseDriver` with `sync_read_status()` guard, 50 ms ack timeout propagating non-timeout `LinkError`s, ZLP-safe `send_and_read`, aligned schema bounds (`0..=1198.75`, `0.25..2.0`, `0..=1023`), documented `lld`/`uld` overlap warning
  - `DigiDartDriver` with strict `send_recv` (no zero-padding), aligned fine gain `[0.45, 1.0]`, `read_settings()`, bounded `conv_gain`, RAII `hv_ramping`, `dead_time`, single spectrum read per poll

- [ ] **Step 1: Write failing tests in `digibase/tests.rs` and `digidart/tests.rs`**

Pin:
- `digibase`: `send_and_read` continues across empty USB ZLP chunks; `write_status_register` propagates `LinkError::Disconnected`; `read_hv_adc_locked` syncs status before writing; `set_lld(1024)` / `NaN` rejected instead of wrapping to `0`; HV `801.25 V` rounds accurately; `dead_time` populated.
- `digidart`: fix shifted mock reply queue in `test_digidart_controls_and_error_replies`; `send_recv` returns `Err` on short/empty USB reply instead of zero-padding *(Review Focus #3)*; `conv_gain` out of bounds rejected; `read_settings()` returns HV/gain/LLD/ULD; `set_hv(f64::INFINITY)` rejected; fine gain schema matches `[0.45, 1.0]`; `hv_ramping` resets on drop.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients devices::digibase devices::digidart`
Expected: FAIL.

- [ ] **Step 3: Implement `digibase` and `digidart` fixes per Section 5.2 of the spec**

- [ ] **Step 4: Run tests and clippy**

Run: `cargo test -p luracs-clients devices::digibase devices::digidart && cargo clippy -p luracs-clients --all-targets`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/src/devices/digibase/ crates/luracs-clients/src/devices/digidart/
git commit -m "fix(clients): harden digiBase and digiDART USB framing, schema bounds, and settings readback"
```

---

### Task 6: Harden `detective_x` & `identifinder` Drivers + Phase 2 Cohesion Checkpoint

**Files:**
- Modify: `crates/luracs-clients/src/devices/detective_x/{mod.rs, driver.rs, protocol.rs, tests.rs}`
- Modify: `crates/luracs-clients/src/devices/identifinder/{mod.rs, driver.rs, protocol.rs, tests.rs}`
- Modify: `crates/luracs-clients/src/devices/mod.rs` (wire shared `Arc<HttpLink>` and `options.use_gps`)

**Interfaces:**
- Produces:
  - `DetectiveXDriver` & `IdentifinderDriver` sharing `Arc<HttpLink>` with `DeviceRunner`
  - `IdentifinderDriver` reporting SSE death / 15s idle timeout via `DeviceError::Link` on `read_*`, capped `1 MiB` `line_buf`, multi-message `Vec<SignalRPayload>`, unit & scientific-notation normalization

- [ ] **Step 1: Write failing tests in `detective_x/tests.rs` and `identifinder/tests.rs`**

Pin:
- `detective_x`: `extract_gamma_current` converts `nSv/h`, `mSv/h`, `Sv/h` to `µSv/h`; `parse_iso_duration` handles `P1DT2H3M4.5S` and rejects negative/overflow; Kelvin `298.15 K` -> `25.00 °C`; GPS `(0.0, -0.1)` and `(51.5, 0.0)` are valid while `(0.0, 0.0)` is invalid.
- `identifinder`: SSE disconnect / idle timeout causes `read_realtime()`/`read_spectrum()` to return `Err(DeviceError::Link(_))` *(Review Focus #2)*; newline-less stream `> 1 MiB` aborts with error *(Review Focus #3)*; `parse_stream_line` returns all batched `"M"` payloads; `parse_leading_number` normalizes `"450 nSv/h"`, `"1.2 mSv/h"`, `"1.2e-3 uSv/h"`; `parse_seconds` handles `"54.0 S"` and `"1.5 min"`; `stop_acquisition()` -> `start_acquisition()` restarts SSE stream; `reset_spectrum()` clears cached spectrum; `Misc`-only frames update realtime cache.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients devices::detective_x devices::identifinder`
Expected: FAIL.

- [ ] **Step 3: Implement `detective_x` and `identifinder` fixes per Section 5.2 of the spec**

- [ ] **Step 4: Phase 2 Cohesion Checkpoint**

Run: `cargo test -p luracs-clients && cargo clippy -p luracs-clients --all-targets`
Expected: All `luracs-clients` unit tests PASS, 0 clippy warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/src/devices/detective_x/ crates/luracs-clients/src/devices/identifinder/ crates/luracs-clients/src/devices/mod.rs
git commit -m "fix(clients): harden DetectiveX and identiFINDER SSE health, unit scaling, and shared HttpLink"
```

---

## Phase 3: `RunManager` ↔ Client Boundary & Event Hygiene

### Task 7: Centralize USB Enumeration & VID/PID Auto-Detection in `luracs-clients` + Fix `connections.rs` & Serial GPS

**Files:**
- Create: `crates/luracs-clients/src/usb_scan.rs`
- Modify: `crates/luracs-clients/src/lib.rs` (export `usb_scan`)
- Modify: `crates/luracs-core/src/core/{connections.rs, run_manager.rs, events.rs}`
- Modify: `frontends/luracs-headless/src/script_engine.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/connections/usb.rs`

**Interfaces:**
- Produces:
  - `luracs_clients::usb_scan::{UsbDeviceInfo, scan_usb_devices, identify_usb_device, identify_ble_device}`
  - `RunManager::find_usb(&mut self)` (`spawn_blocking` -> `RunManagerEvent::UsbFound(Vec<UsbDeviceInfo>)`)
  - `AppCommand::ConnectDevice` carrying `use_gps: bool` and `DeviceAddress::Ble { name, address }`
  - `RunManager::disconnect_gps` (replacing `set_gps(bool)`) and safe `connect_serial_gps` (open new before closing old; emit `GpsConnection(false)` + `GpsError` on fatal serial read error)

- [ ] **Step 1: Write failing tests for USB identification, `connections.rs` plumbing (`use_gps`, BLE MAC), and `Gps` reconnect failure preserving `has_gps`**

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients usb_scan && cargo test -p luracs-core connections run_manager`
Expected: FAIL.

- [ ] **Step 3: Implement `usb_scan.rs` and migrate `connections.rs`, `run_manager.rs`, `script_engine.rs`, and `usb.rs`**

- [ ] **Step 4: Run tests and clippy across affected crates**

Run: `cargo test -p luracs-clients -p luracs-core -p luracs-headless -p luracs-egui && cargo clippy --workspace --all-targets`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/ crates/luracs-core/ frontends/luracs-headless/ frontends/luracs-egui/src/gui/windows/connections/usb.rs
git commit -m "refactor(clients,core): centralize USB scanning and VID/PID tables in luracs-clients and plumb use_gps/BLE MAC"
```

---

### Task 8: Harden `RunManager` Lifecycle, Concurrency, Event Ordering, `PollConfig` & `SpectrogramManager`

**Files:**
- Modify: `crates/luracs-core/src/core/{run_manager.rs, events.rs, dispatcher.rs, spectrogram_manager.rs}`

**Interfaces:**
- Consumes: `CancelToken`, `DeviceEvent::CommandFailed`
- Produces:
  - `RunManagerEvent::DeviceSettingsUpdated { name, values }` and `RunManagerEvent::DeviceSettingApplied { name, id, result }`
  - Coalesced `SpectrumUpdated` / `StatusUpdated` draining in `RunManager::poll()`
  - `Spectrogram::connection_key` matched separately from display `device_id`

- [ ] **Step 1: Write failing tests in `run_manager.rs`, `dispatcher.rs`, and `spectrogram_manager.rs`**

Pin:
- `run_manager_replaces_finished_zombie_device_and_dedups_by_addr_key` *(Review Focus #4)*
- `run_manager_emits_connected_and_spectrum_requested_before_frames`
- `run_manager_coalesces_backlog_spectra_and_drops_post_removal_events`
- `run_manager_shutdown_cancels_in_flight_tasks_with_bounded_timeout`
- `dispatcher_propagates_live_scanning_poll_config_to_run_manager`
- `spectrogram_manager_ingests_data_when_instrument_name_differs_from_device_key`

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-core run_manager dispatcher spectrogram_manager`
Expected: FAIL.

- [ ] **Step 3: Implement all Section 5.3 `RunManager` / `EventDispatcher` / `SpectrogramManager` fixes**

- Root `CancelToken` on `RunManagerShared` cancelled on `shutdown()`, propagated to `DeviceRunner`, `add_device_async`, and tracked BLE scan cancel handles; 5s timeout + `abort()` fallback per device on shutdown.
- Update `entry.latest_state` on `PollFailed`/`TaskPanicked`; allow replacing `entry.handle.is_finished()` on reconnect; track `addr_key` on `DeviceEntry` and keep `addr_key` in `pending_adds` until after `devices.insert`.
- Emit `DeviceConnected` + `DeviceSpectrumRequested` before `DeviceRunner::spawn`; remove duplicate `Connecting` and `Stopped` emissions; gate `DeviceRemoved` on `if removed`; drop non-terminal events for removed devices.
- Coalesce queued `SpectrumUpdated`/`StatusUpdated` per device in `poll()`; forward `CommandFailed` + `DeviceSettingsUpdated`/`DeviceSettingApplied`; report bulk `try_send_command` errors; subscribe to `Category::Scanning` changes; log poisoned lock recovery; prune dead `RunManagerError` variants.

- [ ] **Step 4: Run workspace tests and clippy**

Run: `cargo test --workspace && cargo clippy --workspace --all-targets`
Expected: PASS, 0 warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-core/
git commit -m "fix(core): harden RunManager lifecycle, duplicate guard, event ordering, PollConfig sync, and Spectrogram matching"
```

---

### Task 9: Enforce `&mut self` Command Boundary on `RunManager` + Phase 3 Cohesion Checkpoint

**Files:**
- Modify: `crates/luracs-core/src/core/{run_manager.rs, app_core.rs, events.rs, dispatcher.rs}`
- Modify: `frontends/luracs-egui/src/app.rs`
- Modify: `frontends/luracs-egui/src/gui/tabs/detectors.rs`
- Modify: `frontends/luracs-egui/src/gui/windows/detector_settings.rs`
- Modify: `frontends/luracs-headless/src/` (any `&self` `RunManager` mutation call sites if needed)

**Interfaces:**
- Produces:
  - All mutating/side-effecting methods on `RunManager` (`add_device`, `remove_device`, `send_device_command`, `start_acquisition_all`, `stop_acquisition_all`, `reset_all_spectra`, `set_poll_config`, `find_bluetooth`, `connect_bluetooth_list`, `find_usb`, `connect_serial_gps`, `disconnect_gps`) require `&mut self` (or `pub(crate)`)
  - All `luracs-egui` device actions routed through `AppCommand` (no direct `core.run_manager().send_device_command(...)` during render)

- [ ] **Step 1: Audit all call sites of mutating `RunManager` methods across `crates/` and `frontends/` (including `frontends/luracs-mobile/src-tauri/src/`)**

- [ ] **Step 2: Convert mutating `RunManager` methods to `&mut self` and add any missing `AppCommand` variants (`StartAcquisitionAll`, `StopAcquisitionAll`, `RefreshDeviceSettings`, etc.) in `events.rs` / `dispatcher.rs`**

- [ ] **Step 3: Migrate `luracs-egui` (`detectors.rs`, `detector_settings.rs`, `app.rs`) and `luracs-headless` (and verify `luracs-mobile/src-tauri` if it calls any of those methods) to route through `AppCommand`**

- [ ] **Step 4: Phase 3 Cohesion Checkpoint**

Run:
1. `cargo test --workspace && cargo clippy --workspace --all-targets`
2. Check `luracs-mobile` Rust crate compilation if toolchain/targets allow: `cargo check --manifest-path frontends/luracs-mobile/src-tauri/Cargo.toml`
3. Verify zero direct `core.run_manager().send_device_command` / `.remove_device` / `.add_device` calls in `frontends/luracs-egui/src/gui/`:
   `rg 'run_manager\(\)\.(send_device_command|remove_device|add_device|start_acquisition_all|stop_acquisition_all|reset_all_spectra)' frontends/luracs-egui/src`
Expected: Zero matches, all workspace tests and clippy PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-core/ frontends/luracs-egui/ frontends/luracs-headless/
git commit -m "refactor(core,egui): enforce &mut self on RunManager mutations and route frontend device actions through AppCommand"
```

---

## Phase 4: Mock Fidelity & Cross-Crate Integration Regression Suite

### Task 10: Upgrade `MockDevice` / `MockGps` Fidelity & Add Cross-Crate Regression Suite

**Files:**
- Modify: `crates/luracs-clients/src/{mock_client.rs, mock_gps.rs}`
- Create: `crates/luracs-core/tests/run_manager_client_regression.rs`

**Interfaces:**
- Produces:
  - `MockDevice` implementing in-memory `HvControl`, `set_calibration`, `read_settings`, name derived from `address` when non-empty, time-scaled spectrum counts
  - `MockGps` NMEA sentence round-trip helper exercising `gps::feed_nmea_bytes`
  - End-to-end `RunManager` + `luracs-clients` regression suite in `crates/luracs-core/tests/run_manager_client_regression.rs`

- [ ] **Step 1: Write failing tests for `MockDevice` settings/calibration/multi-instance naming, `MockGps` NMEA round-trip, and `run_manager_client_regression.rs`**

Pin in `crates/luracs-core/tests/run_manager_client_regression.rs`:
- Zombie device replacement on reconnect after fatal `PollFailed`
- Concurrent duplicate `addr_key` dedup
- `DeviceConnected` + `DeviceSpectrumRequested` ordering before first `SpectrumUpdated`
- Live `Category::Scanning` `PollConfig` propagation
- Bounded `RunManager::shutdown()` cancellation while a device is mid-reconnect
- `DeviceEvent::CommandFailed` -> `RunManagerEvent::DeviceError` propagation

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p luracs-clients mock_ && cargo test -p luracs-core --test run_manager_client_regression`
Expected: FAIL.

- [ ] **Step 3: Upgrade `MockDevice` and `MockGps` and finalize `run_manager_client_regression.rs`**

- [ ] **Step 4: Run full workspace verification**

Run:
1. `cargo test --workspace`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `git status --short` (confirm `Cargo.lock`, `frontends/luracs-egui/Cargo.toml`, and `radiacode/mod.rs` user edits remain untouched)
Expected: All workspace tests PASS, 0 clippy warnings.

- [ ] **Step 5: Commit**

```bash
git add crates/luracs-clients/src/mock_client.rs crates/luracs-clients/src/mock_gps.rs crates/luracs-core/tests/run_manager_client_regression.rs
git commit -m "test(clients,core): upgrade MockDevice/MockGps fidelity and add RunManager client regression suite"
```
