use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use walkers::TileId;
use walkers::sources::TileSource as _;

use super::*;

#[test]
fn custom_url_source() {
    let raster = CustomUrlSource {
        is_vector: false,
        template: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
    };
    assert_eq!(
        raster.tile_url(TileId {
            x: 4391,
            y: 2568,
            zoom: 13,
        }),
        "https://tile.openstreetmap.org/13/4391/2568.png"
    );
    assert_eq!(raster.tile_size(), 256);

    let style = offline_vector_style();
    assert!(!style.layers.is_empty());

    let dir = std::env::temp_dir().join("luracs_pmtiles_header_test");
    drop(std::fs::create_dir_all(&dir));
    let mut header = vec![0_u8; 127];
    if let Some(magic) = header.get_mut(..8) {
        magic.copy_from_slice(b"PMTiles\x03");
    }
    if let Some(tile_type) = header.get_mut(99) {
        *tile_type = 1; // MVT
    }
    let vec_path = dir.join("vec.pmtiles");
    std::fs::write(&vec_path, &header).unwrap();
    assert!(pmtiles_is_vector(&vec_path));

    if let Some(tile_type) = header.get_mut(99) {
        *tile_type = 2; // PNG raster
    }
    let ras_path = dir.join("ras.pmtiles");
    std::fs::write(&ras_path, &header).unwrap();
    assert!(!pmtiles_is_vector(&ras_path));
    drop(std::fs::remove_dir_all(&dir));

    let vector = CustomUrlSource {
        is_vector: true,
        template: "http://127.0.0.1:8000/tiles/{z}/{x}/{y}.pbf".into(),
    };
    assert_eq!(vector.tile_size(), 512);
}

#[test]
fn geojson_roundtrip_and_csv_rctrk_parse() {
    let buf = MappingBuffer {
        count_rate: vec![42.0_f64, 99.0_f64],
        dose_rate: vec![0.12_f64, 0.25_f64],
        gps: vec![
            Some(GpsData {
                latitude: Some(55.6_f64),
                longitude: Some(13.0_f64),
                valid: true,
                ..Default::default()
            }),
            None,
        ],
        roi_counts: std::sync::Arc::new(HashMap::new()),
        timestamps: vec![1_700_000_000.0_f64, 1_700_000_005.0_f64],
    };

    let track = MapTrack::from_mapping_buffer(&buf);
    let geo = track.to_geojson();
    let features = geo.get("features").and_then(Value::as_array).unwrap();
    assert_eq!(features.len(), 1);
    let first_coords = features
        .first()
        .and_then(|feat| feat.get("geometry"))
        .and_then(|geom| geom.get("coordinates"))
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(first_coords.first().and_then(Value::as_f64), Some(13.0_f64));
    assert_eq!(first_coords.get(1).and_then(Value::as_f64), Some(55.6_f64));

    let parsed = MapTrack::parse_geojson(&geo.to_string()).unwrap();
    assert_eq!(parsed.timestamps.len(), 1);
    assert!((parsed.count_rate.first().copied().unwrap_or_default() - 42.0_f64).abs() < 1e-6_f64);

    let rctrk = "Timestamp,Lat,Lon,DoseRate,CPS\n1700000010,55.61,13.01,0.18,55.5\n";
    let parsed_rc = MapTrack::parse_rctrk(rctrk).unwrap();
    assert_eq!(parsed_rc.timestamps.len(), 1);
    assert!((parsed_rc.dose_rate.first().copied().unwrap_or_default() - 0.18_f64).abs() < 1e-6_f64);
    assert!(
        (parsed_rc.count_rate.first().copied().unwrap_or_default() - 55.5_f64).abs() < 1e-6_f64
    );
}

