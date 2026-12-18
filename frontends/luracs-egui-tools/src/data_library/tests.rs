use super::*;
use luracs_core::logging::LogBuffer;
use luracs_core::settings::{PathOverrides, Paths, Settings};
use luracs_core::theme::{ColorScheme, ThemeManager};
use luracs_core::{AppCore, FileIndex, Instrument, RoiManager, RunManager};
use luracs_domain::{GenericInstrument, UniqueInstrument};
use std::path::Path;
use std::sync::Arc;

fn make_test_core(dir: &Path) -> AppCore {
    drop(std::fs::create_dir_all(dir));
    let paths = Paths::with_overrides(
        PathOverrides::default()
            .config(dir.join("cfg"))
            .appdata(dir.join("app"))
            .last_opened_dir(dir.to_path_buf()),
    )
    .unwrap();
    let settings = Arc::new(std::sync::RwLock::new(
        Settings::builder().paths(paths).build().unwrap(),
    ));
    let sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.join("app").join("unique_instrument_library"),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    let io = IoManager::from_settings(&settings.read_settings());
    let rm = RunManager::new(16, Default::default()).unwrap();
    let sg = SpectrogramManager::new();
    let tm = ThemeManager::in_memory(None);
    let log_buffer = Arc::new(LogBuffer::new(100));
    AppCore::new(settings, rm, sm, RoiManager::new(), sg, io, Some(tm), log_buffer)
}

