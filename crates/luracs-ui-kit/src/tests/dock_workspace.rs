use egui::Vec2;

use super::*;

#[test]
fn compass_cells_hit_test_before_edge_fallback() {
    let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(400.0, 300.0));
    let cells = compass_cells(rect).expect("400x300 fits compass");
    for (expected_zone, cell_rect) in cells {
        assert_eq!(
            drop_zone_for_point(rect, cell_rect.center()),
            Some(expected_zone),
            "compass cell {expected_zone:?} at {:?} should resolve to itself",
            cell_rect.center()
        );
    }
    // Tiny rect omits compass and still resolves outer edges.
    let tiny = Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 40.0));
    assert!(compass_cells(tiny).is_none());
    assert_eq!(
        drop_zone_for_point(tiny, Pos2::new(2.0, 20.0)),
        Some(DropZone::Left)
    );
}

#[test]
fn dock_workspace_collapse_edge_cases_focus_migration_and_mutual_exclusion() {
    // 1. 2-column Leaf|Leaf mutual exclusion & focus migration out of collapsed branch.
    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let left_leaf = ws.first_leaf_id().unwrap();
    let right_leaf = ws
        .split_leaf(left_leaf, DropZone::Right, 0.5, vec![TestTab::Inspector])
        .unwrap();
    assert!(ws.has_collapsible_left());
    assert!(ws.has_collapsible_right());
    assert!(!ws.has_distinct_center());

    ws.focused_leaf = Some(right_leaf);
    ws.set_collapsed_right(true);
    assert!(ws.collapsed_right);
    assert!(!ws.collapsed_left);
    assert_eq!(
        ws.focused_leaf,
        Some(left_leaf),
        "collapsing right must move focused_leaf to visible left leaf"
    );

    // Collapsing left in a 2-column workspace must uncollapse right (mutual exclusion).
    ws.set_collapsed_left(true);
    assert!(ws.collapsed_left);
    assert!(!ws.collapsed_right);
    assert_eq!(
        ws.focused_leaf,
        Some(right_leaf),
        "collapsing left must move focused_leaf to visible right leaf"
    );

    // 2. remove_tab emptying a collapsed branch clears its collapsed flag immediately.
    assert!(ws.remove_tab(&TestTab::Spectrum));
    assert!(
        !ws.collapsed_left,
        "remove_tab emptying collapsed left branch must clear collapsed_left"
    );

    // 3. float_group taking a collapsed branch clears its collapsed flag immediately.
    let leaf = ws.first_leaf_id().unwrap();
    let side = ws
        .split_leaf(leaf, DropZone::Right, 0.74, vec![TestTab::Console])
        .unwrap();
    ws.set_collapsed_right(true);
    assert!(ws.collapsed_right);
    assert!(
        ws.float_group(side, [100.0, 100.0], [300.0, 200.0])
            .is_some()
    );
    assert!(
        !ws.collapsed_right,
        "float_group removing collapsed right branch must clear collapsed_right"
    );
}

