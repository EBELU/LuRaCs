use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use luracs_core::logging::LogBuffer;
use luracs_core::settings::{Settings, SharedSettings, SharedSettingsExt};
use luracs_core::{AppCore, IoManager, RunManager, SpectrogramManager, SpectrumManager};
use tauri::async_runtime::JoinHandle;

pub struct MobileState {
    core: Arc<Mutex<AppCore>>,
    stream_task: Mutex<Option<JoinHandle<()>>>,
    gps_task: Mutex<Option<JoinHandle<()>>>,
    pmtiles_dir: PathBuf,
}

impl MobileState {
    pub fn new(pmtiles_dir: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        let core = build_app_core()?;
        Ok(Self {
            core: Arc::new(Mutex::new(core)),
            stream_task: Mutex::new(None),
            gps_task: Mutex::new(None),
            pmtiles_dir,
        })
    }

    pub fn pmtiles_dir(&self) -> &Path {
        &self.pmtiles_dir
    }

    /// Runs a short synchronous closure against `AppCore` while holding its mutex.
    /// Never hold this lock across `.await` points.
    pub fn with_core<R>(&self, f: impl FnOnce(&mut AppCore) -> R) -> Result<R, String> {
        let mut guard = self
            .core
            .lock()
            .map_err(|_| "failed to lock AppCore".to_string())?;
        Ok(f(&mut guard))
    }

    /// Returns a cloned handle to `AppCore` for long-running background tasks.
    pub fn core_handle(&self) -> Arc<Mutex<AppCore>> {
        Arc::clone(&self.core)
    }

    pub fn replace_stream_task(&self, handle: JoinHandle<()>) -> Result<(), String> {
        let mut guard = self
            .stream_task
            .lock()
            .map_err(|_| "failed to lock stream state".to_string())?;
        if let Some(existing) = guard.take() {
            existing.abort();
        }
        *guard = Some(handle);
        Ok(())
    }

    pub fn abort_stream_task(&self) -> Result<(), String> {
        let mut guard = self
            .stream_task
            .lock()
            .map_err(|_| "failed to lock stream state".to_string())?;
        if let Some(existing) = guard.take() {
            existing.abort();
        }
        Ok(())
    }

    pub fn replace_gps_task(&self, handle: JoinHandle<()>) -> Result<(), String> {
        let mut guard = self
            .gps_task
            .lock()
            .map_err(|_| "failed to lock GPS task state".to_string())?;
        if let Some(existing) = guard.take() {
            existing.abort();
        }
        *guard = Some(handle);
        Ok(())
    }

    pub fn abort_gps_task(&self) -> Result<(), String> {
        let mut guard = self
            .gps_task
            .lock()
            .map_err(|_| "failed to lock GPS task state".to_string())?;
        if let Some(existing) = guard.take() {
            existing.abort();
        }
        Ok(())
    }
}

impl Drop for MobileState {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.stream_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.gps_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

fn build_app_core() -> Result<AppCore, Box<dyn std::error::Error>> {
    let mut settings = Settings::new()?;
    let _ = settings.load();
    settings.headless = true;
    let shared_settings: SharedSettings = Arc::new(RwLock::new(settings));

    let (run_manager, spectrum_manager, spectrogram_manager, io_manager) = {
        let s = shared_settings.read_settings();
        (
            RunManager::from_settings(&s)?,
            SpectrumManager::from_settings(&s)?,
            SpectrogramManager::new(),
            IoManager::from_settings(&s),
        )
    };

    Ok(AppCore::new(
        shared_settings,
        run_manager,
        spectrum_manager,
        luracs_core::RoiManager::new(),
        spectrogram_manager,
        io_manager,
        None,
        Arc::new(LogBuffer::new(1024)),
    ))
}