#[test]
fn data_library_export_disabled_when_empty_and_status_clears_on_tab_change() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    let dir = std::env::temp_dir().join("luracs_data_lib_t9_test");
    drop(std::fs::remove_dir_all(&dir));
    let core = make_test_core(&dir);

    let mut win = DataLibraryWindow::new();
    win.open();
    win.status_message = Some(("Exported to /tmp/test.xml".into(), false));

    struct State {
        win: DataLibraryWindow,
        core: AppCore,
    }

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0, 580.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                st.win.render_contents(
                    ui,
                    st.core.io_manager(),
                    st.core.spectrum_manager(),
                    st.core.spectrogram_manager(),
                    &st.core.settings,
                    true,
                );
            },
            State { win, core },
        );
    harness.run();

    // 1. Export menu button must be disabled when selection is empty.
    let export_btn = harness.get_by_label("Export");
    assert!(
        export_btn.accesskit_node().is_disabled(),
        "Export must be disabled when no items are selected"
    );

    // 2. Switching tabs must clear the status message.
    assert!(harness.state().win.status_message.is_some());
    harness.get_by_label("Spectrogram Library").click();
    harness.run();
    assert_eq!(harness.state().win.active_tab, DataLibraryTab::Spectrogram);
    assert!(
        harness.state().win.status_message.is_none(),
        "Switching tabs must clear status_message"
    );

    // 3. Edit modals render via ModalShell (Escape cancels them) and fit inside [900, 580].
    harness.state_mut().win.start_new_instrument(true);
    harness.run();
    assert!(harness.state().win.has_open_modal());
    let save_btn = harness.get_by_label("Save");
    let save_rect = save_btn.rect();
    assert!(
        save_rect.max.x <= 900.0 && save_rect.max.y <= 580.0,
        "Edit modal must fit within [900, 580], got {save_rect:?}"
    );
    harness.key_press(egui::Key::Escape);
    harness.step();
    assert!(
        !harness.state().win.has_open_modal(),
        "Escape must cancel ModalShell edit modal"
    );

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_data_library_app_handlers_load_edit_delete() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use luracs_domain::{Spectrum, SpectrumData};
    use luracs_io::{N42Writer, WriteOptions};

    let dir = std::env::temp_dir().join("luracs_data_lib_app_handlers_test");
    drop(std::fs::remove_dir_all(&dir));
    let mut core = make_test_core(&dir);

    // Save a valid N42 XML spectrum into spectrum_library and index it.
    let spec_dir = core
        .settings
        .read_settings()
        .paths
        .spectrum_library
        .clone();
    std::fs::create_dir_all(&spec_dir).unwrap();
    let spec_path = spec_dir.join("SpecOne.xml");
    let mut spec = Spectrum::new(32, "SpecOne");
    spec.set_foreground(
        SpectrumData {
            y_axis: ndarray::Array1::from_vec(vec![2.0; 32]),
            channels: 32,
            total_counts: 64,
            live_time: 10.0,
            real_time: Some(10.0),
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: Some("SpecOne".into()),
            instrument: None,
        },
        None,
    );
    N42Writer::new(&spec, &spec_path, WriteOptions::default())
        .unwrap()
        .write_out()
        .unwrap();
    drop(core.step_with_commands([AppCommand::RunFileIndex]));

    // Test load_spectrums
    let mut win = DataLibraryWindow::new();
    win.open();
    win.selected_spectrums.insert(spec_path.clone());
    win.load_spectrums(core.io_manager(), std::slice::from_ref(&spec_path));
    let cmds: Vec<AppCommand> = win
        .gui_actions
        .drain()
        .into_iter()
        .filter_map(|ev| match ev {
            GuiAction::Command(cmd) => Some(*cmd),
            _ => None,
        })
        .collect();
    drop(core.step_with_commands(cmds));
    assert!(!core.spectrum_manager().spectrum_registry.is_empty());

    // Test render_bottom_bar across tabs + modal rendering via Harness
    struct AppState {
        win: DataLibraryWindow,
        core: AppCore,
        closed: bool,
    }
    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(820.0, 200.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut AppState| {
                if st.win.render_bottom_bar(
                    ui,
                    st.core.io_manager(),
                    st.core.spectrogram_manager(),
                    &st.core.settings,
                ) {
                    st.closed = true;
                }
                st.win.render_modals(
                    ui,
                    st.core.io_manager(),
                    st.core.spectrogram_manager(),
                );
                let cmds: Vec<AppCommand> = st
                    .win
                    .gui_actions
                    .drain()
                    .into_iter()
                    .filter_map(|ev| match ev {
                        GuiAction::Command(cmd) => Some(*cmd),
                        _ => None,
                    })
                    .collect();
                drop(st.core.step_with_commands(cmds));
            },
            AppState {
                win,
                core,
                closed: false,
            },
        );
    harness.run();

    // Edit selected spectrum -> opens Edit Spectrum modal -> Cancel
    harness.get_by_label("Edit").click();
    harness.run();
    assert!(harness.state().win.has_open_modal());
    harness.get_by_label("Cancel").click();
    harness.run();
    assert!(!harness.state().win.has_open_modal());

    // Delete -> Confirm Yes -> removes file
    harness.get_by_label("Delete").click();
    harness.run();
    assert!(harness.state().win.has_open_modal());
    harness.get_by_label("Yes").click();
    harness.run();
    assert!(!spec_path.exists());

    // Close button signals close
    harness.get_by_label("Close").click();
    harness.run();
    assert!(harness.state().closed);

    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_data_library_initial_state() {
    let win = DataLibraryWindow::new();
    assert_eq!(win.active_tab, DataLibraryTab::Spectrum);
    assert!(win.load_instrument);
    assert!(win.load_rois);
    assert!(!win.export_spectrum_data);
    assert!(!win.has_open_modal());
}

#[test]
fn test_data_library_open_tab() {
    let mut win = DataLibraryWindow::new();
    win.open_tab(0);
    assert!(win.needs_refresh);
    assert_eq!(win.active_tab, DataLibraryTab::Spectrum);

    win.open_tab(1);
    assert_eq!(win.active_tab, DataLibraryTab::Spectrogram);

    win.open_tab(2);
    assert_eq!(win.active_tab, DataLibraryTab::Roi);

    win.open_tab(3);
    assert_eq!(win.active_tab, DataLibraryTab::UniqueInstruments);

    win.open_tab(4);
    assert_eq!(win.active_tab, DataLibraryTab::GenericInstruments);

    win.open_tab(99);
    assert_eq!(win.active_tab, DataLibraryTab::Spectrum);
}

#[test]
fn test_format_duration() {
    assert_eq!(format_duration(0.0), "00:00");
    assert_eq!(format_duration(45.0), "00:45");
    assert_eq!(format_duration(65.0), "01:05");
    assert_eq!(format_duration(3600.0), "01:00:00");
    assert_eq!(format_duration(3665.0), "01:01:05");
}

