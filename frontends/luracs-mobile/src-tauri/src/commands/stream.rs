//! Tauri commands for Tier-1 binary frame channels and Tier-2 bootstrap/event subscriptions.

use luracs_core::AppCommand;
use tauri::State;
use tauri::ipc::Channel;

use crate::dto::{BootstrapSnapshotDto, CoreEventBatchDto};
use crate::state::MobileState;

/// Registers a legacy Phase-0 raw `f32` spectrum stream subscriber and starts acquisition.
///
/// Attaches a mock detector if none is connected and emits raw little-endian `f32` channel arrays
/// on the 20 Hz ticker.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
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

/// Clears legacy Phase-0 spectrum subscribers and stops acquisition on all detectors.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn stop_spectrum_stream(state: State<'_, MobileState>) -> Result<(), String> {
    tracing::info!("Stopping legacy mobile spectrum stream");
    state.clear_legacy_spectrum_subscribers()?;
    state.execute_commands_now([AppCommand::StopAcquisitionAll])
}

/// Subscribes to Tier-1 little-endian binary 1D spectrum frames.
///
/// See [`crate::frames::encode_spectrum_frame`] for the exact wire layout. Elides `x_kev`
/// on subsequent frames when `x_axis_hash` is unchanged for this subscriber.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn subscribe_spectrum_frames(
    state: State<'_, MobileState>,
    channel: Channel<tauri::ipc::Response>,
) -> Result<(), String> {
    state.add_spectrum_frame_subscriber(channel)
}

/// Subscribes to Tier-1 little-endian binary 2D spectrogram waterfall frames, optionally filtered to `db_name`.
///
/// See [`crate::frames::encode_spectrogram_frame`] for the exact wire layout.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn subscribe_spectrogram_frames(
    state: State<'_, MobileState>,
    db_name: Option<String>,
    channel: Channel<tauri::ipc::Response>,
) -> Result<(), String> {
    state.add_spectrogram_frame_subscriber(db_name, channel)
}

/// Returns the Tier-2 [`BootstrapSnapshotDto`] containing full initial UI state.
///
/// # Errors
///
/// Returns an error message if internal state mutexes are poisoned.
#[tauri::command]
pub fn get_bootstrap_snapshot(
    state: State<'_, MobileState>,
) -> Result<BootstrapSnapshotDto, String> {
    state.build_bootstrap_snapshot()
}

/// Subscribes to Tier-2 coalesced 20 Hz [`CoreEventBatchDto`] JSON event batches.
///
/// # Errors
///
/// Returns an error message if the subscribers mutex is poisoned.
#[tauri::command]
pub fn subscribe_core_events(
    state: State<'_, MobileState>,
    channel: Channel<CoreEventBatchDto>,
) -> Result<(), String> {
    state.add_core_event_subscriber(channel)
}

/// Removes a Tauri `Channel` subscriber by its numeric `channel_id`.
///
/// # Errors
///
/// Returns an error message if the subscribers mutex is poisoned.
#[tauri::command]
pub fn unsubscribe_channel(state: State<'_, MobileState>, channel_id: u32) -> Result<(), String> {
    state.unsubscribe_channel(channel_id)
}
