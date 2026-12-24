//! Live spectrogram ingestion, SQLite persistence, and rolling-deque snapshot
//! performance benchmark.
//!
//! Run directly:
//! ```bash
//! cargo test --profile profiling -p luracs-core --test spectrogram_perf_repro -- --ignored --nocapture
//! ```

#![expect(
    clippy::print_stderr,
    clippy::use_debug,
    reason = "benchmark test prints ingestion and snapshot latencies to stderr"
)]

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use luracs_clients::{GpsData, WrappedRealTimePackage, WrappedSpectrumPackage};
    use luracs_core::spectrogram::{Spectrogram, SpectrogramConfig, SpectrogramMode};
    use ndarray::Array1;
    use serde_json::Value;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("luracs_{name}_{}", std::process::id()));
            drop(std::fs::remove_dir_all(&dir));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.0));
        }
    }

    fn run_channel_profile(dir: &Path, channels: usize, rows: usize, deque_length: usize) {
        let cfg = SpectrogramConfig {
            deque_length,
            ..Default::default()
        };
        let db_name = format!("sg_perf_{channels}");
        let mut sp = Spectrogram::open(
            &db_name,
            dir,
            cfg,
            SpectrogramMode::New {
                save_interval: 1.0_f64,
                spect_channels: channels,
                device_id: "perf_dev".into(),
                calibration_coeff: vec![2.0_f64, 0.0_f64],
                concat_factor: 1,
                header_meta: Value::Null,
            },
        )
        .expect("open spectrogram");

        let mut cumulative = vec![0.0_f64; channels];
        let mut max_tick = std::time::Duration::ZERO;
        let t_total = Instant::now();

        for step in 0..rows {
            let step_f = f64::from(u32::try_from(step).unwrap_or(0_u32));
            let ts = step_f.mul_add(1.1_f64, 1_700_000_000.0_f64);
            for (ch, slot) in cumulative.iter_mut().enumerate() {
                *slot += f64::from(u32::try_from(ch % 16).unwrap_or(0_u32))
                    .mul_add(0.25_f64, 1.0_f64);
            }
            let tick_start = Instant::now();
            sp.receive_current(
                "perf_dev",
                &WrappedRealTimePackage {
                    cps: 120.0_f64,
                    dr: 0.15_f64,
                    timestamp: ts,
                    ..Default::default()
                },
            );
            sp.receive_gps(&GpsData {
                valid: true,
                latitude: Some(step_f.mul_add(1e-5_f64, 48.10_f64)),
                longitude: Some(step_f.mul_add(1e-5_f64, 11.50_f64)),
                ..Default::default()
            });
            let pkg = WrappedSpectrumPackage {
                y_axis: Array1::from_vec(cumulative.clone()),
                live_time: step_f + 1.0_f64,
                real_time: Some(step_f + 1.0_f64),
                timestamp: ts,
                ..Default::default()
            };
            sp.receive_spectrum("perf_dev", &pkg)
                .expect("ingest spectrogram row");
            let events = sp.drain_events();
            let dt = tick_start.elapsed();
            if dt > max_tick {
                max_tick = dt;
            }
            drop(events);
        }

        let total = t_total.elapsed();
        let avg_ms = total.as_secs_f64() * 1_000.0_f64
            / f64::from(u32::try_from(rows).unwrap_or(1_u32));
        eprintln!(
            "channels={channels:>4} rows={rows:>3} deque={deque_length:>3} total={total:.2?} avg={avg_ms:.2}ms/tick max={max_tick:.2?}"
        );
        sp.close();
    }

    #[test]
    #[ignore = "spectrogram ingest & snapshot benchmark; run with --ignored --nocapture"]
    fn spectrogram_live_ingest_and_snapshot_perf() {
        let dir = TempDirGuard::new("spectrogram_perf");
        eprintln!("\n=== Live Spectrogram Ingest + Snapshot Scaling ===");
        run_channel_profile(dir.path(), 1_024, 300, 300);
        run_channel_profile(dir.path(), 4_096, 300, 300);
    }
}
