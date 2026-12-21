use super::*;
use walkers::TileId;
use walkers::sources::TileSource;

#[test]
fn test_custom_url_source() {
    let raster = CustomUrlSource {
        template: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
        is_vector: false,
    };
    assert_eq!(
        raster.tile_url(TileId {
            zoom: 13,
            x: 4391,
            y: 2568
        }),
        "https://tile.openstreetmap.org/13/4391/2568.png"
    );
    assert_eq!(raster.tile_size(), 256);

    let style = offline_vector_style();
    assert!(!style.layers.is_empty());

    let dir = std::env::temp_dir().join("luracs_pmtiles_header_test");
    drop(std::fs::create_dir_all(&dir));
    let mut header = vec![0u8; 127];
    header[..8].copy_from_slice(b"PMTiles\x03");
    header[99] = 1; // MVT
    let vec_path = dir.join("vec.pmtiles");
    std::fs::write(&vec_path, &header).unwrap();
    assert!(pmtiles_is_vector(&vec_path));

    header[99] = 2; // PNG raster
    let ras_path = dir.join("ras.pmtiles");
    std::fs::write(&ras_path, &header).unwrap();
    assert!(!pmtiles_is_vector(&ras_path));
    drop(std::fs::remove_dir_all(&dir));

    let vector = CustomUrlSource {
        template: "http://127.0.0.1:8000/tiles/{z}/{x}/{y}.pbf".into(),
        is_vector: true,
    };
    assert_eq!(vector.tile_size(), 512);
}

#[test]
fn test_geojson_roundtrip_and_rctrk_parse() {
    let buf = MappingBuffer {
        timestamps: vec![1_700_000_000.0, 1_700_000_005.0],
        gps: vec![
            Some(GpsData {
                latitude: Some(55.6),
                longitude: Some(13.0),
                valid: true,
                ..Default::default()
            }),
            None,
        ],
        count_rate: vec![42.0, 99.0],
        dose_rate: vec![0.12, 0.25],
        roi_counts: std::sync::Arc::new(HashMap::new()),
    };

    let track = MapTrack::from_mapping_buffer(&buf);
    let geo = track.to_geojson();
    let features = geo["features"].as_array().unwrap();
    assert_eq!(features.len(), 1);
    assert_eq!(features[0]["geometry"]["coordinates"][0], 13.0);
    assert_eq!(features[0]["geometry"]["coordinates"][1], 55.6);

    let parsed = MapTrack::parse_geojson(&geo.to_string()).unwrap();
    assert_eq!(parsed.timestamps.len(), 1);
    assert!((parsed.count_rate[0] - 42.0).abs() < 1e-6);

    let rctrk = "Timestamp,Lat,Lon,DoseRate,CPS\n1700000010,55.61,13.01,0.18,55.5\n";
    let parsed_rc = MapTrack::parse_rctrk(rctrk).unwrap();
    assert_eq!(parsed_rc.timestamps.len(), 1);
    assert!((parsed_rc.dose_rate[0] - 0.18).abs() < 1e-6);
    assert!((parsed_rc.count_rate[0] - 55.5).abs() < 1e-6);

    // Radiacode 103/101 8-column TSV format with Windows FILETIME + validation
    let rc_tsv = "\
Timestamp\tTime\tLatitude\tLongitude\tAccuracy\tDoseRate\tCountRate\tComment
134093590261930000\t2025-12-04 21:57:06\t44.0014413\t-79.4869216\t3.79\t4.03\t2.17\t 
134093590263080000\t2025-12-04 21:57:06\t0.0\t0.0\t6.37\t4.03\t2.17\t 
134093590264080000\t2025-12-04 21:57:07\t44.0015000\t-79.4870000\t5.0\t-1.0\t2.17\t 
134093590265080000\t2025-12-04 21:57:08\t44.0014754\t-79.4872114\t6.37\t4.03\t2.17\t 
";
    let parsed_tsv = MapTrack::parse_rctrk(rc_tsv).unwrap();
    assert_eq!(parsed_tsv.timestamps.len(), 2);
    assert_eq!(parsed_tsv.latitudes[0], Some(44.0014413));
    assert_eq!(parsed_tsv.longitudes[0], Some(-79.4869216));
    assert!((parsed_tsv.dose_rate[0] - 4.03).abs() < 1e-6);
    assert!((parsed_tsv.count_rate[0] - 2.17).abs() < 1e-6);
    assert!((parsed_tsv.timestamps[0] - 1_764_885_426.193).abs() < 0.01);

    // Radiacode JSON .rctrk fixture (tests/data/simple_track.rctrk)
    let fixture = MapTrack::import_from_file(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/simple_track.rctrk"
    )))
    .unwrap();
    assert_eq!(fixture.timestamps.len(), 7);
    assert_eq!(fixture.timestamps[0], 1_754_311_653.0);
    assert_eq!(fixture.timestamps[6], 1_754_311_773.0);
    assert_eq!(fixture.latitudes[0], Some(55.780528));
    assert_eq!(fixture.longitudes[0], Some(13.014642));
}