#[test]
fn test_kittest_data_library_tabs_selection_and_delete() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use luracs_core::theme::ColorScheme;
    use luracs_domain::Spectrum;
    use luracs_io::{N42Writer, WriteOptions};

    let dir = std::env::temp_dir().join("luracs_data_lib_ui_test");
    drop(std::fs::remove_dir_all(&dir));
    let spec_dir = dir.join("spectrum_library");
    std::fs::create_dir_all(&spec_dir).unwrap();

    let spec = Spectrum::new(64, "LibSpec");
    let spec_path = spec_dir.join("LibSpec.xml");
    N42Writer::new(&spec, &spec_path, WriteOptions::default())
        .unwrap()
        .write_out()
        .unwrap();

    let mut file_index = FileIndex::new(
        &dir,
        Box::new(|_| Err("n/a".into())),
        Box::new(|_| Err("n/a".into())),
        Box::new(|_| Err("n/a".into())),
        Box::new(|_| Err("n/a".into())),
    );
    file_index.run_index_all();

    let sm = SpectrumManager::new(
        ColorScheme::default(),
        dir.clone(),
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/nuclide_data"
        )),
    )
    .unwrap();
    let tmpl = GenericInstrument {
        model: "GenX".into(),
        manufacturer: "MfrY".into(),
        ..Default::default()
    };
    let noop = || -> luracs_core::SaveFn { Box::new(|_| Err("noop".into())) };
    let mut io =
        luracs_core::IoManager::new(&dir, dir.clone(), false, noop(), noop(), noop(), noop());
    io.file_index = file_index;
    io.generic_instrument_library
        .set_raw("GenX", Instrument::Generic(tmpl.clone()))
        .unwrap();
    io.unique_instrument_library
        .set_raw(
            "MyDet",
            Instrument::Unique(UniqueInstrument::from_template("MyDet", &tmpl)),
        )
        .unwrap();
    drop(sm);

    struct State {
        win: DataLibraryWindow,
        io: luracs_core::IoManager,
        quick: Option<QuickLoad>,
    }
    let mut win = DataLibraryWindow::new();
    win.open();

    let mut harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(820.0, 520.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut State| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let q = st.win.render_tabs_table(ui, &st.io);
                if q.is_some() {
                    st.quick = q;
                }
            },
            State {
                win,
                io,
                quick: None,
            },
        );
    harness.run();

    // Tab 1: Spectrum Library -> select row
    harness
        .get_by_role_and_label(egui::accesskit::Role::ListItem, "LibSpec")
        .click();
    harness.run();
    assert_eq!(harness.state().win.selected_spectrums.len(), 1);
    harness.state_mut().win.initiate_delete();
    assert!(harness.state().win.has_open_modal());
    harness.state_mut().win.pending_delete = None;

    // Tab 2 & Tab 3
    harness.get_by_label("Spectrogram Library").click();
    harness.run();
    assert_eq!(harness.state().win.active_tab, DataLibraryTab::Spectrogram);

    harness.get_by_label("ROI Library").click();
    harness.run();
    assert_eq!(harness.state().win.active_tab, DataLibraryTab::Roi);

    // Tab 4: Unique Instruments -> select "MyDet"
    harness.get_by_label("Instruments").click();
    harness.run();
    assert_eq!(
        harness.state().win.active_tab,
        DataLibraryTab::UniqueInstruments
    );
    harness
        .get_by_role_and_label(egui::accesskit::Role::ListItem, "MyDet")
        .click();
    harness.run();
    assert_eq!(harness.state().win.selected_unique_instruments.len(), 1);

    // Tab 5: Generic Instruments -> select "GenX"
    harness.get_by_label("Generic Instruments").click();
    harness.run();
    assert_eq!(
        harness.state().win.active_tab,
        DataLibraryTab::GenericInstruments
    );
    harness
        .get_by_role_and_label(egui::accesskit::Role::ListItem, "GenX")
        .click();
    harness.run();
    assert_eq!(harness.state().win.selected_generic_instruments.len(), 1);

    drop(std::fs::remove_dir_all(&dir));
}