#[test]
fn dock_workspace_collapsed_side_serde_sanitize_and_fingerprint() {
    // 1. Legacy v2 JSON without collapsed/flyout fields deserializes cleanly with defaults.
    let legacy_json = r#"{
        "root": {
            "Split": {
                "axis": "Horizontal",
                "fraction": 0.74,
                "first": { "Leaf": { "id": 1, "tabs": ["Spectrum"], "active": 0 } },
                "second": { "Leaf": { "id": 2, "tabs": ["Inspector", "Console"], "active": 0 } }
            }
        },
        "focused_leaf": 1,
        "next_leaf_id": 3,
        "floating": []
    }"#;
    let mut ws: DockWorkspace<TestTab> =
        serde_json::from_str(legacy_json).expect("legacy v2 json deserializes");
    assert!(!ws.collapsed_left);
    assert!(!ws.collapsed_right);
    assert_eq!(ws.flyout_width_left, None);
    assert_eq!(ws.flyout_width_right, None);
    assert!(ws.has_collapsible_right());
    assert_eq!(ws.collect_tabs_in_right_branch().len(), 2);

    // 2. Fingerprint tracks collapsed flags and quantized flyout widths.
    let fp_base = ws.fingerprint();
    ws.set_collapsed_right(true);
    assert!(ws.collapsed_right);
    let fp_collapsed = ws.fingerprint();
    assert_ne!(fp_base, fp_collapsed);

    ws.flyout_width_right = Some(340.0);
    let fp_resized = ws.fingerprint();
    assert_ne!(fp_collapsed, fp_resized);

    // 3. Round-trip preserves collapsed & flyout fields.
    let round_trip: DockWorkspace<TestTab> =
        serde_json::from_str(&serde_json::to_string(&ws).expect("serialize")).expect("deserialize");
    assert!(round_trip.collapsed_right);
    assert_eq!(round_trip.flyout_width_right, Some(340.0));

    // 4. focus_or_open on a tab inside a collapsed branch expands that branch.
    assert!(!ws.focus_or_open(TestTab::Console));
    assert!(
        !ws.collapsed_right,
        "focus_or_open must expand collapsed right branch"
    );
    assert!(ws.is_panel_active(&TestTab::Console));

    // 5. sanitize() clamps flyout widths to 220..=560 and clears non-finite values.
    ws.flyout_width_left = Some(100.0);
    ws.flyout_width_right = Some(900.0);
    ws.sanitize();
    assert_eq!(ws.flyout_width_left, Some(MIN_FLYOUT_WIDTH));
    assert_eq!(ws.flyout_width_right, Some(MAX_FLYOUT_WIDTH));

    ws.flyout_width_left = Some(f32::NAN);
    ws.flyout_width_right = Some(f32::INFINITY);
    ws.sanitize();
    assert_eq!(ws.flyout_width_left, None);
    assert_eq!(ws.flyout_width_right, None);

    // Single-leaf workspace clears invalid collapsed flags during sanitize().
    let mut single = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    single.collapsed_left = true;
    single.collapsed_right = true;
    single.sanitize();
    assert!(!single.collapsed_left);
    assert!(!single.collapsed_right);
}