#[test]
fn test_kittest_load_online_map_dialog_and_map_screen() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    // 1. LoadOnlineMapDialog closed + open interaction
    let mut dlg = LoadOnlineMapDialog::default();
    let mut closed = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime).build_ui(|ui| {
        assert!(dlg.render(ui).is_none());
    });
    closed.run();
    drop(closed);

    dlg.open_with_url("");
    assert!(dlg.open);
    struct DlgState {
        dlg: LoadOnlineMapDialog,
        submitted: Option<(String, bool, bool)>,
        closed: bool,
    }
    let mut dlg_harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(580.0, 200.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut DlgState| {
                let (sub, c) = st.dlg.render_contents(ui);
                if sub.is_some() {
                    st.submitted = sub;
                }
                st.closed |= c;
            },
            DlgState {
                dlg,
                submitted: None,
                closed: false,
            },
        );
    dlg_harness.run();
    dlg_harness.get_by_label("Save URL").click();
    dlg_harness.run();
    dlg_harness.get_by_label("OK").click();
    dlg_harness.run();
    assert_eq!(
        dlg_harness.state().submitted,
        Some((
            "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
            false,
            false,
        ))
    );
    assert!(dlg_harness.state().closed);

    // 2. MapScreen full layout with active track + GPS + LUT sidebar + Map Options menu
    let mut ms = MapScreen::new();
    let buf = MappingBuffer {
        timestamps: vec![1_700_000_000.0, 1_700_000_005.0],
        gps: vec![
            Some(GpsData {
                latitude: Some(55.591_592_4),
                longitude: Some(12.998_014_9),
                valid: true,
                ..Default::default()
            }),
            Some(GpsData {
                latitude: Some(55.592),
                longitude: Some(12.999),
                valid: true,
                ..Default::default()
            }),
        ],
        count_rate: vec![12.0, 24.0],
        dose_rate: vec![0.08, 0.16],
        roi_counts: std::sync::Arc::new(HashMap::new()),
    };
    ms.on_map_buffer_updated("TrackA", &buf);
    ms.on_gps_connection(true);
    ms.on_gps_updated(
        &GpsData {
            latitude: Some(55.591_592_4),
            longitude: Some(12.998_014_9),
            valid: true,
            ..Default::default()
        },
        0.0,
    );

    struct MapState {
        ms: MapScreen,
        actions: (bool, bool, bool, bool),
    }
    let mut map_harness = Harness::builder().with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut MapState| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let a = st.ms.render_screen(ui, 200);
                st.actions.0 |= a.0;
                st.actions.1 |= a.1;
                st.actions.2 |= a.2;
                st.actions.3 |= a.3;
            },
            MapState {
                ms,
                actions: (false, false, false, false),
            },
        );
    map_harness.run();

    // Toggle Auto checkbox in LUT sidebar.
    map_harness.get_by_label("Auto").click();
    map_harness.run();
    assert!(!map_harness.state().ms.auto_levels);
    map_harness.get_by_label("Auto").click();
    map_harness.run();
    assert!(map_harness.state().ms.auto_levels);

    // Open "Map Options" menu and click "Load Online Map".
    map_harness.get_by_label("Map Options").click();
    map_harness.run();
    map_harness.get_by_label("Load Online Map").click();
    map_harness.run();
    assert!(map_harness.state().actions.1);
}

