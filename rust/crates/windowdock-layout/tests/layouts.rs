use serde_json::json;
use windowdock_layout::{
    DividerTarget, LayoutMetrics, LayoutMode, LayoutSettings, MAX_AREAS, MAX_CAPACITY, Rect, Size,
    SplitArea, SplitPath, choose_layout_slot, free_layout_slots, plan_custom, plan_grid,
    plan_workspace, project_to_work_area,
};

fn settings(mode: LayoutMode, columns: usize) -> LayoutSettings {
    LayoutSettings {
        mode,
        columns,
        ..LayoutSettings::default()
    }
}

fn metrics(width: i32, height: i32) -> LayoutMetrics {
    LayoutMetrics::new(Size::new(width, height), Size::new(320, 220), 4)
}

#[test]
fn preset_geometry_preserves_original_test_matrix() {
    let mut cases = 0;
    for (width, height) in [
        (300, 200),
        (880, 600),
        (1366, 768),
        (1920, 1080),
        (3840, 2160),
    ] {
        for mode in [LayoutMode::Grid, LayoutMode::Master, LayoutMode::Dual] {
            for count in 0..=MAX_CAPACITY {
                for columns in 0..=6 {
                    let inputs =
                        LayoutMetrics::new(Size::new(width, height), Size::new(440, 280), 4);
                    let plan = plan_grid(count, inputs, &settings(mode, columns));
                    assert_eq!(plan.tiles.len(), count);
                    assert!(plan.extent.width <= width);
                    for (index, &tile) in plan.tiles.iter().enumerate() {
                        assert!(tile.width > 0 && tile.height >= 280);
                        assert!(tile.x >= 0 && tile.right() <= width);
                        assert!(tile.y >= 0 && tile.bottom() <= plan.extent.height);
                        assert!(
                            plan.tiles[..index]
                                .iter()
                                .all(|&other| tile.intersection(other).is_none())
                        );
                    }
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 2730);
}

#[test]
fn presets_match_the_published_geometry_at_default_and_resized_proportions() {
    // Checksums of the same extents and bounds, in order, from the 0.3.0 .NET build.
    for (weighted, expected) in [
        (false, 0xa80b_4618_ea87_8a14_u64),
        (true, 0xbc24_f9d8_e90b_d2d1),
    ] {
        let mut checksum = 14_695_981_039_346_656_037_u64;
        let mut add = |value: i32| {
            checksum = (checksum ^ u64::from(value as u32)).wrapping_mul(1_099_511_628_211)
        };
        for (width, height) in [
            (300, 200),
            (880, 600),
            (1366, 768),
            (1920, 1080),
            (3840, 2160),
        ] {
            let inputs = LayoutMetrics::new(Size::new(width, height), Size::new(440, 280), 4);
            for mode in [LayoutMode::Grid, LayoutMode::Master, LayoutMode::Dual] {
                for count in 0..=MAX_CAPACITY {
                    for columns in 0..=6 {
                        let mut config = settings(mode, columns);
                        if weighted {
                            config.column_weights = vec![2.0, 5.0, 3.0];
                            config.row_weights = vec![4.0, 1.0, 4.0];
                            config.master_ratio = 0.72;
                            config.primary_ratio = 0.41;
                            config.dual_ratio = 0.32;
                        }
                        let plan = plan_grid(count, inputs, &config);
                        add(plan.extent.width);
                        add(plan.extent.height);
                        for tile in plan.tiles {
                            add(tile.x);
                            add(tile.y);
                            add(tile.width);
                            add(tile.height);
                        }
                    }
                }
            }
        }
        assert_eq!(checksum, expected, "weighted presets: {weighted}");
    }
}

#[test]
fn weighted_presets_and_resize_keep_the_other_axes() {
    let mut config = settings(LayoutMode::Grid, 2);
    config.column_weights = vec![1.0, 2.0];
    let initial = plan_grid(3, metrics(1000, 800), &config);
    assert_eq!(
        &initial.tiles,
        &[
            Rect::new(4, 4, 329, 394),
            Rect::new(337, 4, 659, 394),
            Rect::new(4, 402, 329, 394)
        ]
    );
    let divider = initial
        .dividers
        .iter()
        .find(|divider| divider.vertical)
        .unwrap();
    assert!(config.resize(divider, 15));
    let after_drag = plan_grid(3, metrics(1000, 800), &config);
    assert_eq!(after_drag.extent, initial.extent);
    assert_eq!(after_drag.tiles[0], Rect::new(4, 4, 344, 394));
    assert_eq!(after_drag.tiles[1], Rect::new(352, 4, 644, 394));
    assert!(config.resize(divider, i32::MIN));
    assert_eq!(
        plan_grid(3, metrics(1000, 800), &config).tiles[0].width,
        320
    );

    let inputs = LayoutMetrics::new(Size::new(1920, 1080), Size::new(440, 280), 4);
    let master = plan_grid(8, inputs, &settings(LayoutMode::Master, 0));
    assert_eq!(master.tiles[0], Rect::new(4, 4, 1144, 1072));
    assert_eq!(master.tiles[7], Rect::new(1152, 1708, 764, 280));
    assert_eq!(master.extent, Size::new(1920, 1992));
    let dual = plan_grid(3, inputs, &settings(LayoutMode::Dual, 0));
    assert_eq!(
        &dual.tiles,
        &[
            Rect::new(4, 4, 954, 619),
            Rect::new(962, 4, 954, 619),
            Rect::new(4, 627, 1912, 449)
        ]
    );
    assert_eq!(dual.extent, Size::new(1920, 1080));
}

#[test]
fn adaptive_stack_and_zoom_respect_slots_and_pin_minima() {
    let config = settings(LayoutMode::Adaptive, 2);
    let live = [0, 2, 4];
    let grid = plan_workspace(
        metrics(1000, 900),
        &config,
        &live,
        6,
        Some(4),
        Some(2),
        None,
    );
    assert!(!grid.stacked);
    assert_eq!(
        grid.tiles.iter().map(|tile| tile.slot).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5]
    );

    let horizontal = plan_workspace(metrics(870, 360), &config, &live, 6, Some(4), Some(2), None);
    assert!(horizontal.stacked);
    assert!(horizontal.dividers.is_empty());
    assert_eq!(
        (horizontal.tiles[0].slot, horizontal.tiles[0].bounds),
        (2, Rect::new(4, 4, 429, 352))
    );
    assert_eq!(
        (horizontal.tiles[1].slot, horizontal.tiles[1].bounds),
        (4, Rect::new(437, 4, 429, 352))
    );

    let vertical = plan_workspace(metrics(450, 600), &config, &live, 6, Some(4), Some(2), None);
    assert!(vertical.stacked);
    assert_eq!(vertical.tiles[0].bounds, Rect::new(4, 4, 442, 294));
    assert_eq!(vertical.tiles[1].bounds, Rect::new(4, 302, 442, 294));

    let narrow = plan_workspace(metrics(450, 430), &config, &live, 6, Some(4), Some(2), None);
    assert_eq!(narrow.tiles.len(), 1);
    assert_eq!(narrow.tiles[0].slot, 4);
    let zoom = plan_workspace(
        metrics(870, 360),
        &config,
        &live,
        6,
        Some(4),
        Some(2),
        Some(0),
    );
    assert!(!zoom.stacked);
    assert_eq!(zoom.tiles.len(), 1);
    assert_eq!(zoom.tiles[0].slot, 0);
    assert_eq!(zoom.tiles[0].bounds, Rect::new(4, 4, 862, 352));
}

#[test]
fn capture_fills_first_unreserved_gap_and_keeps_saved_slots() {
    assert_eq!(choose_layout_slot(&[0, 2, 5], &[1, 4], None), Some(3));
    assert_eq!(choose_layout_slot(&[0, 2, 5], &[1, 4], Some(4)), Some(4));
    assert_eq!(choose_layout_slot(&[0, 2, 5], &[1, 4], Some(5)), Some(3));
    assert_eq!(
        choose_layout_slot(&[0, 2, 5], &[1, 4], Some(usize::MAX)),
        Some(3)
    );
    assert_eq!(
        free_layout_slots(&[0, 2, 5, 0, usize::MAX])
            .take(4)
            .collect::<Vec<_>>(),
        [1, 3, 4, 6]
    );
    let all: Vec<_> = (0..MAX_CAPACITY).collect();
    assert_eq!(choose_layout_slot(&all, &[], None), None);
    assert_eq!(
        choose_layout_slot(&all[..MAX_CAPACITY - 1], &all, None),
        Some(MAX_CAPACITY - 1)
    );
}

#[test]
fn custom_layout_edits_round_trip_existing_profile_fields() {
    let source = json!({
        "Ratio": 0.62, "SideBySide": true,
        "First": { "PanelId": "エージェント" },
        "Second": { "PanelId": "pending" }
    });
    let mut layout: SplitArea = serde_json::from_value(source).unwrap();
    assert!(layout.normalize());
    let first = SplitPath::ROOT.child(false).unwrap();
    let second = SplitPath::ROOT.child(true).unwrap();
    assert_eq!(
        layout.area(first).unwrap().panel_id.as_deref(),
        Some("エージェント")
    );
    assert!(layout.split(first, false));
    let nested_first = first.child(false).unwrap();
    let nested_second = first.child(true).unwrap();
    assert!(layout.reconcile(&["エージェント".into(), "new".into()], &["pending".into()]));
    assert_eq!(
        layout.area(nested_second).unwrap().panel_id.as_deref(),
        Some("new")
    );
    assert_eq!(
        layout.area(second).unwrap().panel_id.as_deref(),
        Some("pending")
    );

    let divider = {
        let plan = plan_custom(&layout, metrics(800, 400)).unwrap();
        assert_eq!(plan.extent, Size::new(800, 452));
        assert_eq!(plan.dividers.len(), 2);
        assert_eq!(
            plan.tiles
                .iter()
                .map(|tile| tile.panel_id)
                .collect::<Vec<_>>(),
            [Some("エージェント"), Some("new"), Some("pending")]
        );
        assert!(
            plan.tiles
                .iter()
                .all(|tile| tile.bounds.width >= 320 && tile.bounds.height >= 220)
        );
        assert_eq!(
            plan.dividers[0].target,
            DividerTarget::Split(SplitPath::ROOT)
        );
        plan.dividers[0].clone()
    };
    assert!(layout.resize(&divider, -300));
    let resized = plan_custom(&layout, metrics(800, 400)).unwrap();
    assert_eq!(resized.tiles[0].bounds.width, 320);
    assert!(layout.swap(nested_first, nested_second));
    assert!(layout.reconcile(&["エージェント".into()], &["pending".into()]));
    assert!(layout.remove_empty(nested_first));
    assert_eq!(
        layout.area(first).unwrap().panel_id.as_deref(),
        Some("エージェント")
    );
    let written = serde_json::to_value(&layout).unwrap();
    assert_eq!(written["First"]["PanelId"], "エージェント");
    assert_eq!(written["Second"]["PanelId"], "pending");
    assert_eq!(
        serde_json::from_value::<SplitArea>(written).unwrap(),
        layout
    );
    assert_eq!(
        serde_json::from_value::<LayoutMode>(json!("adaptive")).unwrap(),
        LayoutMode::Adaptive
    );
    assert_eq!(
        serde_json::from_value::<LayoutMode>(json!("unknown")).unwrap(),
        LayoutMode::Grid
    );
}

#[test]
fn custom_layout_rejects_malformed_trees_and_reuses_pending_areas_at_limit() {
    let mut broken = SplitArea {
        first: Some(Box::default()),
        ..SplitArea::default()
    };
    assert!(!broken.normalize());
    assert!(plan_custom(&broken, metrics(900, 600)).is_none());
    assert!(SplitArea::from_panels(&["duplicate".into(), "duplicate".into()]).is_none());
    assert!(SplitArea::from_panels(&["🙂".repeat(65)]).is_none());
    let pending: Vec<_> = (0..MAX_AREAS).map(|id| format!("pending-{id}")).collect();
    let mut layout = SplitArea::from_panels(&pending).unwrap();
    let first = layout.leaves().next().unwrap().0;
    assert!(!layout.split(first, false));
    assert!(!layout.assign(first, "collision".into()));
    assert!(layout.reconcile(&["active".into()], &pending));
    assert_eq!(layout.leaves().count(), MAX_AREAS);
    assert_eq!(
        layout.area(first).unwrap().panel_id.as_deref(),
        Some("active")
    );
    assert!(layout.normalize());
}

#[test]
fn extreme_weights_and_small_viewports_keep_positive_tiles() {
    let inputs = LayoutMetrics::new(Size::new(7, 37), Size::new(1, 1), 4);
    let plan = plan_grid(4, inputs, &settings(LayoutMode::Grid, 6));
    assert!(
        plan.tiles
            .iter()
            .all(|tile| tile.width > 0 && tile.right() <= plan.extent.width)
    );
    let config = LayoutSettings {
        column_weights: vec![f64::MAX, f64::MAX, f64::MIN_POSITIVE],
        ..settings(LayoutMode::Grid, 3)
    };
    let plan = plan_grid(3, metrics(1400, 600), &config);
    assert_eq!(plan.tiles[2].right() + 4, 1400);
    assert!(plan.tiles.iter().all(|tile| tile.width >= 320));
}

#[test]
fn linked_window_projection_uses_monitor_origin_and_fits_scrollable_layouts() {
    let screen = Rect::new(-1600, 200, 1600, 900);
    let tile = Rect::new(800, 1080, 700, 600);
    let projected = project_to_work_area(tile, Size::new(1600, 1800), screen).unwrap();
    assert_eq!(projected, Rect::new(-800, 740, 700, 300));
    assert_eq!(screen.intersection(projected), Some(projected));
}