#[test]
fn dock_workspace_group_edge_cases_duplicates_non_empty_redock_and_invalid_ids() {
    let mut ws = DockWorkspace::new_leaf(vec![
        TestTab::Spectrum,
        TestTab::Spectrogram,
        TestTab::Console,
    ]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");
    let missing = LeafId(9999);

    // Invalid LeafId no-ops across all 5 group APIs.
    assert!(!ws.move_group(missing, leaf1, DropZone::Left));
    assert!(!ws.move_group(leaf1, missing, DropZone::Left));
    assert!(!ws.insert_group_at(missing, leaf1, 0));
    assert!(!ws.insert_group_at(leaf1, missing, 0));
    assert!(
        ws.float_group(missing, [10.0, 10.0], [300.0, 200.0])
            .is_none()
    );
    assert!(!ws.dock_group_to_empty_root(missing));
    assert!(!ws.redock_floating_group(missing));

    // Duplicate-key active-tab preservation in insert_group_at:
    // target leaf1 has [Spectrum, Spectrogram, Console];
    // floating group has [Spectrogram (active=0, duplicate), Inspector (new)] inserted at index 0.
    // After insert: [Inspector, Spectrum, Spectrogram, Console] -> active must be 2 (Spectrogram)!
    let dup_float_id = LeafId(500);
    ws.floating.push(FloatingGroup {
        id: dup_float_id,
        tabs: vec![TestTab::Spectrogram, TestTab::Inspector],
        active: 0,
        pos: [20.0, 20.0],
        size: [300.0, 200.0],
        native: false,
    });
    ws.next_leaf_id = ws.next_leaf_id.max(501);
    assert!(ws.insert_group_at(dup_float_id, leaf1, 0));
    assert!(
        matches!(
            ws.root,
            DockNode::Leaf { ref tabs, active: 2, .. }
                if tabs == &[
                    TestTab::Inspector,
                    TestTab::Spectrum,
                    TestTab::Spectrogram,
                    TestTab::Console
                ]
        ),
        "expected Spectrogram at index 2 to remain active after duplicate-key insert, got {:?}",
        ws.root
    );

    // Float with non-finite/tiny geometry -> sanitized immediately in float_group.
    let leaf2 = ws
        .split_leaf(leaf1, DropZone::Right, 0.5, vec![TestTab::Log])
        .expect("leaf2");
    let fl_id = ws
        .float_group(leaf2, [f32::NAN, f32::INFINITY], [40.0, f32::NAN])
        .expect("float_group");
    let fl = ws
        .floating
        .iter()
        .find(|g| g.id == fl_id)
        .expect("floating");
    assert_eq!(fl.pos, [0.0, 0.0]);
    assert_eq!(fl.size, [120.0, 280.0]);

    // insert_group_at into a floating group.
    let leaf3 = ws
        .split_leaf(leaf1, DropZone::Bottom, 0.5, vec![TestTab::Console])
        .expect("leaf3");
    assert!(ws.insert_group_at(leaf3, fl_id, 0));
    let fl = ws
        .floating
        .iter()
        .find(|g| g.id == fl_id)
        .expect("floating");
    assert_eq!(fl.tabs, vec![TestTab::Console, TestTab::Log]);
    assert_eq!(fl.active, 0);

    // redock_floating_group when root is non-empty -> splits right preserving tabs & active.
    assert!(ws.redock_floating_group(fl_id));
    assert!(ws.floating.is_empty());
    assert!(matches!(
        ws.root,
        DockNode::Split {
            axis: SplitAxis::Horizontal,
            ref second,
            ..
        } if matches!(
            second.as_ref(),
            DockNode::Leaf { tabs, active: 0, .. }
                if tabs == &[TestTab::Console, TestTab::Log]
        )
    ));

    // focused_tab() falls back to first floating group when root is Empty and focused_leaf is None.
    let mut float_only: DockWorkspace<TestTab> = DockWorkspace::new();
    float_only.floating.push(FloatingGroup {
        id: LeafId(1),
        tabs: vec![TestTab::Spectrum, TestTab::Log],
        active: 1,
        pos: [10.0, 10.0],
        size: [300.0, 200.0],
        native: false,
    });
    float_only.focused_leaf = None;
    assert_eq!(float_only.focused_tab(), Some(&TestTab::Log));
}

#[test]
fn dock_workspace_group_split_merge_insert_float_and_redock() {
    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");
    let leaf2 = ws
        .split_leaf(
            leaf1,
            DropZone::Right,
            0.5,
            vec![TestTab::Inspector, TestTab::Console],
        )
        .expect("leaf2");
    assert!(ws.set_active_tab(leaf2, 1)); // Console is active in leaf2

    // Self-drop is a safe no-op.
    assert!(!ws.move_group(leaf2, leaf2, DropZone::Left));
    assert!(!ws.move_group(leaf2, leaf2, DropZone::Center));
    assert!(!ws.insert_group_at(leaf2, leaf2, 0));

    // Move group leaf2 to Bottom of leaf1: splits vertically, preserving order & active=1 (Console).
    assert!(ws.move_group(leaf2, leaf1, DropZone::Bottom));
    let new_bottom_id = match &ws.root {
        DockNode::Split {
            axis: SplitAxis::Vertical,
            first,
            second,
            ..
        } => {
            assert!(matches!(
                first.as_ref(),
                DockNode::Leaf { id, tabs, .. }
                    if *id == leaf1 && tabs == &[TestTab::Spectrum, TestTab::Spectrogram]
            ));
            match second.as_ref() {
                DockNode::Leaf { id, tabs, active } => {
                    assert_eq!(tabs, &[TestTab::Inspector, TestTab::Console]);
                    assert_eq!(*active, 1);
                    *id
                }
                other => panic!("expected bottom leaf, got {other:?}"),
            }
        }
        other => panic!("expected vertical split, got {other:?}"),
    };
    assert_eq!(ws.focused_leaf, Some(new_bottom_id));

    // Float the bottom group preserving both tabs and active=1 (Console).
    let float_id = ws
        .float_group(new_bottom_id, [100.0, 80.0], [360.0, 240.0])
        .expect("float_group");
    assert_eq!(ws.floating.len(), 1);
    assert_eq!(
        ws.floating[0].tabs,
        vec![TestTab::Inspector, TestTab::Console]
    );
    assert_eq!(ws.floating[0].active, 1);
    // Floating an already-floating group is a no-op.
    assert!(
        ws.float_group(float_id, [0.0, 0.0], [200.0, 200.0])
            .is_none()
    );

    // Insert floating group into leaf1 at slot 1: [Spectrum, Inspector, Console, Spectrogram], active=2 (Console).
    assert!(ws.insert_group_at(float_id, leaf1, 1));
    assert!(ws.floating.is_empty());
    assert!(matches!(
        ws.root,
        DockNode::Leaf { ref tabs, active: 2, .. }
            if tabs == &[
                TestTab::Spectrum,
                TestTab::Inspector,
                TestTab::Console,
                TestTab::Spectrogram
            ]
    ));

    // Split again, then test Center merge preserving active tab of dragged group.
    let leaf3 = ws
        .split_leaf(leaf1, DropZone::Right, 0.5, vec![TestTab::Log])
        .expect("leaf3");
    // Merge leaf1 (active=2 -> Console) into leaf3 via Center.
    assert!(ws.move_group(leaf1, leaf3, DropZone::Center));
    assert!(matches!(
        ws.root,
        DockNode::Leaf { id, ref tabs, active: 3 }
            if id == leaf3
                && tabs == &[
                    TestTab::Log,
                    TestTab::Spectrum,
                    TestTab::Inspector,
                    TestTab::Console,
                    TestTab::Spectrogram
                ]
    ));

    // Float sole remaining leaf -> root becomes Empty; redock_floating_group restores root.
    let sole_float = ws
        .float_group(leaf3, [40.0, 40.0], [400.0, 300.0])
        .expect("float sole leaf");
    assert!(matches!(ws.root, DockNode::Empty));
    assert_eq!(ws.floating.len(), 1);
    assert_eq!(ws.floating[0].active, 3);

    // Serde round-trip while root is empty and floating group is multi-tab.
    let json = serde_json::to_string(&ws).expect("serialize");
    let parsed: DockWorkspace<TestTab> = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed, ws);

    // Redock into empty root.
    assert!(ws.redock_floating_group(sole_float));
    assert!(ws.floating.is_empty());
    assert!(matches!(
        ws.root,
        DockNode::Leaf { ref tabs, active: 3, .. } if tabs.len() == 5
    ));
}

