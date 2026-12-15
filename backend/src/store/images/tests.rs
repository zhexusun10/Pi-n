use super::*;
use crate::model::{ImageAttachment, RecalledMessage, Snapshot};
use crate::store::Store;
use std::path::Path;

fn image(name: &str) -> ImageAttachment {
    ImageAttachment {
        r#type: "image".into(),
        mime_type: "image/png".into(),
        data: "ABCD".repeat(8192),
        name: Some(name.into()),
        original_path: Some(format!("/preview/{name}")),
    }
}

fn routed(name: &str) -> EventKind {
    EventKind::Routed {
        plan_type: "serial".into(),
        images: Some(vec![image(name)]),
    }
}

fn state(id: &str) -> Snapshot {
    Snapshot {
        run_id: id.into(),
        nodes: [("task".into(), Default::default())].into_iter().collect(),
        ..Default::default()
    }
}

fn count(store: &Store) -> usize {
    store
        .connection
        .query_row("SELECT COUNT(*) FROM event_images", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn events_and_checkpoints_share_bytes_without_changing_replay_or_image_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let mut store = Store::open(&path).unwrap();
    let mut live = state("a");
    store.append(&mut live, routed("first")).unwrap();
    let mut inline = image("small");
    inline.data = "piNImageBlob".into();
    store
        .append_batch(
            &mut live,
            vec![
                EventKind::NodeInputBound {
                    execution_id: "attempt".into(),
                    literal_slash: false,
                    instruction: "hello".into(),
                    images: Some(vec![image("second"), inline]),
                },
                EventKind::QueueWithdrawalRecorded {
                    request_id: "withdraw".into(),
                    node: None,
                    messages: vec![RecalledMessage {
                        text: "hello".into(),
                        images: Some(vec![image("third")]),
                    }],
                },
            ],
        )
        .unwrap();
    store.save_checkpoint(&live, true);
    assert_eq!(count(&store), 1);
    let bytes: usize = store.connection.query_row(
        "SELECT (SELECT sum(length(payload)) FROM events) + (SELECT length(payload) FROM checkpoints)",
        [], |row| row.get(0),
    ).unwrap();
    assert!(bytes < 4096, "image body leaked into projection: {bytes}");
    let raw: String = store
        .connection
        .query_row(
            "SELECT payload FROM events WHERE kind='queue_withdrawal_recorded'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(matches!(
        reduced_event(&raw).unwrap(),
        EventKind::QueueWithdrawalRecorded { .. }
    ));
    drop(store);

    let reader = Store::open_reader(&path).unwrap();
    let (_, metadata) = reader.read_checkpoint("a", false).unwrap();
    assert!(metadata.nodes["task"].instruction_images.as_ref().unwrap()[0].data.is_empty());
    let (_, checkpoint) = reader.load_valid_checkpoint("a").unwrap();
    assert_eq!(
        checkpoint.nodes["task"].instruction_images,
        Some(vec![image("first")])
    );
    let replay = reader.load_weighted("a").unwrap().unwrap();
    assert!(replay.bytes >= 3 * image("first").data.len());
    assert_eq!(
        serde_json::to_value(&live.events).unwrap(),
        serde_json::to_value(&replay.state.events).unwrap()
    );
    let store = Store::open_writer(&path).unwrap();
    store
        .connection
        .execute("DELETE FROM checkpoints", [])
        .unwrap();
    assert_eq!(
        serde_json::to_value(&live.events).unwrap(),
        serde_json::to_value(&reader.load("a").unwrap().events).unwrap()
    );
}

#[test]
fn image_writes_roll_back_and_corruption_never_borrows_another_runs_data() {
    let store = Store::open(Path::new(":memory:")).unwrap();
    let mut a = state("a");
    store.connection.execute_batch("CREATE TEMP TRIGGER fail BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
    assert!(store.append(&mut a, routed("first")).is_err());
    assert_eq!(count(&store), 0);
    assert!(a.events.is_empty());
    store.connection.execute_batch("DROP TRIGGER fail").unwrap();
    store.append(&mut a, routed("first")).unwrap();
    store.append(&mut state("b"), routed("other")).unwrap();
    assert_eq!(count(&store), 2);
    let revision = || store.run_history_revision("a").unwrap().unwrap();
    let before = revision();
    store
        .connection
        .execute("UPDATE event_images SET data='bad' WHERE run_id='a'", [])
        .unwrap();
    assert!(store.load("a").is_err());
    let changed = revision();
    assert!(changed != before, "cached replay must recheck modified image data");
    assert!(store.append(&mut a, routed("again")).is_err());
    assert_eq!(a.events.len(), 1);
    store
        .connection
        .execute("DELETE FROM event_images WHERE run_id='a'", [])
        .unwrap();
    assert!(store.load("a").is_err());
    let removed = revision();
    assert!(removed != changed, "a missing image must retire a cached projection");
    store.delete_run("b").unwrap();
    assert!(revision() == removed, "normal Run deletion must not evict unrelated histories");
    assert_eq!(count(&store), 0);
    store.append(&mut state("c"), routed("third")).unwrap();
    store.clear().unwrap();
    assert_eq!(count(&store), 0);
}

#[test]
fn opening_an_inline_database_does_not_rewrite_historical_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let store = Store::open(&path).unwrap();
    store
        .connection
        .execute_batch("DROP TABLE event_images")
        .unwrap();
    let original = serde_json::to_string(&routed("legacy")).unwrap();
    store
        .connection
        .execute(
            "INSERT INTO events(run_id,timestamp,payload,kind) VALUES('a',1,?1,'routed')",
            [&original],
        )
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(count(&store), 0);
    let mut live = store.load("a").unwrap();
    store.append(&mut live, routed("new")).unwrap();
    let replay = store.load("a").unwrap();
    assert_eq!(
        serde_json::to_string(&replay.events[0].kind).unwrap(),
        original
    );
    assert_eq!(
        serde_json::to_value(&live.events).unwrap(),
        serde_json::to_value(&replay.events).unwrap()
    );
}