#[test]
fn kittest_load_online_map_dialog() {
    struct DlgState {
        closed: bool,
        dlg: LoadOnlineMapDialog,
        submitted: Option<(String, bool, bool)>,
    }

    let mut dlg = LoadOnlineMapDialog::default();
    let mut closed = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .build_ui(|ui| {
            assert!(dlg.render(ui).is_none());
        });
    closed.run();
    drop(closed);

    dlg.open_with_url("");
    assert!(dlg.open);
    let mut dlg_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(580.0_f32, 200.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut DlgState| {
                let (sub, was_closed) = st.dlg.render_contents(ui);
                if sub.is_some() {
                    st.submitted = sub;
                }
                st.closed |= was_closed;
            },
            DlgState {
                closed: false,
                dlg,
                submitted: None,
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
}

#[test]
fn kittest_map_screen_controls_and_lut() {
    struct MapState {
        actions: (bool, bool, bool, bool),
        screen: MapScreen,
    }

    let mut screen = MapScreen::new();
    let buf = MappingBuffer {
        count_rate: vec![12.0_f64, 24.0_f64],
        dose_rate: vec![0.08_f64, 0.16_f64],
        gps: vec![
            Some(GpsData {
                latitude: Some(55.591_592_4_f64),
                longitude: Some(12.998_014_9_f64),
                valid: true,
                ..Default::default()
            }),
            Some(GpsData {
                latitude: Some(55.592_f64),
                longitude: Some(12.999_f64),
                valid: true,
                ..Default::default()
            }),
        ],
        roi_counts: std::sync::Arc::new(HashMap::new()),
        timestamps: vec![1_700_000_000.0_f64, 1_700_000_005.0_f64],
    };
    screen.on_map_buffer_updated("TrackA", &buf);
    screen.on_gps_connection(true);
    screen.on_gps_updated(
        &GpsData {
            latitude: Some(55.591_592_4_f64),
            longitude: Some(12.998_014_9_f64),
            valid: true,
            ..Default::default()
        },
        0.0_f64,
    );

    let mut map_harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0_f32, 600.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, st: &mut MapState| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let act = st.screen.render_screen(ui, 200);
                st.actions.0 |= act.0;
                st.actions.1 |= act.1;
                st.actions.2 |= act.2;
                st.actions.3 |= act.3;
            },
            MapState {
                actions: (false, false, false, false),
                screen,
            },
        );
    map_harness.run();

    // Toggle Auto checkbox in LUT sidebar.
    map_harness.get_by_label("Auto").click();
    map_harness.run();
    assert!(!map_harness.state().screen.auto_levels);
    map_harness.get_by_label("Auto").click();
    map_harness.run();
    assert!(map_harness.state().screen.auto_levels);

    // Open "Map Options" menu and click "Load Online Map".
    map_harness.get_by_label("Map Options").click();
    map_harness.run();
    map_harness.get_by_label("Load Online Map").click();
    map_harness.run();
    assert!(map_harness.state().actions.1);
}

#[test]
fn map_screen_gps_overlay_works_without_tiles_and_status_states() {
    let mut harness = Harness::builder()
        .with_context_setup(luracs_egui_kit::install_craft_runtime)
        .with_size(egui::vec2(900.0_f32, 600.0_f32))
        .with_accessibility_check(false)
        .build_ui_state(
            |ui, screen: &mut MapScreen| {
                ui.ctx()
                    .set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
                let _ = screen.render_screen(ui, 200);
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
            latitude: Some(59.3293_f64),
            longitude: Some(18.0686_f64),
            satellites: 7,
            valid: true,
            ..Default::default()
        },
        0.0_f64,
    );
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(egui::pos2(300.0_f32, 300.0_f32)));
    harness.run();
    assert!(
        harness.state().hover_lat_lon.is_some(),
        "TrackOverlayPlugin must run even when no map tiles are loaded"
    );
    let (lat, lon) = harness.state().hover_lat_lon.unwrap();
    assert!(
        (lat - 59.3293_f64).abs() < 1.0_f64 && (lon - 18.0686_f64).abs() < 1.0_f64,
        "first valid GPS fix should center map near (59.33, 18.07), hovered ({lat}, {lon})"
    );
    assert_eq!(harness.state().live_gps_trail.len(), 1);

    // 4. Subsequent moved fix appends to live GPS trail; disconnect clears it.
    harness.state_mut().on_gps_updated(
        &GpsData {
            latitude: Some(59.3300_f64),
            longitude: Some(18.0700_f64),
            satellites: 8,
            valid: true,
            ..Default::default()
        },
        0.0_f64,
    );
    assert_eq!(harness.state().live_gps_trail.len(), 2);
    harness.state_mut().on_gps_connection(false);
    assert_eq!(harness.state().live_gps_trail.len(), 0);
}

#[test]
fn map_screen_hooks_and_import() {
    let mut screen = MapScreen::new();
    assert_eq!(screen.selected_data_key, "count_rate");

    let mut roi_counts = HashMap::new();
    roi_counts.insert("roi_cs".into(), vec![10.0_f64, 20.0_f64]);
    let buf = MappingBuffer {
        count_rate: vec![15.0_f64, 30.0_f64],
        dose_rate: vec![0.1_f64, 0.2_f64],
        gps: vec![
            Some(GpsData {
                latitude: Some(55.59_f64),
                longitude: Some(12.99_f64),
                valid: true,
                ..Default::default()
            }),
            Some(GpsData {
                latitude: Some(55.60_f64),
                longitude: Some(13.00_f64),
                valid: true,
                ..Default::default()
            }),
        ],
        roi_counts: std::sync::Arc::new(roi_counts),
        timestamps: vec![1_700_000_000.0_f64, 1_700_000_005.0_f64],
    };
    screen.on_map_buffer_updated("Run1", &buf);
    assert_eq!(screen.selected_track, "Run1");

    screen.move_to_start();
    screen.move_to_end();

    let gps = GpsData {
        latitude: Some(55.61_f64),
        longitude: Some(13.01_f64),
        valid: true,
        ..Default::default()
    };
    screen.on_gps_connection(true);
    screen.track_current_location = true;
    screen.on_gps_updated(&gps, 0.0_f64);
    screen.move_to_current();
    screen.on_gps_connection(false);
    assert!(screen.latest_gps.is_none());

    screen.on_roi_removed("roi_cs");
    screen.on_spectrogram_closed("Run1");
    assert_eq!(screen.selected_track, "");

    // Import from file (.rctrk and invalid).
    let dir = std::env::temp_dir().join("luracs_map_import_test");
    drop(std::fs::create_dir_all(&dir));
    let rctrk_path = dir.join("track.rctrk");
    std::fs::write(&rctrk_path, "1700000010\t55.61\t13.01\t0.18\t55.5\n").unwrap();
    let imported = MapTrack::import_from_file(&rctrk_path).unwrap();
    assert_eq!(imported.timestamps.len(), 1);
    drop(MapTrack::import_from_file(&dir.join("missing.geojson")).unwrap_err());
    drop(std::fs::remove_dir_all(&dir));
}