#[test]
fn dock_workspace_insert_tab_at_same_leaf_cross_leaf_and_floating() {
    let mut ws = DockWorkspace::new_leaf(vec![
        TestTab::Spectrum,
        TestTab::Spectrogram,
        TestTab::Inspector,
    ]);
    let leaf1 = ws.first_leaf_id().expect("leaf1");

    // Same-slot no-ops for index 1 (Spectrogram): slots 1 and 2 keep it in place.
    assert!(!ws.insert_tab_at(TestTab::Spectrogram, leaf1, 1));
    assert!(!ws.insert_tab_at(TestTab::Spectrogram, leaf1, 2));

    // Same-leaf reorder left -> right: [Spectrum, Spectrogram, Inspector] -> [Spectrogram, Inspector, Spectrum].
    assert!(ws.insert_tab_at(TestTab::Spectrum, leaf1, 3));
    assert!(matches!(
        ws.root,
        DockNode::Leaf { ref tabs, active: 2, .. }
            if tabs == &[TestTab::Spectrogram, TestTab::Inspector, TestTab::Spectrum]
    ));
    assert_eq!(ws.focused_leaf, Some(leaf1));

    // Same-leaf reorder right -> left (to index 0): back to [Spectrum, Spectrogram, Inspector].
    assert!(ws.insert_tab_at(TestTab::Spectrum, leaf1, 0));
    assert!(matches!(
        ws.root,
        DockNode::Leaf { ref tabs, active: 0, .. }
            if tabs == &[TestTab::Spectrum, TestTab::Spectrogram, TestTab::Inspector]
    ));

    // Same-leaf reorder right -> middle: Inspector (idx 2) to idx 1 -> [Spectrum, Inspector, Spectrogram].
    assert!(ws.insert_tab_at(TestTab::Inspector, leaf1, 1));
    assert!(matches!(
        ws.root,
        DockNode::Leaf { ref tabs, active: 1, .. }
            if tabs == &[TestTab::Spectrum, TestTab::Inspector, TestTab::Spectrogram]
    ));

    // Split right to create leaf2 with [Console, Log].
    let leaf2 = ws
        .split_leaf(
            leaf1,
            DropZone::Right,
            0.5,
            vec![TestTab::Console, TestTab::Log],
        )
        .expect("split right");
    assert_eq!(ws.focused_leaf, Some(leaf2));

    // Cross-leaf insert at index 0 of leaf1: Console -> [Console, Spectrum, Inspector, Spectrogram].
    assert!(ws.insert_tab_at(TestTab::Console, leaf1, 0));
    match &ws.root {
        DockNode::Split { first, second, .. } => {
            assert!(matches!(
                first.as_ref(),
                DockNode::Leaf { tabs, active: 0, .. }
                    if tabs == &[
                        TestTab::Console,
                        TestTab::Spectrum,
                        TestTab::Inspector,
                        TestTab::Spectrogram
                    ]
            ));
            assert!(matches!(
                second.as_ref(),
                DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Log]
            ));
        }
        other => panic!("expected Split, got {other:?}"),
    }

    // Cross-leaf insert at middle (idx 2) of leaf1: Log moves and leaf2 prunes, collapsing split!
    assert!(ws.insert_tab_at(TestTab::Log, leaf1, 2));
    assert!(matches!(
        ws.root,
        DockNode::Leaf { id, ref tabs, active: 2 }
            if id == leaf1
                && tabs == &[
                    TestTab::Console,
                    TestTab::Spectrum,
                    TestTab::Log,
                    TestTab::Inspector,
                    TestTab::Spectrogram
                ]
    ));

    // Non-existent target leaf is a safe no-op.
    assert!(!ws.insert_tab_at(TestTab::Console, LeafId(999), 0));

    // Tear off Console into a floating group.
    let float_id = ws
        .tear_off_tab(TestTab::Console, [40.0, 40.0], [320.0, 240.0])
        .expect("tear off Console");
    assert_eq!(ws.floating.len(), 1);

    // Docked -> floating insertion at index 0: Log joins floating [Log, Console].
    assert!(ws.insert_tab_at(TestTab::Log, float_id, 0));
    assert_eq!(ws.floating[0].tabs, vec![TestTab::Log, TestTab::Console]);
    assert_eq!(ws.floating[0].active, 0);
    assert_eq!(ws.focused_leaf, Some(float_id));

    // Same-floating-group reorder: [Log, Console] -> [Console, Log].
    assert!(ws.insert_tab_at(TestTab::Log, float_id, 2));
    assert_eq!(ws.floating[0].tabs, vec![TestTab::Console, TestTab::Log]);
    assert_eq!(ws.floating[0].active, 1);

    // Floating -> docked insertion at end (idx 99 clamped to len): Console re-docks at end of leaf1.
    assert!(ws.insert_tab_at(TestTab::Console, leaf1, 99));
    assert_eq!(ws.floating[0].tabs, vec![TestTab::Log]);
    assert!(matches!(
        ws.root,
        DockNode::Leaf { ref tabs, active: 3, .. }
            if tabs == &[
                TestTab::Spectrum,
                TestTab::Inspector,
                TestTab::Spectrogram,
                TestTab::Console
            ]
    ));

    // Floating -> docked insertion of last floating tab prunes the floating group.
    assert!(ws.insert_tab_at(TestTab::Log, leaf1, 1));
    assert!(ws.floating.is_empty());
    assert!(matches!(
        ws.root,
        DockNode::Leaf { ref tabs, active: 1, .. }
            if tabs == &[
                TestTab::Spectrum,
                TestTab::Log,
                TestTab::Inspector,
                TestTab::Spectrogram,
                TestTab::Console
            ]
    ));
}

