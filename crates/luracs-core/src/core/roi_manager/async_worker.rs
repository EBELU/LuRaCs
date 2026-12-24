//! Background ROI peak-fitting worker with generation-based cancellation,
//! a keyed latest-only job mailbox, and live-spectrum refit coalescing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use luracs_numerics::{Fit, PeakFitOptions, RoiFitRequest, fit_roi_peaks_cancellable};
use serde_json::{Map, Value};

/// Minimum interval between background refit dispatches for live `SpectrumUpdated` ticks.
const LIVE_REFIT_MIN_INTERVAL: Duration = Duration::from_millis(500);

type JobKey = (String, String);

/// Snapshot of a single `(spectrum, roi_group)` fitting request sent to the worker thread.
pub(super) struct AsyncFitJob {
    pub(super) bg_live_time: Option<f64>,
    pub(super) bg_y_axis: Option<Arc<[f64]>>,
    pub(super) bounds: Vec<(f64, f64)>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) fg_live_time: f64,
    pub(super) fg_y_axis: Arc<[f64]>,
    pub(super) generation: u64,
    pub(super) group_bounds: (f64, f64),
    pub(super) group_key: String,
    pub(super) meta_data: Map<String, Value>,
    pub(super) options: PeakFitOptions,
    pub(super) per_counts: Vec<f64>,
    pub(super) spectrum_name: String,
    pub(super) tags: Vec<String>,
    pub(super) x_axis: Arc<[f64]>,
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

/// Keyed latest-only mailbox shared between the UI thread and worker thread.
///
/// Overwriting an entry for `(spectrum, group)` immediately drops the superseded
/// `AsyncFitJob` (freeing its cloned `x_axis`/`fg_y_axis` buffers) instead of
/// letting stale snapshots pile up in an unbounded queue.
struct JobMailbox {
    condvar: Condvar,
    state: Mutex<MailboxState>,
}

struct MailboxState {
    closed: bool,
    pending: BTreeMap<JobKey, AsyncFitJob>,
}

impl JobMailbox {
    fn close(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.closed = true;
        guard.pending.clear();
        drop(guard);
        self.condvar.notify_all();
    }

    const fn new() -> Self {
        Self {
            condvar: Condvar::new(),
            state: Mutex::new(MailboxState {
                closed: false,
                pending: BTreeMap::new(),
            }),
        }
    }

    fn pop_blocking(&self) -> Option<AsyncFitJob> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some((_, job)) = guard.pending.pop_first() {
                return Some(job);
            }
            if guard.closed {
                return None;
            }
            guard = self
                .condvar
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn push(&self, key: JobKey, job: AsyncFitJob) -> bool {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.closed {
            return false;
        }
        // Overwrite and immediately drop any superseded queued job for the same key.
        let superseded = guard.pending.insert(key, job);
        drop(guard);
        drop(superseded);
        self.condvar.notify_one();
        true
    }
}

/// Multi-worker background ROI fitter with per-`(spectrum, group)` cancellation,
/// a latest-only mailbox, and coalesced throttling for live `SpectrumUpdated` events.
pub(super) struct AsyncRoiFitWorker {
    dirty_live_spectra: BTreeSet<String>,
    in_flight: BTreeMap<JobKey, (u64, Arc<AtomicBool>)>,
    last_live_dispatch: HashMap<String, Instant>,
    mailbox: Arc<JobMailbox>,
    next_generation: u64,
    result_rx: Receiver<AsyncFitOutcome>,
    workers: Vec<JoinHandle<()>>,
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
        let mut guard = self
            .mailbox
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.pending.clear();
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

    /// Spawns a bounded pool of background fitting threads sharing the latest-only mailbox.
    pub(super) fn spawn() -> Self {
        let mailbox = Arc::new(JobMailbox::new());
        let (result_tx, result_rx) = mpsc::channel::<AsyncFitOutcome>();
        let worker_count = thread::available_parallelism().map_or(2_usize, |n| n.get().clamp(2, 8));

        let mut workers = Vec::with_capacity(worker_count);
        for idx in 0..worker_count {
            let worker_mailbox = Arc::clone(&mailbox);
            let tx = result_tx.clone();
            if let Ok(handle) = thread::Builder::new()
                .name(format!("luracs-roi-fitter-{idx}"))
                .spawn(move || worker_loop(&worker_mailbox, &tx))
            {
                workers.push(handle);
            }
        }
        drop(result_tx);

        if workers.is_empty() {
            mailbox.close();
        }

        Self {
            dirty_live_spectra: BTreeSet::new(),
            in_flight: BTreeMap::new(),
            last_live_dispatch: HashMap::new(),
            mailbox,
            next_generation: 0,
            result_rx,
            workers,
        }
    }

    /// Submits a fitting job, cancelling any running fit and overwriting any queued
    /// job for the same `(spectrum, group)`.
    pub(super) fn submit(&mut self, mut job: AsyncFitJob) {
        let key = (job.spectrum_name.clone(), job.group_key.clone());
        if let Some((_, prev_cancel)) = self.in_flight.remove(&key) {
            prev_cancel.store(true, Ordering::Relaxed);
        }
        self.next_generation = self.next_generation.wrapping_add(1);
        let generation = self.next_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        job.generation = generation;
        job.cancel = Arc::clone(&cancel);

        if self.mailbox.push(key.clone(), job) {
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
        self.mailbox.close();
        for handle in self.workers.drain(..) {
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

fn worker_loop(mailbox: &JobMailbox, result_tx: &Sender<AsyncFitOutcome>) {
    while let Some(job) = mailbox.pop_blocking() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_numerics::{BkgType, ContinuumMode, FitType, RoiWeighting};

    fn dummy_job(spec: &str, group: &str, generation: u64) -> AsyncFitJob {
        AsyncFitJob {
            bg_live_time: None,
            bg_y_axis: None,
            bounds: vec![(10.0_f64, 20.0_f64)],
            cancel: Arc::new(AtomicBool::new(false)),
            fg_live_time: 1.0_f64,
            fg_y_axis: Arc::from([1.0_f64; 8]),
            generation,
            group_bounds: (10.0_f64, 20.0_f64),
            group_key: group.to_owned(),
            meta_data: Map::new(),
            options: PeakFitOptions {
                fit_type: FitType::Gaussian,
                weighting: RoiWeighting::Unweighted,
                scale_covar_chi2: false,
                bkg_type: BkgType::None,
                bkg_est_channels: 2,
                continuum_mode: ContinuumMode::FlankLocked,
                max_iter: 10,
                tolerance: 1e-6_f64,
                sigma_prior: None,
                integrate_bins: false,
            },
            per_counts: vec![8.0_f64],
            spectrum_name: spec.to_owned(),
            tags: vec![group.to_owned()],
            x_axis: Arc::from([1.0_f64; 8]),
        }
    }

    #[test]
    fn mailbox_overwrites_superseded_jobs_for_same_key() {
        let mailbox = JobMailbox::new();
        let key = ("spec_a".to_owned(), "ROI_0".to_owned());
        assert!(mailbox.push(key.clone(), dummy_job("spec_a", "ROI_0", 1)));
        assert!(mailbox.push(key.clone(), dummy_job("spec_a", "ROI_0", 2)));
        assert!(mailbox.push(key, dummy_job("spec_a", "ROI_0", 3)));

        let first = mailbox.pop_blocking().expect("latest job present");
        assert_eq!(first.generation, 3);
        mailbox.close();
        assert!(mailbox.pop_blocking().is_none());
    }
}
