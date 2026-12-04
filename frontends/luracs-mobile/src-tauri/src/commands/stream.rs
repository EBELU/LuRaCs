use std::time::Duration;

use luracs_core::{AppCommand, AppEvent, RunManagerEvent};
use tauri::State;
use tauri::ipc::Channel;

use crate::state::MobileState;

const CORE_TICK_MS: u64 = 50; // 20 Hz AppCore dispatch cadence

/// Starts stepping the real `luracs_core::AppCore` and streams live
/// `RunManagerEvent::SpectrumUpdated` frames as little-endian `f32` bytes over
/// Tauri's binary `Channel`. Uses `RunManager::add_mock_device()` if no detector
/// is attached yet.
#[tauri::command]
pub fn start_spectrum_stream(
    state: State<'_, MobileState>,
    on_frame: Channel<tauri::ipc::Response>,
) -> Result<(), String> {
    state.with_core(|core| {
        if core.run_manager().list_devices().is_empty() {
            core.send_command(AppCommand::AddMockDevice);
        }
        core.send_command(AppCommand::StartAcquisitionAll);
    })?;

    let core = state.core_handle();
    let handle = tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(CORE_TICK_MS));

        loop {
            interval.tick().await;
            let frames: Vec<Vec<u8>> = {
                let Ok(mut core_guard) = core.lock() else {
                    break;
                };
                let events = core_guard.step();
                events
                    .into_iter()
                    .filter_map(|ev| match ev {
                        AppEvent::Run(RunManagerEvent::SpectrumUpdated { data, .. }) => {
                            let mut bytes = Vec::with_capacity(
                                data.y_axis.len() * std::mem::size_of::<f32>(),
                            );
                            for &v in &data.y_axis {
                                bytes.extend_from_slice(&(v as f32).to_le_bytes());
                            }
                            Some(bytes)
                        }
                        _ => None,
                    })
                    .collect()
            };

            for bytes in frames {
                if on_frame.send(tauri::ipc::Response::new(bytes)).is_err() {
                    return;
                }
            }
        }
    });

    tracing::info!("Started mobile spectrum stream");
    state.replace_stream_task(handle)
}

#[tauri::command]
pub fn stop_spectrum_stream(state: State<'_, MobileState>) -> Result<(), String> {
    tracing::info!("Stopping mobile spectrum stream");
    state.with_core(|core| {
        let _ = core.step_with_commands([AppCommand::StopAcquisitionAll]);
    })?;
    state.abort_stream_task()
}