#[test]
fn map_screen_toolbar_and_gps_status_have_horizontal_inset_in_zero_margin_panel() {
    use craft_ui_contract::runtime::frame::{FrameInput, set_input, take_output};
    use luracs_egui_kit::theme_egui::{
        CraftAppearance, Density, Scheme, apply_appearance, craft_root_env,
    };

    fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                collect_texts(child, out);
            }
        } else if let egui::Shape::Text(text_shape) = shape {
            out.push((
                text_shape.galley.text().to_owned(),
                text_shape.galley.rect.translate(text_shape.pos.to_vec2()),
            ));
        }
    }

    let size = egui::vec2(620.0_f32, 500.0_f32);
    let ctx = egui::Context::default();
    luracs_egui_kit::install_craft_runtime(&ctx);
    ctx.set_missing_glyph_policy(egui::epaint::text::MissingGlyphPolicy::Tofu);
    apply_appearance(
        &ctx,
        &luracs_core::theme::catppuccin_mocha(),
        CraftAppearance {
            brightness: None,
            density: Density::Comfortable,
            scheme: Scheme::Quiet,
            ..Default::default()
        },
        14.0_f32,
    );

    let mut screen = MapScreen::new();
    let mut shapes = Vec::new();
    for frame_idx in 0_u32..2_u32 {
        drop(take_output(&ctx));
        set_input(&ctx, FrameInput::new(craft_root_env(&ctx)));
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            time: Some(f64::from(frame_idx) * 0.016_f64),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw_input, |ui| {
            // Match `WorkbenchTabViewer::body` which gives `PanelId::Map` `egui::Margin::ZERO`.
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    let _ = screen.render_screen(ui, 200);
                });
        });
        out.textures_delta.clear();
        shapes = out.shapes;
    }

    let mut text_rects: Vec<(String, egui::Rect)> = Vec::new();
    for clipped in &shapes {
        collect_texts(&clipped.shape, &mut text_rects);
    }

    let (_, gps_rect) = text_rects
        .iter()
        .find(|(text, _)| text == "GPS: Disconnected")
        .expect("painted 'GPS: Disconnected' text galley");
    assert!(
        gps_rect.left() >= 4.0_f32,
        "'GPS: Disconnected' status label must be inset from the left panel border (>= 4px), got left={:.1}",
        gps_rect.left()
    );

    let (_, map_opts_text_rect) = text_rects
        .iter()
        .find(|(text, _)| text == "Map Options")
        .expect("painted 'Map Options' button label");
    // Button text includes button padding; the outer button frame must still be >= 4px from x=0.
    assert!(
        map_opts_text_rect.left() >= 14.0_f32,
        "'Map Options' button must be inset from the left panel border, got text left={:.1}",
        map_opts_text_rect.left()
    );
}

#[test]
fn radiacode_rctrk_tsv_and_json_parse() {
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
    assert_eq!(
        parsed_tsv.latitudes.first().copied(),
        Some(Some(44.001_441_3_f64))
    );
    assert_eq!(
        parsed_tsv.longitudes.first().copied(),
        Some(Some(-79.486_921_6_f64))
    );
    assert!(
        (parsed_tsv.dose_rate.first().copied().unwrap_or_default() - 4.03_f64).abs() < 1e-6_f64
    );
    assert!(
        (parsed_tsv.count_rate.first().copied().unwrap_or_default() - 2.17_f64).abs() < 1e-6_f64
    );
    assert!(
        (parsed_tsv.timestamps.first().copied().unwrap_or_default() - 1_764_885_426.193_f64).abs()
            < 0.01_f64
    );

    // Radiacode JSON .rctrk fixture (tests/data/simple_track.rctrk)
    let fixture = MapTrack::import_from_file(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/simple_track.rctrk"
    )))
    .unwrap();
    assert_eq!(fixture.timestamps.len(), 7);
    assert_eq!(
        fixture.timestamps.first().copied(),
        Some(1_754_311_653.0_f64)
    );
    assert_eq!(
        fixture.timestamps.get(6).copied(),
        Some(1_754_311_773.0_f64)
    );
    assert_eq!(
        fixture.latitudes.first().copied(),
        Some(Some(55.780_528_f64))
    );
    assert_eq!(
        fixture.longitudes.first().copied(),
        Some(Some(13.014_642_f64))
    );
}