#[test]
fn dock_workspace_move_tab_all_zones_and_sole_tab_guard() {
    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let left_id = ws.first_leaf_id().expect("left");

    // Sole-tab self-drop is a safe no-op.
    assert!(!ws.move_tab(TestTab::Spectrum, left_id, DropZone::Left));
    assert!(!ws.move_tab(TestTab::Spectrum, left_id, DropZone::Center));
    assert_eq!(ws.iter_tabs().len(), 1);

    // Add Spectrogram and move it to the Bottom of left_id -> vertical split.
    assert!(ws.focus_or_open(TestTab::Spectrogram));
    assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Bottom));
    assert!(matches!(
        ws.root,
        DockNode::Split {
            axis: SplitAxis::Vertical,
            ..
        }
    ));

    // Move Spectrogram back to Center of left_id -> merges and collapses split!
    assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Center));
    assert!(matches!(ws.root, DockNode::Leaf { ref tabs, .. } if tabs.len() == 2));

    // Move Spectrogram to Left -> horizontal split with Spectrogram in first.
    assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Left));
    match &ws.root {
        DockNode::Split {
            axis: SplitAxis::Horizontal,
            first,
            ..
        } => {
            assert!(matches!(
                first.as_ref(),
                DockNode::Leaf { tabs, .. } if tabs == &[TestTab::Spectrogram]
            ));
        }
        other => panic!("expected Horizontal split, got {other:?}"),
    }

    // Tear off Spectrogram into a floating group.
    let float_id = ws
        .tear_off_tab(TestTab::Spectrogram, [120.0, 90.0], [360.0, 240.0])
        .expect("tear off");
    assert_eq!(ws.floating.len(), 1);
    assert_eq!(ws.floating[0].id, float_id);
    assert!(ws.is_panel_open(&TestTab::Spectrogram));

    // Re-dock floating tab into left_id (Top).
    assert!(ws.move_tab(TestTab::Spectrogram, left_id, DropZone::Top));
    assert!(ws.floating.is_empty());
    assert!(matches!(
        ws.root,
        DockNode::Split {
            axis: SplitAxis::Vertical,
            ..
        }
    ));
}

