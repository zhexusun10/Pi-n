//! Transactional index of business events. Only the database owner installs it;
//! existing v1 databases need one covering-index scan, not a format migration.
use rusqlite::Connection;

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    // Called inside schema admission's BEGIN IMMEDIATE. A failed backfill cannot
    // leave an apparently installed but partially populated projection.
    let installed: bool = db.query_row(
        "SELECT count(*)=9 FROM sqlite_master WHERE name IN
         ('run_heads','run_head_epoch','head_append','head_backfill','head_delete','head_repair','head_rekey','head_hide','head_unhide')",
        [], |row| row.get(0),
    )?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_head_epoch (
            id INTEGER PRIMARY KEY CHECK(id=1), epoch INTEGER NOT NULL, repairs INTEGER NOT NULL
         );",
    )?;
    let has_repairs: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('run_head_epoch') WHERE name='repairs')",
        [], |row| row.get(0),
    )?;
    if !has_repairs {
        db.execute_batch("ALTER TABLE run_head_epoch ADD COLUMN repairs INTEGER NOT NULL DEFAULT 0;")?;
    }
    if !installed || !has_repairs {
        // Earlier triggers only advanced the epoch. A checkpoint and workspace
        // metadata can still have the right sequence but contain the old state.
        db.execute_batch(
            "DROP TRIGGER IF EXISTS head_repair;
             DROP TRIGGER IF EXISTS head_delete;",
        )?;
    }
    let seeded = db.execute("INSERT OR IGNORE INTO run_head_epoch(id,epoch,repairs) VALUES(1,0,0)", [])?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_heads (
            run_id TEXT PRIMARY KEY, first_sequence INTEGER NOT NULL,
            last_sequence INTEGER NOT NULL, event_count INTEGER NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS heads_first ON run_heads(first_sequence);
         CREATE INDEX IF NOT EXISTS heads_last ON run_heads(last_sequence);
         CREATE TRIGGER IF NOT EXISTS head_append AFTER INSERT ON events BEGIN
            INSERT INTO run_heads VALUES(NEW.run_id,NEW.sequence,NEW.sequence,1)
            ON CONFLICT(run_id) DO UPDATE SET
                first_sequence=MIN(first_sequence,NEW.sequence),
                last_sequence=MAX(last_sequence,NEW.sequence),event_count=event_count+1;
         END;
         CREATE TRIGGER IF NOT EXISTS head_backfill AFTER INSERT ON events
         WHEN NEW.sequence < (SELECT MAX(sequence) FROM events) BEGIN
            DELETE FROM checkpoints WHERE run_id=NEW.run_id AND sequence>=NEW.sequence;
            DELETE FROM run_metadata WHERE run_id=NEW.run_id;
            UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;
         END;
         CREATE TRIGGER IF NOT EXISTS head_hide AFTER INSERT ON deleted_runs BEGIN
            UPDATE run_head_epoch SET epoch=epoch+1;
         END;
         CREATE TRIGGER IF NOT EXISTS head_unhide AFTER DELETE ON deleted_runs BEGIN
            UPDATE run_head_epoch SET epoch=epoch+1;
         END;
         CREATE TRIGGER IF NOT EXISTS head_delete AFTER DELETE ON events
         WHEN EXISTS (SELECT 1 FROM run_heads WHERE run_id=OLD.run_id) BEGIN
            DELETE FROM checkpoints WHERE run_id=OLD.run_id AND sequence>=OLD.sequence;
            DELETE FROM run_metadata WHERE run_id=OLD.run_id;
            DELETE FROM run_heads WHERE run_id=OLD.run_id AND event_count=1;
            UPDATE run_heads SET event_count=event_count-1,
                first_sequence=(SELECT MIN(sequence) FROM events WHERE run_id=OLD.run_id),
                last_sequence=(SELECT MAX(sequence) FROM events WHERE run_id=OLD.run_id)
            WHERE run_id=OLD.run_id;
            UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;
         END;
         CREATE TRIGGER IF NOT EXISTS head_rekey AFTER UPDATE OF run_id,sequence ON events BEGIN
            DELETE FROM run_heads WHERE run_id IN (OLD.run_id,NEW.run_id);
            INSERT INTO run_heads SELECT run_id,MIN(sequence),MAX(sequence),COUNT(*)
                FROM events WHERE run_id IN (OLD.run_id,NEW.run_id) GROUP BY run_id;
         END;
         -- Image bodies are part of history even though an in-place repair
         -- leaves every event sequence untouched. Normal Run deletion drops
         -- the head first and must not invalidate unrelated cached histories.
         CREATE TRIGGER IF NOT EXISTS image_repair AFTER UPDATE ON event_images BEGIN
            UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;
         END;
         CREATE TRIGGER IF NOT EXISTS image_delete AFTER DELETE ON event_images
         WHEN EXISTS (SELECT 1 FROM run_heads WHERE run_id=OLD.run_id) BEGIN
            UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;
         END;
         -- A repaired transcript may have exactly the old byte length. Normal
         -- writers only extend a short UTF-8 tail or insert a fresh block;
         -- neither operation should invalidate unrelated Run projections.
         CREATE TRIGGER IF NOT EXISTS log_repair AFTER UPDATE ON execution_logs
         WHEN NEW.run_id != OLD.run_id OR NEW.execution_id != OLD.execution_id
           OR NEW.offset != OLD.offset OR NEW.bytes <= OLD.bytes
           OR substr(CAST(NEW.text AS BLOB),1,OLD.bytes) != CAST(OLD.text AS BLOB) BEGIN
            UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;
         END;
         CREATE TRIGGER IF NOT EXISTS log_delete AFTER DELETE ON execution_logs
         WHEN EXISTS (SELECT 1 FROM run_heads WHERE run_id=OLD.run_id) BEGIN
            UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;
         END;
         CREATE TRIGGER IF NOT EXISTS head_repair AFTER UPDATE ON events BEGIN
            DELETE FROM checkpoints WHERE (run_id=OLD.run_id AND sequence>=OLD.sequence)
                                       OR (run_id=NEW.run_id AND sequence>=NEW.sequence);
            DELETE FROM run_metadata WHERE run_id IN (OLD.run_id,NEW.run_id);
            UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;
         END;",
    )?;
    // A present but emptied projection must not hide history from cleanup.
    // Both maxima are indexed seeks, not a full audit on each startup.
    let rebuild = !installed || !has_repairs || seeded != 0 || db.query_row(
        "SELECT (SELECT MAX(sequence) FROM events) IS NOT (SELECT MAX(last_sequence) FROM run_heads)",
        [], |row| row.get::<_, bool>(0),
    )?;
    if rebuild {
        db.execute_batch(
            "DELETE FROM run_heads;
             INSERT INTO run_heads SELECT run_id,MIN(sequence),MAX(sequence),COUNT(*) FROM events GROUP BY run_id;
             UPDATE run_head_epoch SET epoch=epoch+1, repairs=repairs+1;",
        )?;
    }
    Ok(())
}