#[test]
fn test_map_screen_hooks_and_import() {
    let mut ms = MapScreen::new();
    assert_eq!(ms.selected_data_key, "count_rate");

    let mut roi_counts = HashMap::new();
    roi_counts.insert("roi_cs".into(), vec![10.0, 20.0]);
    let buf = MappingBuffer {
        timestamps: vec![1_700_000_000.0, 1_700_000_005.0],
        gps: vec![
            Some(GpsData {
                latitude: Some(55.59),
                longitude: Some(12.99),
                valid: true,
                ..Default::default()
            }),
            Some(GpsData {
                latitude: Some(55.60),
                longitude: Some(13.00),
                valid: true,
                ..Default::default()
            }),
        ],
        count_rate: vec![15.0, 30.0],
        dose_rate: vec![0.1, 0.2],
        roi_counts: std::sync::Arc::new(roi_counts),
    };
    ms.on_map_buffer_updated("Run1", &buf);
    assert_eq!(ms.selected_track, "Run1");

    ms.move_to_start();
    ms.move_to_end();

    let gps = GpsData {
        latitude: Some(55.61),
        longitude: Some(13.01),
        valid: true,
        ..Default::default()
    };
    ms.on_gps_connection(true);
    ms.track_current_location = true;
    ms.on_gps_updated(&gps, 0.0);
    ms.move_to_current();
    ms.on_gps_connection(false);
    assert!(ms.latest_gps.is_none());

    ms.on_roi_removed("roi_cs");
    ms.on_spectrogram_closed("Run1");
    assert!(ms.selected_track.is_empty());

    // Import from file (.rctrk and invalid).
    let dir = std::env::temp_dir().join("luracs_map_import_test");
    drop(std::fs::create_dir_all(&dir));
    let rctrk_path = dir.join("track.rctrk");
    std::fs::write(&rctrk_path, "1700000010\t55.61\t13.01\t0.18\t55.5\n").unwrap();
    let imported = MapTrack::import_from_file(&rctrk_path).unwrap();
    assert_eq!(imported.timestamps.len(), 1);
    assert!(MapTrack::import_from_file(&dir.join("missing.geojson")).is_err());
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn test_map_screen_gps_overlay_works_without_tiles_and_status_states() {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0, 600.0))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, ms: &mut MapScreen| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let _ = ms.render_screen(ui, 200);
            },
            MapScreen::new(),
        );

    // 1. Disconnected state
    harness.run();
    assert!(harness.query_by_label("GPS: Disconnected").is_some());

    // 2. Connected without fix yet -> "GPS: Waiting for fix..."
    harness.state_mut().on_gps_connection(true);
    harness.run();
    assert!(harness.query_by_label("GPS: Waiting for fix...").is_some());

    // 3. First valid GPS fix centers the map and updates overlay even with no tiles loaded.
    harness.state_mut().on_gps_updated(
        &GpsData {
            latitude: Some(59.3293),
            longitude: Some(18.0686),
            valid: true,
            satellites: 7,
            ..Default::default()
        },
        0.0,
    );
    harness.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(300.0, 300.0)));
    harness.run();
    assert!(
        harness.state().hover_lat_lon.is_some(),
        "TrackOverlayPlugin must run even when no map tiles are loaded"
    );
    let (lat, lon) = harness.state().hover_lat_lon.unwrap();
    assert!(
        (lat - 59.3293).abs() < 1.0 && (lon - 18.0686).abs() < 1.0,
        "first valid GPS fix should center map near (59.33, 18.07), hovered ({lat}, {lon})"
    );
    assert_eq!(harness.state().live_gps_trail.len(), 1);

    // 4. Subsequent moved fix appends to live GPS trail; disconnect clears it.
    harness.state_mut().on_gps_updated(
        &GpsData {
            latitude: Some(59.3300),
            longitude: Some(18.0700),
            valid: true,
            satellites: 8,
            ..Default::default()
        },
        0.0,
    );
    assert_eq!(harness.state().live_gps_trail.len(), 2);
    harness.state_mut().on_gps_connection(false);
    assert!(harness.state().live_gps_trail.is_empty());
}

#[test]
fn test_map_screen_toolbar_and_gps_status_have_horizontal_inset_in_zero_margin_panel() {
    use craft_ui_contract::runtime::frame::{FrameInput, set_input, take_output};
    use luracs_egui_kit::theme_egui::{
        CraftAppearance, Density, Scheme, apply_appearance, craft_root_env,
    };

    let size = egui::vec2(620.0, 500.0);
    let ctx = egui::Context::default();
    luracs_egui_kit::install_craft_runtime(&ctx);
    ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
    apply_appearance(
        &ctx,
        &luracs_core::theme::catppuccin_mocha(),
        CraftAppearance {
            scheme: Scheme::Quiet,
            brightness: None,
            density: Density::Comfortable,
            ..Default::default()
        },
        14.0,
    );

    let mut ms = MapScreen::new();
    let mut shapes = Vec::new();
    for frame_idx in 0..2 {
        drop(take_output(&ctx));
        set_input(&ctx, FrameInput::new(craft_root_env(&ctx)));
        let raw_input = egui::RawInput {
            time: Some(f64::from(frame_idx) * 0.016),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            // Match `WorkbenchTabViewer::body` which gives `PanelId::Map` `egui::Margin::ZERO`.
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let _ = ms.render_screen(ui, 200);
                });
        });
        out.textures_delta.clear();
        shapes = out.shapes;
    }

    let mut text_rects: Vec<(String, egui::Rect)> = Vec::new();
    fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Vec(children) => {
                for c in children {
                    collect_texts(c, out);
                }
            }
            egui::Shape::Text(ts) => {
                out.push((
                    ts.galley.text().to_owned(),
                    ts.galley.rect.translate(ts.pos.to_vec2()),
                ));
            }
            _ => {}
        }
    }
    for clipped in &shapes {
        collect_texts(&clipped.shape, &mut text_rects);
    }

    let (_, gps_rect) = text_rects
        .iter()
        .find(|(t, _)| t == "GPS: Disconnected")
        .expect("painted 'GPS: Disconnected' text galley");
    assert!(
        gps_rect.left() >= 4.0,
        "'GPS: Disconnected' status label must be inset from the left panel border (>= 4px), got left={:.1}",
        gps_rect.left()
    );

    let (_, map_opts_text_rect) = text_rects
        .iter()
        .find(|(t, _)| t == "Map Options")
        .expect("painted 'Map Options' button label");
    // Button text includes button padding; the outer button frame must still be >= 4px from x=0.
    assert!(
        map_opts_text_rect.left() >= 14.0,
        "'Map Options' button must be inset from the left panel border, got text left={:.1}",
        map_opts_text_rect.left()
    );
}
