//! Background ROI peak-fitting worker with generation-based cancellation
//! and live-spectrum refit coalescing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use luracs_numerics::{Fit, PeakFitOptions, RoiFitRequest, fit_roi_peaks_cancellable};
use serde_json::{Map, Value};

/// Minimum interval between background refit dispatches for live `SpectrumUpdated` ticks.
const LIVE_REFIT_MIN_INTERVAL: Duration = Duration::from_millis(500);

/// Snapshot of a single `(spectrum, roi_group)` fitting request sent to the worker thread.
pub(super) struct AsyncFitJob {
    pub(super) bg_live_time: Option<f64>,
    pub(super) bg_y_axis: Option<Vec<f64>>,
    pub(super) bounds: Vec<(f64, f64)>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) fg_live_time: f64,
    pub(super) fg_y_axis: Vec<f64>,
    pub(super) generation: u64,
    pub(super) group_bounds: (f64, f64),
    pub(super) group_key: String,
    pub(super) meta_data: Map<String, Value>,
    pub(super) options: PeakFitOptions,
    pub(super) per_counts: Vec<f64>,
    pub(super) spectrum_name: String,
    pub(super) tags: Vec<String>,
    pub(super) x_axis: Vec<f64>,
}

/// Completed fitting result returned from the background worker thread.
pub(super) struct AsyncFitOutcome {
    pub(super) fg_live_time: f64,
    pub(super) fit_list: Vec<Option<Fit>>,
    pub(super) generation: u64,
    pub(super) group_bounds: (f64, f64),
    pub(super) group_key: String,
    pub(super) meta_data: Map<String, Value>,
    pub(super) per_counts: Vec<f64>,
    pub(super) spectrum_name: String,
    pub(super) tags: Vec<String>,
}

/// Single-worker background ROI fitter with per-`(spectrum, group)` cancellation
/// and coalesced throttling for high-rate live `SpectrumUpdated` events.
pub(super) struct AsyncRoiFitWorker {
    dirty_live_spectra: BTreeSet<String>,
    in_flight: BTreeMap<(String, String), (u64, Arc<AtomicBool>)>,
    last_live_dispatch: HashMap<String, Instant>,
    next_generation: u64,
    result_rx: Receiver<AsyncFitOutcome>,
    tx: Option<Sender<AsyncFitJob>>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for AsyncRoiFitWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncRoiFitWorker")
            .field("dirty_live_spectra", &self.dirty_live_spectra.len())
            .field("in_flight", &self.in_flight.len())
            .field("next_generation", &self.next_generation)
            .finish_non_exhaustive()
    }
}

impl AsyncRoiFitWorker {
    /// Cancels all currently queued or running fits.
    pub(super) fn cancel_all(&mut self) {
        for (_, (_, flag)) in std::mem::take(&mut self.in_flight) {
            flag.store(true, Ordering::Relaxed);
        }
        self.dirty_live_spectra.clear();
    }

    /// Drains any completed non-stale outcomes from the worker thread.
    pub(super) fn drain_completed(&mut self) -> Vec<AsyncFitOutcome> {
        let mut ready = Vec::new();
        while let Ok(outcome) = self.result_rx.try_recv() {
            let key = (outcome.spectrum_name.clone(), outcome.group_key.clone());
            let is_current = self
                .in_flight
                .get(&key)
                .is_some_and(|(gen_id, _)| *gen_id == outcome.generation);
            if is_current {
                drop(self.in_flight.remove(&key));
                ready.push(outcome);
            }
        }
        ready
    }

    /// Returns whether any background fits are queued, running, or pending throttle flush.
    #[must_use]
    pub(super) fn has_pending(&self) -> bool {
        !self.in_flight.is_empty() || !self.dirty_live_spectra.is_empty()
    }

    /// Marks a live spectrum as needing a throttled background refit.
    pub(super) fn mark_live_spectrum_dirty(&mut self, spectrum_name: &str) {
        self.dirty_live_spectra.insert(spectrum_name.to_owned());
    }