#[test]
fn dock_workspace_sanitize_repairs_tampered_state() {
    let mut ws: DockWorkspace<TestTab> = DockWorkspace {
        root: DockNode::Split {
            axis: SplitAxis::Horizontal,
            fraction: f32::NAN,
            default_fraction: Some(f32::INFINITY),
            first: Box::new(DockNode::Leaf {
                id: LeafId(10),
                tabs: vec![],
                active: 3,
            }),
            second: Box::new(DockNode::Split {
                axis: SplitAxis::Vertical,
                fraction: 0.99,
                default_fraction: Some(0.01),
                first: Box::new(DockNode::Leaf {
                    id: LeafId(42),
                    tabs: vec![TestTab::Spectrum],
                    active: 5,
                }),
                second: Box::new(DockNode::Leaf {
                    id: LeafId(12),
                    tabs: vec![TestTab::Inspector],
                    active: 0,
                }),
            }),
        },
        focused_leaf: Some(LeafId(999)),
        next_leaf_id: 0,
        floating: vec![
            FloatingGroup {
                id: LeafId(7),
                tabs: vec![],
                active: 0,
                pos: [10.0, 20.0],
                size: [200.0, 200.0],
                native: false,
            },
            FloatingGroup {
                id: LeafId(55),
                tabs: vec![TestTab::Console],
                active: 4,
                pos: [f32::NAN, f32::INFINITY],
                size: [40.0, f32::NEG_INFINITY],
                native: false,
            },
        ],
        ..DockWorkspace::default()
    };

    ws.sanitize();

    // Empty leaf pruned; outer split collapsed to inner vertical split with clamped fraction.
    match &ws.root {
        DockNode::Split {
            axis: SplitAxis::Vertical,
            fraction,
            first,
            ..
        } => {
            assert!((*fraction - MAX_SPLIT_FRACTION).abs() < 1e-6);
            assert!(matches!(first.as_ref(), DockNode::Leaf { active: 0, .. }));
        }
        other => panic!("expected sanitized Vertical split, got {other:?}"),
    }

    // Empty floating group pruned; remaining floating group clamped.
    assert_eq!(ws.floating.len(), 1);
    assert_eq!(ws.floating[0].id, LeafId(55));
    assert_eq!(ws.floating[0].active, 0);
    assert_eq!(ws.floating[0].pos, [0.0, 0.0]);
    assert!(ws.floating[0].size[0] >= 120.0);
    assert!(ws.floating[0].size[1] >= 120.0);

    // next_leaf_id strictly exceeds max existing LeafId (55).
    assert!(ws.next_leaf_id > 55);
    // focus repaired to an existing leaf.
    assert_eq!(ws.focused_leaf, Some(LeafId(42)));
}

