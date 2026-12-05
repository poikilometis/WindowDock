use std::{hint::black_box, time::Instant};

use windowdock_layout::{
    LayoutMetrics, LayoutMode, LayoutSettings, MAX_CAPACITY, Size, SplitArea, plan_custom,
    plan_workspace,
};

#[test]
#[ignore = "manual benchmark of representative workspaces"]
fn profile_workspace_layout() {
    const METRICS: [LayoutMetrics; 3] = [
        LayoutMetrics::new(Size::new(1920, 1080), Size::new(220, 120), 8),
        LayoutMetrics::new(Size::new(1100, 720), Size::new(220, 120), 8),
        LayoutMetrics::new(Size::new(1440, 900), Size::new(220, 120), 8),
    ];
    for panel_count in [8, 20, MAX_CAPACITY] {
        let slots = (0..panel_count).collect::<Vec<_>>();
        let panels = slots
            .iter()
            .map(|slot| format!("panel-{slot}"))
            .collect::<Vec<_>>();
        let split = SplitArea::from_panels(&panels).unwrap();
        let grid = LayoutSettings::default();
        let adaptive = LayoutSettings {
            mode: LayoutMode::Adaptive,
            ..LayoutSettings::default()
        };
        let plan = |metrics, settings| {
            plan_workspace(
                metrics,
                settings,
                black_box(slots.as_slice()),
                panel_count,
                Some(0),
                Some(panel_count - 1),
                None,
            )
        };
        for metrics in METRICS {
            assert_eq!(plan(metrics, &grid).tiles.len(), panel_count);
            assert_eq!(
                plan_custom(&split, metrics).unwrap().tiles.len(),
                panel_count
            );
        }
        profile("grid", panel_count, &METRICS, |metrics| {
            black_box(plan(metrics, &grid));
        });
        profile("adaptive", panel_count, &METRICS, |metrics| {
            black_box(plan(metrics, &adaptive));
        });
        profile("custom_split", panel_count, &METRICS, |metrics| {
            black_box(plan_custom(black_box(&split), metrics));
        });
    }
}

fn profile(
    layout: &str,
    panel_count: usize,
    sizes: &[LayoutMetrics; 3],
    mut plan: impl FnMut(LayoutMetrics),
) {
    const BATCHES: usize = 96;
    const REPEATS: usize = 128;
    for &metrics in sizes {
        plan(black_box(metrics));
    }
    let mut samples = [0; BATCHES];
    for sample in &mut samples {
        let started = Instant::now();
        for _ in 0..REPEATS {
            for &metrics in sizes {
                plan(black_box(metrics));
            }
        }
        *sample = started.elapsed().as_nanos() as u64 / (REPEATS * sizes.len()) as u64;
    }
    samples.sort_unstable();
    println!(
        "{}",
        serde_json::json!({
            "benchmark": "workspace_layout",
            "layout": layout,
            "panels": panel_count,
            "batches": BATCHES,
            "plans_per_batch": REPEATS * sizes.len(),
            "p50_ns_per_plan": samples[(BATCHES * 50).div_ceil(100) - 1],
            "p95_ns_per_plan": samples[(BATCHES * 95).div_ceil(100) - 1],
        })
    );
}