    /// Spawns the background fitting thread.
    pub(super) fn spawn() -> Self {
        let (job_tx, job_rx) = mpsc::channel::<AsyncFitJob>();
        let (result_tx, result_rx) = mpsc::channel::<AsyncFitOutcome>();

        let worker = thread::Builder::new()
            .name("luracs-roi-fitter".to_owned())
            .spawn(move || worker_loop(&job_rx, &result_tx))
            .ok();

        Self {
            dirty_live_spectra: BTreeSet::new(),
            in_flight: BTreeMap::new(),
            last_live_dispatch: HashMap::new(),
            next_generation: 0,
            result_rx,
            tx: worker.is_some().then_some(job_tx),
            worker,
        }
    }

    /// Submits a fitting job, cancelling any superseded in-flight fit for the same `(spectrum, group)`.
    pub(super) fn submit(&mut self, mut job: AsyncFitJob) {
        let Some(tx) = &self.tx else {
            return;
        };
        let key = (job.spectrum_name.clone(), job.group_key.clone());
        if let Some((_, prev_cancel)) = self.in_flight.remove(&key) {
            prev_cancel.store(true, Ordering::Relaxed);
        }
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        job.generation = generation;
        job.cancel = Arc::clone(&cancel);

        if tx.send(job).is_ok() {
            self.in_flight.insert(key, (generation, cancel));
        }
    }

    /// Returns live spectra whose throttle window has elapsed and removes them from the dirty set.
    pub(super) fn take_due_live_spectra(&mut self) -> Vec<String> {
        if self.dirty_live_spectra.is_empty() {
            return Vec::new();
        }
        let now = Instant::now();
        let due: Vec<String> = self
            .dirty_live_spectra
            .iter()
            .filter(|name| {
                self.last_live_dispatch
                    .get(name.as_str())
                    .is_none_or(|prev| {
                        now.saturating_duration_since(*prev) >= LIVE_REFIT_MIN_INTERVAL
                    })
            })
            .cloned()
            .collect();
        for name in &due {
            self.dirty_live_spectra.remove(name);
            self.last_live_dispatch.insert(name.clone(), now);
        }
        due
    }
}

impl Drop for AsyncRoiFitWorker {
    fn drop(&mut self) {
        self.cancel_all();
        drop(self.tx.take());
        if let Some(handle) = self.worker.take() {
            drop(handle.join());
        }
    }
}

fn execute_fit_job(job: &AsyncFitJob) -> Vec<Option<Fit>> {
    let bg = job.bg_y_axis.as_deref().zip(job.bg_live_time);
    let run_fit = |fit_bounds: &[(f64, f64)]| -> Option<Vec<Fit>> {
        if job.cancel.load(Ordering::Relaxed) {
            return None;
        }
        let req = RoiFitRequest {
            x_axis: &job.x_axis,
            fg_counts: &job.fg_y_axis,
            fg_live_time: job.fg_live_time,
            bg,
            bounds: fit_bounds,
            options: job.options,
        };
        match fit_roi_peaks_cancellable(&req, Some(Arc::clone(&job.cancel))) {
            Ok(outcome) if outcome.converged && outcome.fits.len() == fit_bounds.len() => {
                Some(outcome.fits)
            }
            Ok(_) | Err(_) => None,
        }
    };

    if let Some(fits) = run_fit(&job.bounds) {
        return fits.into_iter().map(Some).collect();
    }
    if job.bounds.len() < 2 || job.cancel.load(Ordering::Relaxed) {
        return vec![None; job.bounds.len()];
    }

    job.bounds
        .iter()
        .map(|bound| {
            if job.cancel.load(Ordering::Relaxed) {
                return None;
            }
            run_fit(std::slice::from_ref(bound)).and_then(|fits| fits.into_iter().next())
        })
        .collect()
}

fn worker_loop(job_rx: &Receiver<AsyncFitJob>, result_tx: &Sender<AsyncFitOutcome>) {
    while let Ok(job) = job_rx.recv() {
        if job.cancel.load(Ordering::Relaxed) {
            continue;
        }
        let fit_list = execute_fit_job(&job);
        if job.cancel.load(Ordering::Relaxed) {
            continue;
        }
        let outcome = AsyncFitOutcome {
            fg_live_time: job.fg_live_time,
            fit_list,
            generation: job.generation,
            group_bounds: job.group_bounds,
            group_key: job.group_key,
            meta_data: job.meta_data,
            per_counts: job.per_counts,
            spectrum_name: job.spectrum_name,
            tags: job.tags,
        };
        if result_tx.send(outcome).is_err() {
            break;
        }
    }
}
