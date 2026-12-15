//! Offline timing probes. Assert work and results, not machine-dependent times.
use super::{tests::replays, *};
use crate::{
    cleanup::shadow_retention_for_repository as collect,
    model::{EventKind, PlanningSummary, Snapshot},
    runtime::Runtime,
};
use std::{sync::Barrier, time::Instant};

fn report(name: &str, mut times: Vec<u128>) {
    times.sort_unstable();
    let n = times.len();
    println!(
        "{name} samples={n} median_us={} p95_us={}",
        (times[n / 2 - 1] + times[n / 2]) / 2,
        times[(n * 95).div_ceil(100) - 1]
    );
}

#[test]
#[ignore = "local long-conversation, large-catalog and concurrent Run timing probe"]
fn retention_scaling_baseline() {
    const TURNS: usize = 1024;
    const HISTORIES: usize = 4096;
    const WORKERS: usize = 4;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime::open_lazy(dir.path()).unwrap();
    let mut writer = runtime.app.writer().unwrap();
    let reader = runtime.app.retention_reader().unwrap();
    let mut long = Snapshot {
        run_id: "long".into(),
        ..Default::default()
    };
    let turns = (0..TURNS)
        .map(|i| {
            let planning_id = format!("turn-{i}");
            EventKind::GraphRevised {
                graph: None,
                planning: PlanningSummary {
                    planning_id: planning_id.clone(),
                    goal: Some(format!("follow-up {i}")),
                    ..Default::default()
                },
                planning_id,
                invalidated: vec![],
                source_head: Some(format!("{i:040x}")),
            }
        })
        .collect();
    writer.append_batch(&mut long, turns).unwrap();
    let mut full = Vec::new();
    let mut reduced = Vec::new();
    for round in 0..=20 {
        let start = Instant::now();
        let snapshot = reader.load("long").unwrap();
        let full_us = start.elapsed().as_micros();
        assert_eq!(snapshot.events.len(), TURNS);
        let start = Instant::now();
        let evidence = RetentionIndex::default()
            .collect(&reader, "", None)
            .unwrap();
        let reduced_us = start.elapsed().as_micros();
        let expected = RunRetention::from_snapshot(&snapshot, Default::default());
        assert_eq!(evidence, (expected.protected, expected.retained_views));
        assert_eq!(evidence.0.len(), TURNS);
        if round > 0 {
            full.push(full_us);
            reduced.push(reduced_us);
        }
    }
    report("long_full_replay", full);
    report("long_retention_scan", reduced);

    // Use real writes and triggers, but exclude history construction from timings.
    for i in 0..HISTORIES {
        let mut state = Snapshot {
            run_id: format!("run-{i}"),
            ..Default::default()
        };
        writer
            .append(
                &mut state,
                EventKind::Approved {
                    base: format!("base-{i}"),
                },
            )
            .unwrap();
    }
    let before = replays();
    let start = Instant::now();
    let initial = collect(&reader, "", None).unwrap();
    println!(
        "catalog_cold runs={} elapsed_us={}",
        HISTORIES + 1,
        start.elapsed().as_micros()
    );
    assert_eq!(initial.0.len(), TURNS + HISTORIES);
    assert_eq!(replays() - before, HISTORIES + 1);
    let mut warm = Vec::new();
    let mut incremental = Vec::new();
    let mut changing = writer.load("run-0").unwrap();
    for i in 0..20 {
        let before = replays();
        let start = Instant::now();
        let unchanged = collect(&reader, "", None).unwrap();
        warm.push(start.elapsed().as_micros());
        assert_eq!(replays(), before);
        assert_eq!(unchanged.0.len(), initial.0.len() + i);
        writer
            .append(
                &mut changing,
                EventKind::SourceSnapshotted {
                    head: format!("delta-{i}"),
                },
            )
            .unwrap();
        let start = Instant::now();
        let changed = collect(&reader, "", None).unwrap();
        incremental.push(start.elapsed().as_micros());
        assert_eq!(replays() - before, 1);
        assert!(changed.1.contains(&format!("delta-{i}")));
    }
    report("catalog_unchanged", warm);
    report("catalog_one_changed", incremental);

    // Independent Run writers share the production SQLite writer gate. Start
    // together; do not include thread creation or connection setup in samples.
    let gate = Barrier::new(WORKERS);
    let samples = std::thread::scope(|scope| {
        let workers: Vec<_> = (1..=WORKERS)
            .map(|id| {
                let writer = runtime.app.writer().unwrap();
                let mut state = writer.load(&format!("run-{id}")).unwrap();
                let gate = &gate;
                scope.spawn(move || {
                    let mut times = Vec::new();
                    gate.wait();
                    for i in 0..=20 {
                        let event = EventKind::SourceSnapshotted {
                            head: format!("writer-{id}-{i}"),
                        };
                        let start = Instant::now();
                        writer.append(&mut state, event).unwrap();
                        let loaded = writer.load(&state.run_id).unwrap();
                        let elapsed = start.elapsed().as_micros();
                        assert_eq!(loaded.events.len(), state.events.len());
                        if i > 0 {
                            times.push(elapsed);
                        }
                    }
                    times
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    });
    report("four_runs_append_and_read", samples);
    let before = replays();
    let updated = collect(&reader, "", None).unwrap();
    assert_eq!(replays() - before, WORKERS);
    assert_eq!(
        updated,
        RetentionIndex::default()
            .collect(&reader, "", None)
            .unwrap()
    );
}