#[test]
fn dock_workspace_serde_round_trip_and_fingerprint() {
    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Spectrogram]);
    let root_id = ws.first_leaf_id().expect("root");
    let _ = ws.split_leaf(root_id, DropZone::Right, 0.7, vec![TestTab::Inspector]);
    let fp1 = ws.fingerprint();

    let json = serde_json::to_string(&ws).expect("serialize");
    let round_tripped: DockWorkspace<TestTab> = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(ws, round_tripped);
    assert_eq!(fp1, round_tripped.fingerprint());

    // Mutating split fraction changes fingerprint.
    if let DockNode::Split { fraction, .. } = &mut ws.root {
        *fraction = 0.55;
    }
    assert_ne!(fp1, ws.fingerprint());
}

// -----------------------------------------------------------------------
// DockWorkspace unit tests
// -----------------------------------------------------------------------

#[test]
fn dock_workspace_split_focus_dedup_remove_and_prune() {
    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum]);
    let root_id = ws.first_leaf_id().expect("root leaf");

    // Split right with Inspector.
    let right_id = ws
        .split_leaf(root_id, DropZone::Right, 0.72, vec![TestTab::Inspector])
        .expect("split right");
    assert!(ws.is_panel_open(&TestTab::Spectrum));
    assert!(ws.is_panel_open(&TestTab::Inspector));
    assert_eq!(ws.focused_leaf, Some(right_id));
    assert_eq!(ws.focused_tab(), Some(&TestTab::Inspector));

    // focus_or_open deduplicates existing tab.
    assert!(!ws.focus_or_open(TestTab::Spectrum));
    assert_eq!(ws.iter_tabs().len(), 2);
    assert_eq!(ws.focused_leaf, Some(root_id));

    // focus_or_open_in_leaf opens new tab in specified leaf.
    assert!(ws.focus_or_open_in_leaf(TestTab::Console, Some(right_id)));
    assert_eq!(ws.iter_tabs().len(), 3);
    assert!(ws.is_panel_active(&TestTab::Console));
    assert_eq!(
        ws.find_first_leaf_with_any(&[TestTab::Console, TestTab::Log]),
        Some(right_id)
    );

    // Remove both tabs from right_id -> prunes empty leaf and collapses split back to root_id!
    assert!(ws.remove_tab(&TestTab::Console));
    assert!(ws.remove_tab(&TestTab::Inspector));
    assert!(!ws.is_panel_open(&TestTab::Inspector));
    assert!(matches!(ws.root, DockNode::Leaf { id, .. } if id == root_id));
    assert_eq!(ws.focused_leaf, Some(root_id));
}

