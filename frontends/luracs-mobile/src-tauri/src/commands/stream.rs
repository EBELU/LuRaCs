use luracs_core::AppCommand;
use tauri::State;
use tauri::ipc::Channel;

use crate::dto::{BootstrapSnapshotDto, CoreEventBatchDto};
use crate::state::MobileState;

/// Legacy Phase-0 stream command preserved for TypeScript compatibility:
/// attaches a mock detector if none is connected, starts acquisition, and registers
/// `on_frame` on `MobileState`'s unified 20 Hz ticker (emitting raw `f32` LE arrays).
#[tauri::command]
pub fn start_spectrum_stream(
    state: State<'_, MobileState>,
    on_frame: Channel<tauri::ipc::Response>,
) -> Result<(), String> {
    let mut cmds = Vec::new();
    let is_empty = state.with_core(|core| core.run_manager().list_devices().is_empty())?;
    if is_empty {
        cmds.push(AppCommand::AddMockDevice);
    }
    cmds.push(AppCommand::StartAcquisitionAll);
    state.set_legacy_spectrum_subscriber(on_frame)?;
    state.send_commands(cmds)?;
    tracing::info!("Registered legacy spectrum stream subscriber on 20 Hz ticker");
    Ok(())
}

#[tauri::command]
pub fn stop_spectrum_stream(state: State<'_, MobileState>) -> Result<(), String> {
    tracing::info!("Stopping legacy mobile spectrum stream");
    state.clear_legacy_spectrum_subscribers()?;
    state.execute_commands_now([AppCommand::StopAcquisitionAll])
}

/// Tier 1: Subscribes to little-endian binary 1D spectrum frames
/// (`[u8 version=1, u8 flags, u16 name_len, utf8 name, u32 channels, f64 live_time,
///   f64 real_time, u64 total_counts, f64 bg_live_time, u64 bg_counts, u32 x_axis_hash,
///   f32[channels] fg_y, optional f32[channels] bg_y, optional f32[channels] x_kev]`),
/// eliding `x_kev` on subsequent frames when `x_axis_hash` has not changed for this subscriber.
#[tauri::command]
pub fn subscribe_spectrum_frames(
    state: State<'_, MobileState>,
    channel: Channel<tauri::ipc::Response>,
) -> Result<(), String> {
    state.add_spectrum_frame_subscriber(channel)
}

/// Tier 1: Subscribes to little-endian binary 2D spectrogram waterfall frames
/// (`[u8 version=1, u8 flags (bit0=is_paused), u16 name_len, utf8 name, u32 n_rows,
///   u32 channels, f64 save_interval, f64 total_dose_sv, f64[n_rows] timestamps,
///   f32[channels] x_kev, f32[n_rows * channels] waterfall]`), optionally filtered to `db_name`.
#[tauri::command]
pub fn subscribe_spectrogram_frames(
    state: State<'_, MobileState>,
    db_name: Option<String>,
    channel: Channel<tauri::ipc::Response>,
) -> Result<(), String> {
    state.add_spectrogram_frame_subscriber(db_name, channel)
}

/// Tier 2: Returns the complete bootstrap snapshot (detectors + HV/Gain capabilities,
/// GPS status, spectra metadata + 1D ROIs + evaluated `FitGroupCurveDto` polylines,
/// spectrograms + spectrogram ROIs, theme tokens + color scheme, and settings).
#[tauri::command]
pub fn get_bootstrap_snapshot(
    state: State<'_, MobileState>,
) -> Result<BootstrapSnapshotDto, String> {
    state.build_bootstrap_snapshot()
}

/// Tier 2: Subscribes to coalesced 20 Hz `CoreEventBatchDto` JSON notifications.
#[tauri::command]
pub fn subscribe_core_events(
    state: State<'_, MobileState>,
    channel: Channel<CoreEventBatchDto>,
) -> Result<(), String> {
    state.add_core_event_subscriber(channel)
}

/// Explicitly removes a Tauri `Channel` subscriber by its numeric `channel_id`
/// so Rust drops the sender and frees JS callback registrations immediately on unmount.
#[tauri::command]
pub fn unsubscribe_channel(state: State<'_, MobileState>, channel_id: u32) -> Result<(), String> {
    state.unsubscribe_channel(channel_id)
}
