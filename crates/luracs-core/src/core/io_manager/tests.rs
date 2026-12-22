use super::*;
use luracs_domain::SpectrumData;
use ndarray::Array1;
use serde_json::Value;

fn make_test_spectrum(name: &str) -> Spectrum {
    let mut spec = Spectrum::new(4, name.to_owned());
    spec.set_foreground(
        SpectrumData {
            y_axis: Array1::from_vec(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]),
            channels: 4,
            total_counts: 10,
            live_time: 5.0_f64,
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
    spec
}

fn noop_save_fn() -> SaveFn {
    Box::new(|_| Err("noop".into()))
}

#[test]
fn export_format_and_outcome_variants_construct_cleanly() {
    let formats = [ExportFormat::Csv, ExportFormat::Xlsx, ExportFormat::Xml];
    assert_eq!(formats.len(), 3);

    let outcomes = [
        ExportOutcome::Library(PathBuf::from("lib.zip")),
        ExportOutcome::Rois {
            path: PathBuf::from("rois.xml"),
            rois: Vec::new(),
        },
        ExportOutcome::SpectrogramToSpectrum {
            db_path: PathBuf::from("sg.db"),
            remark: "sum".to_owned(),
            spectrum_name: "SumSpec".to_owned(),
            start_time: None,
            stop_time: None,
        },
        ExportOutcome::Spectrum {
            format: ExportFormat::Xml,
            path: PathBuf::from("spec.xml"),
            spectrum_name: "Spec".to_owned(),
        },
    ];
    assert_eq!(outcomes.len(), 4);
}

#[test]
fn exporter_and_importer_library_zip_roundtrip() {
    let dir = std::env::temp_dir().join("luracs_test_io_mgr_zip");
    drop(std::fs::remove_dir_all(&dir));
    let spec_dir = dir.join("spectrum_library");
    std::fs::create_dir_all(&spec_dir).unwrap();

    let io = IoManager::new(
        &dir,
        dir.clone(),
        false,
        noop_save_fn(),
        noop_save_fn(),
        noop_save_fn(),
        noop_save_fn(),
    );
    let spec = make_test_spectrum("ZipSpec");
    save_spectrum_to_library(&spec, &spec_dir).unwrap();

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
fn importer_real_fixtures_and_db_indexer() {
    let dir = std::env::temp_dir().join("luracs_test_io_mgr_fixtures");
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();

    let mut io = IoManager::new(
        &dir,
        dir.clone(),
        false,
        noop_save_fn(),
        noop_save_fn(),
        noop_save_fn(),
        noop_save_fn(),
    );
    let spec = make_test_spectrum("TestSpec");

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
        sg_idx.save_file(SaveInput::Spectrum(&spec)),
        Err(IoManagerError::NoSaveFn)
    ));
    sg_idx.delete_file(&sg_key).unwrap();

    let mut bad_idx = Indexer::new(IndexKind::Spectrogram, ParserKind::Db, "[invalid-glob");
    bad_idx.run_index();
    assert!(
        io.importer
            .parse_spectrum(Path::new("unknown.xyz"))
            .is_none()
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn indexer_spectrum_crud_and_attr_lookup() {
    let dir = std::env::temp_dir().join("luracs_test_io_mgr");
    drop(std::fs::remove_dir_all(&dir));
    let spec_dir = dir.join("spectrum_library");
    std::fs::create_dir_all(&spec_dir).unwrap();

    let save_spec: SaveFn = Box::new(move |input| match input {
        SaveInput::Spectrum(spec) => {
            save_spectrum_to_library(spec, &spec_dir).map_err(|err| err.to_string())
        }
        SaveInput::Rois(_) | SaveInput::UniqueInstrument(_) | SaveInput::GenericInstrument(_) => {
            Err("unsupported".into())
        }
    });

    let mut io = IoManager::new(
        &dir,
        dir.clone(),
        false,
        save_spec,
        noop_save_fn(),
        noop_save_fn(),
        noop_save_fn(),
    );
    let spec = make_test_spectrum("TestSpec");

    let saved = io
        .file_index
        .indexer_mut(IndexKind::Spectrum)
        .save_file(SaveInput::Spectrum(&spec))
        .unwrap();
    assert!(saved.exists());
    assert_eq!(io.file_index.indexer(IndexKind::Spectrum).len(), 1);
    assert!(!io.file_index.indexer(IndexKind::Spectrum).is_empty());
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
        .update_file(&renamed, SaveInput::Spectrum(&spec))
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

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn io_manager_filters_and_dialog_dir() {
    let empty_exts: &[&str] = &[];
    for filter in [
        ImportFilter::All,
        ImportFilter::Spectrum,
        ImportFilter::Spectrogram,
        ImportFilter::Rois,
        ImportFilter::Instrument,
    ] {
        assert_ne!(filter.label(), "");
        assert_ne!(filter.extensions(), empty_exts);
    }
    for filter in [
        ExportFilter::Spectrum,
        ExportFilter::Spectrogram,
        ExportFilter::Rois,
        ExportFilter::Instrument,
    ] {
        assert_ne!(filter.label(), "");
        assert_ne!(filter.extensions(), empty_exts);
    }

    let dir = std::env::temp_dir().join("luracs_test_io_mgr_filters");
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).unwrap();

    let expected_fallback = if Path::new("tests/data").is_dir() {
        Path::new("tests/data")
    } else {
        Path::new("/")
    };
    assert_eq!(initial_dialog_dir(Path::new("")), expected_fallback);
    assert_eq!(initial_dialog_dir(&dir), dir.as_path());

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn io_manager_discovery_and_index_events() {
    use crate::core::events::{AppEvent, FileIndexEvent, SpectrumManagerEvent};
    use crate::core::instrument_library::Instrument;
    use crate::settings::{PathOverrides, Paths, Settings};

    let dir = std::env::temp_dir().join(format!("luracs_io_mgr_disc_{}", std::process::id()));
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

    let generic = GenericInstrument {
        model: "HPGe-M".into(),
        ..Default::default()
    };
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: None,
        instrument: Box::new(Instrument::Generic(generic.clone())),
    });

    let u_new = UniqueInstrument::from_template("Det-Discovered", &generic);
    io.handle_event(&AppEvent::Spectrum(
        SpectrumManagerEvent::InstrumentDiscovered(Box::new(u_new.clone())),
    ));
    io.handle_event(&AppEvent::Spectrum(
        SpectrumManagerEvent::InstrumentDiscovered(Box::new(u_new)),
    ));

    io.handle_command(&AppCommand::RunFileIndex);
    io.load_indexed_instruments();
    let u_paths: Vec<PathBuf> = io.file_index.unique_instrument.paths().cloned().collect();
    for path in &u_paths {
        io.handle_event(&AppEvent::FileIndex(FileIndexEvent::ItemAdded {
            which: IndexKind::UniqueInstrument,
            path: path.clone(),
        }));
    }
    let g_paths: Vec<PathBuf> = io.file_index.generic_instrument.paths().cloned().collect();
    for path in &g_paths {
        io.handle_event(&AppEvent::FileIndex(FileIndexEvent::ItemAdded {
            which: IndexKind::GenericInstrument,
            path: path.clone(),
        }));
    }

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn io_manager_instrument_commands() {
    use crate::core::instrument_library::Instrument;
    use crate::settings::{PathOverrides, Paths, Settings};

    let dir = std::env::temp_dir().join(format!("luracs_io_mgr_instr_{}", std::process::id()));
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

    io.handle_command(&AppCommand::SetTabbedSpectrumView(true));
    assert!(io.importer.tabbed_spectrum_view);
    io.handle_command(&AppCommand::RunFileIndex);
    io.load_indexed_instruments();

    let mut generic = GenericInstrument {
        model: "HPGe-M".into(),
        ..Default::default()
    };
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: None,
        instrument: Box::new(Instrument::Generic(generic.clone())),
    });
    io.load_indexed_instruments();
    let g_key = io
        .generic_instrument_library
        .get_instrument_names()
        .first()
        .cloned()
        .unwrap();
    generic.remark = "updated".into();
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: Some(g_key),
        instrument: Box::new(Instrument::Generic(generic.clone())),
    });
    io.load_indexed_instruments();

    let unique = UniqueInstrument::from_template("Det-A", &generic);
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: None,
        instrument: Box::new(Instrument::Unique(unique)),
    });
    io.load_indexed_instruments();
    let u_key = io
        .unique_instrument_library
        .get_instrument_names()
        .first()
        .cloned()
        .unwrap();

    io.handle_command(&AppCommand::SetInstrumentCalibration {
        instrument_name: u_key.clone(),
        degree: 1,
        coefficients: vec![1.5_f64, 0.0_f64],
        ref_channels: vec![10.0_f64, 20.0_f64],
        ref_energies: vec![15.0_f64, 30.0_f64],
    });
    io.handle_command(&AppCommand::SetInstrumentResolution {
        instrument_name: u_key.clone(),
        include_all_of_model: true,
        params: vec![0.1_f64, 0.01_f64],
        energies: vec![661.7_f64],
        fwhms: vec![(2.0_f64, 0.1_f64)],
    });
    io.handle_command(&AppCommand::SetInstrumentEfficiency {
        instrument_name: u_key,
        include_all_of_model: true,
        params: vec![(0.5_f64, 0.05_f64)],
        energies: vec![661.7_f64],
        efficiencies: vec![(0.02_f64, 0.001_f64)],
    });
    let g_key2 = io
        .generic_instrument_library
        .get_instrument_names()
        .first()
        .cloned()
        .unwrap();
    io.handle_command(&AppCommand::SetInstrumentResolution {
        instrument_name: g_key2,
        include_all_of_model: false,
        params: vec![0.1_f64, 0.01_f64],
        energies: vec![661.7_f64],
        fwhms: vec![(2.0_f64, 0.1_f64)],
    });

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn io_manager_library_zip_drivers_and_error_paths() {
    use crate::core::instrument_library::Instrument;
    use crate::settings::{PathOverrides, Paths, Settings};

    let dir = std::env::temp_dir().join(format!("luracs_io_mgr_ops_{}", std::process::id()));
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

    let generic = GenericInstrument {
        model: "HPGe-M".into(),
        ..Default::default()
    };
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: None,
        instrument: Box::new(Instrument::Generic(generic.clone())),
    });
    let unique = UniqueInstrument::from_template("Det-A", &generic);
    io.handle_command(&AppCommand::SaveLibraryInstrument {
        old_key: None,
        instrument: Box::new(Instrument::Unique(unique)),
    });
    io.load_indexed_instruments();
    let g_key = io
        .generic_instrument_library
        .get_instrument_names()
        .first()
        .cloned()
        .unwrap();
    let u_key = io
        .unique_instrument_library
        .get_instrument_names()
        .first()
        .cloned()
        .unwrap();

    let zip_path = dir.join("backup.zip");
    io.export_data_library(&dir, &zip_path);
    assert!(zip_path.exists());
    let restore_dir = dir.join("restored");
    io.import_data_library(&zip_path, &restore_dir);
    io.import_data_library(&dir.join("nonexistent.zip"), &restore_dir);
    assert!(!io.drain_events().is_empty());

    let drv_src = dir.join("driver.dll");
    std::fs::write(&drv_src, b"bin").unwrap();
    let drv_lib = dir.join("drivers");
    io.import_driver_files(&[drv_src, dir.join("missing.dll")], &drv_lib);
    assert!(drv_lib.join("driver.dll").exists());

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
        instrument_key: Some(g_key),
    });
    io.handle_command(&AppCommand::RenameLibrarySpectrogram {
        old_path: dir.join("missing.db"),
        new_path: dir.join("renamed.db"),
    });
    assert!(!io.drain_events().is_empty());

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn io_manager_rename_overwrite_and_tabbed_rois() {
    let dir = std::env::temp_dir().join("luracs_test_io_mgr_extra");
    drop(std::fs::remove_dir_all(&dir));
    let spec_dir = dir.join("spectrum_library");
    let ui_dir = dir.join("unique_instrument_library");
    std::fs::create_dir_all(&spec_dir).unwrap();
    std::fs::create_dir_all(&ui_dir).unwrap();

    let save_spec: SaveFn = Box::new(move |input| match input {
        SaveInput::Spectrum(spec) => {
            save_spectrum_to_library(spec, &spec_dir).map_err(|err| err.to_string())
        }
        SaveInput::Rois(_) | SaveInput::UniqueInstrument(_) | SaveInput::GenericInstrument(_) => {
            Err("unsupported".into())
        }
    });

    let mut io = IoManager::new(
        &dir,
        dir.clone(),
        true,
        save_spec,
        noop_save_fn(),
        noop_save_fn(),
        noop_save_fn(),
    );
    io.importer.set_last_opened_dir(dir.clone());
    io.exporter.set_last_opened_dir(dir.clone());

    assert_eq!(io.file_index.indexer(IndexKind::Roi).len(), 0);
    assert_eq!(io.file_index.indexer(IndexKind::UniqueInstrument).len(), 0);
    assert_eq!(io.file_index.indexer(IndexKind::GenericInstrument).len(), 0);

    let spec1 = make_test_spectrum("S1");
    let spec2 = make_test_spectrum("S2");

    let path1 = io
        .file_index
        .indexer_mut(IndexKind::Spectrum)
        .save_file(SaveInput::Spectrum(&spec1))
        .unwrap();
    let path2 = io
        .file_index
        .indexer_mut(IndexKind::Spectrum)
        .save_file(SaveInput::Spectrum(&spec2))
        .unwrap();
    io.file_index
        .indexer_mut(IndexKind::Spectrum)
        .rename_file(&path1, &path2)
        .unwrap();
    assert!(!path1.exists());
    assert!(path2.exists());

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
        Some(ImportOutcome::Rois(rois)) if rois.iter().all(|roi| roi.owner_spectrum.is_some())
    ));

    let mut inst_spec = Spectrum::new(4, "InstSpec");
    inst_spec.set_foreground(spec1.foreground.unwrap(), None);
    let mut unique = UniqueInstrument::from_template("IoDet", &GenericInstrument::default());
    unique.name = "IoDet".to_owned();
    inst_spec.set_instrument(unique);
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
fn library_save_fns_and_load_indexed_instruments() {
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
    unique.name = "MainDet".to_owned();
    let spectrum = Spectrum::new(4, "MainSpec");

    let is_wrong_input =
        |res: &Result<PathBuf, String>| matches!(res, Err(err) if err.starts_with("wrong input"));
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
    assert!(!is_wrong_input(&roi_save(SaveInput::Rois(Box::new(
        RoisSaveInput {
            name: "MainRois",
            rois: &[],
        }
    )))));
    assert!(
        unique_save(SaveInput::UniqueInstrument(&unique))
            .unwrap()
            .exists()
    );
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

    let spec1 = make_test_spectrum("OriginalSpec");
    let old_spec_path = save_spectrum_to_library(&spec1, &spec_dir).unwrap();
    let old_roi_path = save_rois_to_library(&spec1, &roi_dir).unwrap();

    let fail_spec: SaveFn = Box::new(|_| Err("simulated spectrum save failure".into()));
    let fail_roi: SaveFn = Box::new(|_| Err("simulated roi save failure".into()));
    let mut io = IoManager::new(
        &dir,
        dir.clone(),
        false,
        fail_spec,
        fail_roi,
        noop_save_fn(),
        noop_save_fn(),
    );
    io.file_index.run_index_all();
    assert!(io.file_index.spectrum.get(&old_spec_path).is_some());
    assert!(io.file_index.roi.get(&old_roi_path).is_some());

    io.handle_command(&AppCommand::UpdateLibrarySpectrum {
        old_path: old_spec_path.clone(),
        spectrum: Box::new(spec1),
    });
    assert!(
        old_spec_path.exists(),
        "old spectrum file was deleted despite save failure"
    );
    assert!(
        io.file_index.spectrum.get(&old_spec_path).is_some(),
        "old spectrum index entry was removed despite save failure"
    );
    let spec_events = io.drain_events();
    assert!(
        spec_events
            .iter()
            .any(|ev| matches!(ev, IoManagerEvent::Error { .. })),
        "expected IoManagerEvent::Error when UpdateLibrarySpectrum fails, got: {spec_events:?}"
    );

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
    let roi_events = io.drain_events();
    assert!(
        roi_events
            .iter()
            .any(|ev| matches!(ev, IoManagerEvent::Error { .. })),
        "expected IoManagerEvent::Error when UpdateLibraryRois fails, got: {roi_events:?}"
    );

    drop(std::fs::remove_dir_all(&dir));
}
