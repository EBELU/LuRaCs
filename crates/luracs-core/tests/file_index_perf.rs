//! Startup library indexing and bulk file-import performance benchmark.
//!
//! Seeds a realistic temporary library (500 XML spectra + 25 SQLite spectrogram
//! databases) and measures:
//! 1. Cold startup `run_index_all()` + `load_indexed_instruments()`
//! 2. Warm no-op `run_index_all()`
//! 3. Incremental `run_index_all()` after adding 25 new XML spectra
//! 4. Bulk `importer.import_paths()` across 100 XML spectra
//!
//! Run directly:
//! ```bash
//! cargo test --profile profiling -p luracs-core --test file_index_perf -- --ignored --nocapture
//! ```

#![expect(
    clippy::print_stderr,
    clippy::use_debug,
    reason = "benchmark test prints indexing and import latencies to stderr"
)]

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use luracs_core::IoManager;
    use luracs_core::settings::{PathOverrides, Paths, Settings};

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

    #[test]
    #[ignore = "startup library indexing & bulk import benchmark; run with --ignored --nocapture"]
    fn startup_file_index_and_bulk_import_perf() {
        let dir = TempDirGuard::new("file_index_perf");
        let appdata = dir.path().join("app");
        let spec_dir = appdata.join("spectrum_library");
        let sg_dir = appdata.join("spectrogram_library");
        let import_src = dir.path().join("import_batch");
        std::fs::create_dir_all(&spec_dir).expect("create spectrum_library");
        std::fs::create_dir_all(&sg_dir).expect("create spectrogram_library");
        std::fs::create_dir_all(&import_src).expect("create import_batch");

        let xml_bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Raysid-GRF-Eu152.xml"
        ))
        .expect("read Raysid-GRF-Eu152.xml fixture");
        let db_bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Debug_Sg.db"
        ))
        .expect("read Debug_Sg.db fixture");

        let initial_specs = 500_usize;
        let initial_sgs = 25_usize;
        for idx in 0..initial_specs {
            std::fs::write(spec_dir.join(format!("spec_{idx:04}.xml")), &xml_bytes)
                .expect("write xml spectrum");
        }
        for idx in 0..initial_sgs {
            std::fs::write(sg_dir.join(format!("sg_{idx:03}.db")), &db_bytes)
                .expect("write sg db");
        }

        let paths = Paths::with_overrides(
            PathOverrides::default()
                .config(dir.path().join("cfg"))
                .appdata(appdata)
                .last_opened_dir(dir.path().to_path_buf()),
        )
        .expect("build paths");
        let settings = Settings::builder()
            .paths(paths)
            .build()
            .expect("build settings");

        let mut io = IoManager::from_settings(&settings);

        // 1. Cold startup index (mirrors main.rs startup sequence).
        let t_cold = Instant::now();
        io.file_index.run_index_all();
        io.load_indexed_instruments();
        let cold_elapsed = t_cold.elapsed();
        let spec_indexed = io.file_index.spectrum.len();
        let sg_indexed = io.file_index.spectrogram.len();
        eprintln!(
            "[file_index_perf: cold 500 xml + 25 db] spectra={spec_indexed} sgs={sg_indexed} elapsed={cold_elapsed:.2?}"
        );
        assert_eq!(spec_indexed, initial_specs);
        assert_eq!(sg_indexed, initial_sgs);

        // 2. Warm no-op re-index.
        let t_warm = Instant::now();
        io.file_index.run_index_all();
        let warm_elapsed = t_warm.elapsed();
        eprintln!("[file_index_perf: warm no-op re-index] elapsed={warm_elapsed:.2?}");

        // 3. Incremental index (+25 new XML files).
        for idx in initial_specs..(initial_specs + 25) {
            std::fs::write(spec_dir.join(format!("spec_{idx:04}.xml")), &xml_bytes)
                .expect("write incremental xml");
        }
        let t_inc = Instant::now();
        io.file_index.run_index_all();
        let inc_elapsed = t_inc.elapsed();
        let spec_after = io.file_index.spectrum.len();
        eprintln!(
            "[file_index_perf: incremental +25 xml] spectra={spec_after} elapsed={inc_elapsed:.2?}"
        );
        assert_eq!(spec_after, initial_specs + 25);

        // 4. Bulk parse of 100 XML spectra via `IoManager::importer`.
        let mut batch_paths = Vec::with_capacity(100);
        for idx in 0..100_usize {
            let path = import_src.join(format!("batch_{idx:03}.xml"));
            std::fs::write(&path, &xml_bytes).expect("write batch xml");
            batch_paths.push(path);
        }
        let t_import = Instant::now();
        let parsed_count = batch_paths
            .iter()
            .filter_map(|path| io.importer.parse_spectrum(path))
            .count();
        let import_elapsed = t_import.elapsed();
        eprintln!(
            "[file_index_perf: bulk parse 100 xml] parsed={parsed_count} elapsed={import_elapsed:.2?}"
        );
        assert_eq!(parsed_count, 100);
    }
}