/// Ordinary appends advance SQLite's AUTOINCREMENT sequence. Deletions,
/// visibility changes and repairs also invalidate incremental readers even if
/// they didn't touch the newest Run. Log appends and accounting writes affect neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HeadStamp {
    pub sequence: i64,
    pub epoch: i64,
    // In-place maintenance may preserve both sequence and event count.
    pub repairs: i64,
}

pub(crate) fn head_stamp(db: &Connection) -> Result<HeadStamp, String> {
    db.prepare_cached(
        "SELECT (SELECT COALESCE(MAX(last_sequence),0) FROM run_heads), epoch, repairs FROM run_head_epoch WHERE id=1",
    ).and_then(|mut query| query.query_row([], |row| Ok(HeadStamp {
        sequence: row.get(0)?, epoch: row.get(1)?, repairs: row.get(2)?,
    }))).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::super::Store;

    #[test]
    fn run_heads_upgrade_early_epoch_and_rebuild_missing_projection() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("events.sqlite");
        let initial = Store::open(&path).unwrap();
        initial.connection.execute_batch(
            "INSERT INTO events(run_id,timestamp,payload,kind) VALUES('a',1,'{}','paused');
             DROP TRIGGER head_repair; DROP TRIGGER head_delete; DROP TRIGGER head_rekey;
             DROP TABLE run_head_epoch;
             CREATE TABLE run_head_epoch(id INTEGER PRIMARY KEY, epoch INTEGER NOT NULL);
             INSERT INTO run_head_epoch VALUES(1,12);
             CREATE TRIGGER head_repair AFTER UPDATE ON events BEGIN
                 UPDATE run_head_epoch SET epoch=epoch+1;
             END;"
        ).unwrap();
        drop(initial);
        let upgraded = Store::open(&path).unwrap();
        let stamp = upgraded.head_stamp().unwrap();
        upgraded.connection.execute("UPDATE events SET timestamp=2", []).unwrap();
        assert!(upgraded.head_stamp().unwrap().repairs > stamp.repairs);
        upgraded.connection.execute("DELETE FROM run_heads", []).unwrap();
        drop(upgraded);
        let recovered = Store::open(&path).unwrap();
        assert_eq!(recovered.runs().unwrap(), ["a"]);
        let stamp = recovered.head_stamp().unwrap();
        drop(recovered);
        assert_eq!(Store::open(&path).unwrap().head_stamp().unwrap(), stamp);
    }

    #[test]
    fn log_repairs_retire_readers_but_utf8_tail_growth_and_run_deletion_do_not() {
        let store = Store::open(std::path::Path::new(":memory:")).unwrap();
        let db = &store.connection;
        db.execute_batch("INSERT INTO events(run_id,timestamp,payload,kind) VALUES('r',1,'{}','paused');").unwrap();
        let initial = store.head_stamp().unwrap();
        super::super::logs::append_chunks(db, "r", "e", 0, "你").unwrap();
        super::super::logs::append_chunks(db, "r", "e", 3, "好").unwrap();
        assert_eq!(store.head_stamp().unwrap(), initial);
        db.execute("UPDATE execution_logs SET text='世界'", []).unwrap();
        assert_eq!(store.head_stamp().unwrap().repairs, initial.repairs + 1);
        db.execute("DELETE FROM execution_logs", []).unwrap();
        assert_eq!(store.head_stamp().unwrap().repairs, initial.repairs + 2);
        super::super::logs::append_chunks(db, "r", "e", 0, "again").unwrap();
        store.delete_run("r").unwrap();
        assert_eq!(store.head_stamp().unwrap().repairs, initial.repairs + 2);
    }

    #[test]
    fn run_heads_backfill_and_track_commits_repairs_rollback_and_clear() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("events.sqlite");
        let initial = Store::open(&path).unwrap();
        initial
            .connection
            .execute_batch(
                "DROP TRIGGER head_append; DROP TABLE run_heads;
             INSERT INTO events(run_id,timestamp,payload,kind) VALUES
             ('a',1,'{}','paused'),('b',2,'{}','paused'),('a',3,'{}','paused');",
            )
            .unwrap();
        drop(initial);
        let store = Store::open(&path).unwrap();
        let db = &store.connection;
        let check = || {
            let mismatches: usize = db.query_row(
                "WITH actual AS (SELECT run_id, MIN(sequence), MAX(sequence), COUNT(*) FROM events GROUP BY run_id)
                 SELECT (SELECT COUNT(*) FROM (SELECT * FROM actual EXCEPT SELECT * FROM run_heads)) +
                        (SELECT COUNT(*) FROM (SELECT * FROM run_heads EXCEPT SELECT * FROM actual))",
                [], |row| row.get(0),
            ).unwrap();
            assert_eq!(mismatches, 0);
        };
        check();
        assert_eq!(store.runs().unwrap(), ["a", "b"]);
        let before = store.head_stamp().unwrap();
        db.execute_batch(
            "BEGIN; INSERT INTO events(run_id,timestamp,payload,kind) VALUES('c',4,'{}','paused');
                          DELETE FROM events WHERE sequence=1; ROLLBACK;",
        )
        .unwrap();
        check();
        assert_eq!(store.head_stamp().unwrap(), before);
        db.execute_batch("DELETE FROM events WHERE sequence=1;")
            .unwrap();
        check();
        assert_ne!(store.head_stamp().unwrap(), before);
        db.execute_batch("UPDATE events SET run_id='a' WHERE run_id='b';")
            .unwrap();
        check();
        store.clear().unwrap();
        check();
        assert!(store.runs().unwrap().is_empty());
    }
}
