use super::*;
use luracs_domain::SpectrumData;
use luracs_domain::{GenericInstrument, UniqueInstrument};
use ndarray::Array1;
use serde_json::Value;

#[test]
fn test_indexer_file_index_and_importer_exporter() {
    let dir = std::env::temp_dir().join("luracs_test_io_mgr");
    drop(std::fs::remove_dir_all(&dir));
    let spec_dir = dir.join("spectrum_library");
    std::fs::create_dir_all(&spec_dir).unwrap();

    let save_spec: SaveFn = Box::new(move |input| match input {
        SaveInput::Spectrum(s) => save_spectrum_to_library(s, &spec_dir).map_err(|e| e.to_string()),
        _ => Err("unsupported".into()),
    });
    let noop_save = || -> SaveFn { Box::new(|_| Err("noop".into())) };

    let mut io = IoManager::new(
        &dir,
        dir.clone(),
        false,
        save_spec,
        noop_save(),
        noop_save(),
        noop_save(),
    );

    let mut s = Spectrum::new(4, "TestSpec".to_string());
    s.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
            channels: 4,
            total_counts: 10,
            live_time: 5.0,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );

    let saved = io
        .file_index
        .indexer_mut(IndexKind::Spectrum)
        .save_file(SaveInput::Spectrum(&s))
        .unwrap();
    assert!(saved.exists());
    assert_eq!(io.file_index.indexer(IndexKind::Spectrum).len(), 1);
    assert!(
        io.file_index
            .indexer(IndexKind::Spectrum)
            .get(&saved)
            .is_some()
    );
    assert_eq!(
        io.file_index.indexer(IndexKind::Spectrum).paths().count(),
        1
    );

    let renamed = saved.with_file_name("RenamedSpec.xml");
    io.file_index
        .indexer_mut(IndexKind::Spectrum)
        .rename_file(&saved, &renamed)
        .unwrap();
    assert!(renamed.exists());

    let updated = io
        .file_index
        .indexer_mut(IndexKind::Spectrum)
        .update_file(&renamed, SaveInput::Spectrum(&s))
        .unwrap();
    assert!(updated.exists());

    assert!(
        io.file_index
            .indexer(IndexKind::Spectrum)
            .get_key_from_attr("name", &Value::String("TestSpec".into()))
            .is_some()
    );
    assert!(
        io.file_index
            .indexer(IndexKind::Spectrum)
            .get_item_from_attr("name", &Value::String("TestSpec".into()))
            .is_some()
    );

    io.file_index
        .indexer_mut(IndexKind::Spectrum)
        .delete_file(&updated)
        .unwrap();
    assert!(
        io.file_index
            .indexer(IndexKind::Spectrum)
            .get(&updated)
            .is_none()
    );

    io.file_index.run_index_all();
    assert!(!io.file_index.drain_events().is_empty());

    // Importer on real test fixtures across filters
    let outcomes = io.importer.import_paths(
        &[
            PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/data/HPGeEU152.TKA"
            )),
            PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/data/fontan.Spe"
            )),
            PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/data/Raysid-GRF-Eu152.xml"
            )),
            PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/data/Debug_Sg.db"
            )),
        ],
        ImportFilter::All,
        &dir,
    );
    assert_eq!(outcomes.len(), 4);
    assert!(
        io.importer
            .parse_spectrum(Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/data/HPGeEU152.TKA"
            )))
            .is_some()
    );

    let roi_outcomes = io.importer.import_paths(
        &[PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Raysid-GRF-Eu152.xml"
        ))],
        ImportFilter::Rois,
        &dir,
    );
    assert_eq!(roi_outcomes.len(), 1);
    let inst_outcomes = io.importer.import_paths(
        &[PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Raysid-GRF-Eu152.xml"
        ))],
        ImportFilter::Instrument,
        &dir,
    );
    assert!(inst_outcomes.is_empty());
    let sg_outcomes = io.importer.import_paths(
        &[PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Debug_Sg.db"
        ))],
        ImportFilter::Spectrogram,
        &dir,
    );
    assert_eq!(sg_outcomes.len(), 1);

    // Exercise Db indexer & IndexedFile accessors
    let sg_dir = dir.join("spectrogram_library");
    std::fs::create_dir_all(&sg_dir).unwrap();
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/data/Debug_Sg.db"),
        sg_dir.join("Debug_Sg.db"),
    )
    .unwrap();
    io.file_index.run_index_all();
    let sg_idx = io.file_index.indexer_mut(IndexKind::Spectrogram);
    assert_eq!(sg_idx.len(), 1);
    let sg_key = sg_idx.paths().next().unwrap().clone();
    assert!(sg_idx.get(&sg_key).unwrap().as_db().is_some());
    assert!(sg_idx.get(&sg_key).unwrap().as_xml().is_none());
    assert!(sg_idx.get_mut(&sg_key).unwrap().as_xml_mut().is_none());
    assert!(sg_idx.get(&sg_key).unwrap().metadata().is_none());
    assert!(matches!(
        sg_idx.save_file(SaveInput::Spectrum(&s)),
        Err(IoManagerError::NoSaveFn)
    ));
    sg_idx.delete_file(&sg_key).unwrap();

    let bad_idx = Indexer::new(IndexKind::Spectrogram, ParserKind::Db, "[invalid-glob");
    let mut bad_idx = bad_idx;
    bad_idx.run_index();
    assert!(
        io.importer
            .parse_spectrum(Path::new("unknown.xyz"))
            .is_none()
    );

    // Zip & unzip library
    let zip_path = dir.join("lib.zip");
    io.exporter.do_export_library(&dir, &zip_path).unwrap();
    assert!(zip_path.exists());
    let restore_dir = dir.join("restored");
    io.importer
        .do_import_library(&zip_path, &restore_dir)
        .unwrap();

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_io_manager_filters_builders_rename_overwrite_and_tabbed_rois() {
    for f in [
        ImportFilter::All,
        ImportFilter::Spectrum,
        ImportFilter::Spectrogram,
        ImportFilter::Rois,
        ImportFilter::Instrument,
    ] {
        assert!(!f.label().is_empty());
        assert!(!f.extensions().is_empty());
    }
    for f in [
        ExportFilter::Spectrum,
        ExportFilter::Spectrogram,
        ExportFilter::Rois,
        ExportFilter::Instrument,
    ] {
        assert!(!f.extensions().is_empty());
    }

    let dir = std::env::temp_dir().join("luracs_test_io_mgr_extra");
    drop(std::fs::remove_dir_all(&dir));
    let spec_dir = dir.join("spectrum_library");
    let ui_dir = dir.join("unique_instrument_library");
    std::fs::create_dir_all(&spec_dir).unwrap();
    std::fs::create_dir_all(&ui_dir).unwrap();

    let save_spec: SaveFn = Box::new(move |input| match input {
        SaveInput::Spectrum(s) => save_spectrum_to_library(s, &spec_dir).map_err(|e| e.to_string()),
        _ => Err("unsupported".into()),
    });
    let noop = || -> SaveFn { Box::new(|_| Err("noop".into())) };

    // tabbed_spectrum_view = true
    let expected_fallback = if Path::new("tests/data").is_dir() {
        Path::new("tests/data")
    } else {
        Path::new("/")
    };
    assert_eq!(initial_dialog_dir(Path::new("")), expected_fallback);
    assert_eq!(initial_dialog_dir(&dir), dir.as_path());
    let mut io = IoManager::new(&dir, dir.clone(), true, save_spec, noop(), noop(), noop());
    io.importer.set_last_opened_dir(dir.clone());
    io.exporter.set_last_opened_dir(dir.clone());

    assert_eq!(io.file_index.indexer(IndexKind::Roi).len(), 0);
    assert_eq!(io.file_index.indexer(IndexKind::UniqueInstrument).len(), 0);
    assert_eq!(io.file_index.indexer(IndexKind::GenericInstrument).len(), 0);

    // Save two spectra and rename one over the other to exercise overwrite branch
    let mut s1 = Spectrum::new(4, "S1".to_string());
    s1.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
            channels: 4,
            total_counts: 10,
            live_time: 1.0,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    let mut s2 = Spectrum::new(4, "S2".to_string());
    s2.set_foreground(s1.foreground.clone().unwrap(), None);

    let p1 = io
        .file_index
        .indexer_mut(IndexKind::Spectrum)
        .save_file(SaveInput::Spectrum(&s1))
        .unwrap();
    let p2 = io
        .file_index
        .indexer_mut(IndexKind::Spectrum)
        .save_file(SaveInput::Spectrum(&s2))
        .unwrap();
    io.file_index
        .indexer_mut(IndexKind::Spectrum)
        .rename_file(&p1, &p2)
        .unwrap();
    assert!(!p1.exists());
    assert!(p2.exists());

    // Import XML with ROIs while tabbed_spectrum_view = true -> owner_spectrum populated
    let roi_outcomes = io.importer.import_paths(
        &[PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/Raysid-GRF-Eu152.xml"
        ))],
        ImportFilter::Rois,
        &dir,
    );
    assert!(matches!(
        roi_outcomes.first(),
        Some(ImportOutcome::Rois(rois)) if rois.iter().all(|r| r.owner_spectrum.is_some())
    ));

    // Instrument XML import
    let mut inst_spec = Spectrum::new(4, "InstSpec");
    inst_spec.set_foreground(s1.foreground.clone().unwrap(), None);
    let mut u = luracs_domain::UniqueInstrument::from_template(
        "IoDet",
        &luracs_domain::GenericInstrument::default(),
    );
    u.name = "IoDet".to_string();
    inst_spec.set_instrument(u);
    let inst_base = ui_dir.join("IoDet");
    luracs_io::N42Writer::new(
        &inst_spec,
        inst_base.clone(),
        luracs_io::WriteOptions {
            export_spectrum: false,
            export_rois: false,
            export_instrument: true,
            comment: None,
        },
    )
    .unwrap()
    .write_out()
    .unwrap();
    let inst_path = inst_base.with_extension("xml");
    let inst_outcomes = io
        .importer
        .import_paths(&[inst_path], ImportFilter::Instrument, &dir);
    assert!(matches!(
        inst_outcomes.first(),
        Some(ImportOutcome::Instrument(_))
    ));

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_library_save_fns_and_load_indexed_instruments() {
    use crate::settings::{PathOverrides, Paths, Settings};

    let dir = std::env::temp_dir().join("luracs_test_io_save_fns");
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();
    let paths = Paths::with_overrides(
        PathOverrides::new()
            .base(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")))
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.clone()),
    )
    .unwrap();
    let settings = Settings::builder()
        .headless(true)
        .paths(paths)
        .build()
        .unwrap();

    let (spectrum_save, roi_save, unique_save, generic_save) = library_save_fns(&settings.paths);

    let generic = GenericInstrument::default();
    let mut unique = UniqueInstrument::from_template("MainDet", &generic);
    unique.name = "MainDet".to_string();
    let spectrum = Spectrum::new(4, "MainSpec");

    let is_wrong_input = |r: &std::result::Result<PathBuf, String>| matches!(r, Err(e) if e.starts_with("wrong input"));
    assert!(is_wrong_input(&spectrum_save(
        SaveInput::GenericInstrument(&generic)
    )));
    assert!(is_wrong_input(&roi_save(SaveInput::Spectrum(&spectrum))));
    assert!(is_wrong_input(&unique_save(SaveInput::Spectrum(&spectrum))));
    assert!(is_wrong_input(&generic_save(SaveInput::UniqueInstrument(
        &unique
    ))));

    assert!(!is_wrong_input(&spectrum_save(SaveInput::Spectrum(
        &spectrum
    ))));
    assert!(!is_wrong_input(&roi_save(SaveInput::Rois {
        rois: &[],
        name: "MainRois",
    })));
    assert!(unique_save(SaveInput::UniqueInstrument(&unique)).is_ok());
    assert!(!is_wrong_input(&generic_save(
        SaveInput::GenericInstrument(&generic)
    )));

    let mut io_manager = IoManager::from_settings(&settings);
    let before = io_manager.unique_instrument_library.len();
    io_manager.file_index.run_index_all();
    io_manager.load_indexed_instruments();
    assert!(io_manager.unique_instrument_library.len() > before);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn update_library_commands_preserve_old_file_and_emit_error_when_save_fails() {
    let dir = std::env::temp_dir().join("luracs_test_io_update_preserves_on_err");
    drop(std::fs::remove_dir_all(&dir));
    let spec_dir = dir.join("spectrum_library");
    let roi_dir = dir.join("roi_library");
    std::fs::create_dir_all(&spec_dir).unwrap();
    std::fs::create_dir_all(&roi_dir).unwrap();

    let mut s1 = Spectrum::new(4, "OriginalSpec");
    s1.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(vec![1.0, 2.0, 3.0, 4.0]),
            channels: 4,
            total_counts: 10,
            live_time: 1.0,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: None,
            instrument: None,
        },
        None,
    );
    let old_spec_path = luracs_io::save_spectrum_to_library(&s1, &spec_dir).unwrap();
    let old_roi_path = luracs_io::save_rois_to_library(&s1, &roi_dir).unwrap();

    let fail_spec: SaveFn = Box::new(|_| Err("simulated spectrum save failure".into()));
    let fail_roi: SaveFn = Box::new(|_| Err("simulated roi save failure".into()));
    let noop = || -> SaveFn { Box::new(|_| Err("unused".into())) };
    let mut io = IoManager::new(
        &dir,
        dir.clone(),
        false,
        fail_spec,
        fail_roi,
        noop(),
        noop(),
    );
    io.file_index.run_index_all();
    assert!(io.file_index.spectrum.get(&old_spec_path).is_some());
    assert!(io.file_index.roi.get(&old_roi_path).is_some());

    // UpdateLibrarySpectrum fails -> old file and index entry must remain intact, and Error emitted
    io.handle_command(&AppCommand::UpdateLibrarySpectrum {
        old_path: old_spec_path.clone(),
        spectrum: Box::new(s1),
    });
    assert!(
        old_spec_path.exists(),
        "old spectrum file was deleted despite save failure"
    );
    assert!(
        io.file_index.spectrum.get(&old_spec_path).is_some(),
        "old spectrum index entry was removed despite save failure"
    );
    let events = io.drain_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, IoManagerEvent::Error { .. })),
        "expected IoManagerEvent::Error when UpdateLibrarySpectrum fails, got: {events:?}"
    );

    // UpdateLibraryRois fails -> old file and index entry must remain intact, and Error emitted
    io.handle_command(&AppCommand::UpdateLibraryRois {
        old_path: old_roi_path.clone(),
        name: "UpdatedRois".into(),
        rois: vec![],
    });
    assert!(
        old_roi_path.exists(),
        "old ROI file was deleted despite save failure"
    );
    assert!(
        io.file_index.roi.get(&old_roi_path).is_some(),
        "old ROI index entry was removed despite save failure"
    );
    let events = io.drain_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, IoManagerEvent::Error { .. })),
        "expected IoManagerEvent::Error when UpdateLibraryRois fails, got: {events:?}"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_io_manager_commands_events_and_library_ops() {
    use crate::core::events::{AppEvent, FileIndexEvent, SpectrumManagerEvent};
    use crate::core::instrument_library::Instrument;
    use crate::settings::{PathOverrides, Paths, Settings};
    use luracs_domain::{GenericInstrument, UniqueInstrument};

    let dir = std::env::temp_dir().join(format!("luracs_io_mgr_full_{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();

    let paths = Paths::with_overrides(
        PathOverrides::new()
            .base(dir.clone())
            .config(dir.join("cfg"))
            .appdata(dir.clone())
            .last_opened_dir(dir.clone()),
    )
    .unwrap();
    let settings = Settings::with_paths(paths);

    let mut io = IoManager::from_settings(&settings);

    // SetTabbedSpectrumView & RunFileIndex
    io.handle_command(&AppCommand::SetTabbedSpectrumView(true));
    assert!(io.importer.tabbed_spectrum_view);
    io.handle_command(&AppCommand::RunFileIndex);
    io.load_indexed_instruments();

    // SaveLibraryInstrument (Generic & Unique, create + rename)
    let mut g = GenericInstrument {
        model: "HPGe-M".into(),
        ..Default::default()
    };
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: None,
        instrument: Box::new(Instrument::Generic(g.clone())),
    });
    io.load_indexed_instruments();
    let g_key = io.generic_instrument_library.get_instrument_names()[0].clone();
    g.remark = "updated".into();
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: Some(g_key),
        instrument: Box::new(Instrument::Generic(g.clone())),
    });
    io.load_indexed_instruments();

    let u = UniqueInstrument::from_template("Det-A", &g);
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: None,
        instrument: Box::new(Instrument::Unique(u)),
    });
    io.load_indexed_instruments();
    let u_key = io.unique_instrument_library.get_instrument_names()[0].clone();

    // SetInstrumentCalibration / Resolution / Efficiency (single + include_all_of_model)
    io.handle_command(&AppCommand::SetInstrumentCalibration {
        instrument_name: u_key.clone(),
        degree: 1,
        coefficients: vec![1.5, 0.0],
        ref_channels: vec![10.0, 20.0],
        ref_energies: vec![15.0, 30.0],
    });
    io.handle_command(&AppCommand::SetInstrumentResolution {
        instrument_name: u_key.clone(),
        include_all_of_model: true,
        params: vec![0.1, 0.01],
        energies: vec![661.7],
        fwhms: vec![(2.0, 0.1)],
    });
    io.handle_command(&AppCommand::SetInstrumentEfficiency {
        instrument_name: u_key.clone(),
        include_all_of_model: true,
        params: vec![(0.5, 0.05)],
        energies: vec![661.7],
        efficiencies: vec![(0.02, 0.001)],
    });
    // Also apply directly to generic instrument key
    let g_key2 = io.generic_instrument_library.get_instrument_names()[0].clone();
    io.handle_command(&AppCommand::SetInstrumentResolution {
        instrument_name: g_key2.clone(),
        include_all_of_model: false,
        params: vec![0.1, 0.01],
        energies: vec![661.7],
        fwhms: vec![(2.0, 0.1)],
    });

    // handle_event: InstrumentDiscovered (new + already-existing early return)
    let u_new = UniqueInstrument::from_template("Det-Discovered", &g);
    io.handle_event(&AppEvent::Spectrum(
        SpectrumManagerEvent::InstrumentDiscovered(Box::new(u_new.clone())),
    ));
    io.handle_event(&AppEvent::Spectrum(
        SpectrumManagerEvent::InstrumentDiscovered(Box::new(u_new)),
    ));

    // Re-index and exercise FileIndex ItemAdded handling + load_indexed_instruments
    io.handle_command(&AppCommand::RunFileIndex);
    io.load_indexed_instruments();
    let u_paths: Vec<PathBuf> = io.file_index.unique_instrument.paths().cloned().collect();
    for p in &u_paths {
        io.handle_event(&AppEvent::FileIndex(FileIndexEvent::ItemAdded {
            which: IndexKind::UniqueInstrument,
            path: p.clone(),
        }));
    }
    let g_paths: Vec<PathBuf> = io.file_index.generic_instrument.paths().cloned().collect();
    for p in &g_paths {
        io.handle_event(&AppEvent::FileIndex(FileIndexEvent::ItemAdded {
            which: IndexKind::GenericInstrument,
            path: p.clone(),
        }));
    }

    // Export & import data library (success + failure)
    let zip_path = dir.join("backup.zip");
    io.export_data_library(&dir, &zip_path);
    assert!(zip_path.exists());
    let restore_dir = dir.join("restored");
    io.import_data_library(&zip_path, &restore_dir);
    io.import_data_library(&dir.join("nonexistent.zip"), &restore_dir);
    assert!(!io.drain_events().is_empty());

    // import_driver_files (real file + non-existent path)
    let drv_src = dir.join("driver.dll");
    std::fs::write(&drv_src, b"bin").unwrap();
    let drv_lib = dir.join("drivers");
    io.import_driver_files(&[drv_src, dir.join("missing.dll")], &drv_lib);
    assert!(drv_lib.join("driver.dll").exists());

    // DeleteLibraryFile + RenameLibrarySpectrogram error paths
    io.handle_command(&AppCommand::DeleteLibraryFile {
        kind: IndexKind::Spectrum,
        path: dir.join("no_such_spec.xml"),
        instrument_key: None,
    });
    io.handle_command(&AppCommand::DeleteLibraryFile {
        kind: IndexKind::Spectrogram,
        path: dir.join("no_such_sg.db"),
        instrument_key: None,
    });
    io.handle_command(&AppCommand::DeleteLibraryFile {
        kind: IndexKind::Roi,
        path: dir.join("no_such_roi.xml"),
        instrument_key: None,
    });
    io.handle_command(&AppCommand::DeleteLibraryFile {
        kind: IndexKind::UniqueInstrument,
        path: dir.join("no_such_u.xml"),
        instrument_key: Some(u_key),
    });
    io.handle_command(&AppCommand::DeleteLibraryFile {
        kind: IndexKind::GenericInstrument,
        path: dir.join("no_such_g.xml"),
        instrument_key: Some(g_key2),
    });
    io.handle_command(&AppCommand::RenameLibrarySpectrogram {
        old_path: dir.join("missing.db"),
        new_path: dir.join("renamed.db"),
    });
    assert!(!io.drain_events().is_empty());

    drop(std::fs::remove_dir_all(&dir));
}