// -----------------------------------------------------------------------
// Native OS floating windows (Stage 1 #2)
// -----------------------------------------------------------------------

#[test]
fn floating_group_native_default_serde_backcompat_and_fingerprint() {
    let mut ws = DockWorkspace::new_leaf(vec![TestTab::Spectrum, TestTab::Inspector]);
    let float_id = ws
        .tear_off_tab(TestTab::Inspector, [100.0, 80.0], [360.0, 240.0])
        .expect("tear off");
    assert!(
        !ws.floating[0].native,
        "torn-off group must default to in-app (native=false)"
    );

    // Also check float_group initializes native=false.
    let leaf = ws.first_leaf_id().expect("leaf");
    let float_id2 = ws
        .float_group(leaf, [40.0, 40.0], [320.0, 220.0])
        .expect("float_group");
    assert!(
        !ws.floating
            .iter()
            .find(|g| g.id == float_id2)
            .expect("float2")
            .native
    );

    let fp_in_app = ws.fingerprint();

    // Missing or unchanged id returns false.
    assert!(!ws.set_floating_native(LeafId(9999), true));
    assert!(!ws.set_floating_native(float_id, false));

    // Toggling native to true returns true and changes fingerprint.
    assert!(ws.set_floating_native(float_id, true));
    assert!(ws.floating[0].native);
    let fp_native = ws.fingerprint();
    assert_ne!(
        fp_in_app, fp_native,
        "fingerprint must change when FloatingGroup.native toggles"
    );

    // Toggling back returns true and restores original fingerprint.
    assert!(ws.set_floating_native(float_id, false));
    assert_eq!(ws.fingerprint(), fp_in_app);

    // Serde backwards-compatibility: legacy JSON without `"native"` field deserializes as `false`.
    let legacy_json = r#"{
        "root": "Empty",
        "focused_leaf": 1,
        "next_leaf_id": 2,
        "floating": [{
            "id": 1,
            "tabs": ["Spectrum"],
            "active": 0,
            "pos": [50.0, 60.0],
            "size": [320.0, 200.0]
        }]
    }"#;
    let parsed: DockWorkspace<TestTab> =
        serde_json::from_str(legacy_json).expect("legacy JSON without native field must parse");
    assert_eq!(parsed.floating.len(), 1);
    assert!(
        !parsed.floating[0].native,
        "omitted native field must default to false"
    );
}

#[test]
fn floating_group_sanitize_preserves_native_flag_while_clamping_geometry() {
    let mut ws = DockWorkspace {
        root: DockNode::Empty,
        focused_leaf: Some(LeafId(1)),
        next_leaf_id: 2,
        floating: vec![FloatingGroup {
            id: LeafId(1),
            tabs: vec![TestTab::Inspector],
            active: 5,
            pos: [f32::NAN, f32::INFINITY],
            size: [30.0, f32::NEG_INFINITY],
            native: true,
        }],
        ..DockWorkspace::default()
    };

    ws.sanitize();

    assert_eq!(ws.floating.len(), 1);
    assert!(
        ws.floating[0].native,
        "sanitize() must preserve FloatingGroup.native = true"
    );
    assert_eq!(ws.floating[0].active, 0);
    assert_eq!(ws.floating[0].pos, [0.0, 0.0]);
    assert_eq!(ws.floating[0].size, [120.0, 280.0]);
}
