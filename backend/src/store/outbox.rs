//! Durable observers prepare opaque messages before taking the write lock. A
//! message is keyed by its source row, never by a separately allocated cursor.
use super::*;

pub(crate) trait Producer: Send {
    fn prepare(&self, state: &Snapshot, kinds: &[EventKind]) -> Result<Vec<Message>, String>;
    fn committed(&self, topic: &str);
}

pub(crate) struct Message {
    pub index: usize,
    pub topic: &'static str,
    pub payload: String,
    /// Coalesce provisional evidence, but never supersede a sealed delivery.
    pub replace_pending: bool,
}

impl Message {
    pub(super) fn insert(
        &self,
        tx: &rusqlite::Transaction<'_>,
        run: &str,
        seq: i64,
    ) -> Result<(), String> {
        if self.replace_pending {
            tx.execute(
                "DELETE FROM event_outbox WHERE run_id=?1 AND topic=?2 AND seal IS NULL",
                params![run, self.topic],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.execute(
            "INSERT INTO event_outbox(run_id,topic,sequence,payload) VALUES(?1,?2,?3,?4)",
            params![run, self.topic, seq, self.payload],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub(crate) struct Delivery {
    topic: String,
    pub run: String,
    pub sequence: i64,
    pub payload: String,
    pub seal: String,
}

impl Store {
    /// The watcher uses its own connection, never a Run's projection lock.
    pub(crate) fn open_outbox(path: &Path) -> Result<Self, String> {
        Self::open_existing(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
    }

    pub(crate) fn unsealed(&self, topic: &str) -> Result<Vec<(String, i64)>, String> {
        let mut q = self.connection.prepare(
            "SELECT run_id,sequence FROM event_outbox WHERE topic=?1 AND seal IS NULL ORDER BY sequence"
        ).map_err(|e| e.to_string())?;
        let rows = q
            .query_map([topic], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    pub(crate) fn provisional(
        &self,
        run: &str,
        topic: &str,
    ) -> Result<Option<(i64, String)>, String> {
        self.connection.query_row(
            "SELECT sequence,payload FROM event_outbox WHERE run_id=?1 AND topic=?2 AND seal IS NULL ORDER BY sequence DESC LIMIT 1",
            params![run, topic], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional().map_err(|e| e.to_string())
    }

    /// Resolve only the candidate we inspected. Non-terminal observations are
    /// discarded without consuming input context or touching sealed turns.
    pub(crate) fn resolve_outbox(
        &self,
        run: &str,
        topic: &str,
        seq: i64,
        seal: Option<&str>,
    ) -> Result<bool, String> {
        let _guard = store_write_guard()?;
        let Some(seal) = seal else {
            self.connection.execute(
                "DELETE FROM event_outbox WHERE run_id=?1 AND topic=?2 AND sequence=?3 AND seal IS NULL",
                params![run, topic, seq],
            ).map_err(|e| e.to_string())?;
            return Ok(false);
        };
        self.connection.execute(
            "UPDATE event_outbox SET seal=?4 WHERE run_id=?1 AND topic=?2 AND sequence=?3 AND seal IS NULL",
            params![run, topic, seq, seal],
        ).map(|n| n != 0).map_err(|e| e.to_string())
    }

    pub(crate) fn deliveries(&self, topic: &str, limit: usize) -> Result<Vec<Delivery>, String> {
        let mut q = self.connection.prepare_cached(
            "SELECT run_id,sequence,payload,seal FROM event_outbox WHERE topic=?1 AND seal IS NOT NULL ORDER BY sequence LIMIT ?2"
        ).map_err(|e| e.to_string())?;
        let rows = q
            .query_map(params![topic, limit], |r| {
                Ok(Delivery {
                    topic: topic.to_owned(),
                    run: r.get(0)?,
                    sequence: r.get(1)?,
                    payload: r.get(2)?,
                    seal: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    pub(crate) fn context_through(
        &self,
        item: &Delivery,
        topic: &str,
    ) -> Result<Option<Vec<String>>, String> {
        // A delete/clear may have won since the batch was read. Never deliver
        // its stale copy with the context silently stripped.
        let mut q = self
            .connection
            .prepare_cached(
                "SELECT c.payload FROM event_outbox t LEFT JOIN event_outbox c
                 ON c.run_id=t.run_id AND c.topic=?2 AND c.sequence<=t.sequence
                 WHERE t.run_id=?1 AND t.topic=?4 AND t.sequence=?3 AND t.seal IS NOT NULL",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = q
            .query(params![item.run, topic, item.sequence, item.topic])
            .map_err(|e| e.to_string())?;
        let mut context = None;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let values = context.get_or_insert_with(Vec::new);
            if let Some(value) = row.get::<_, Option<String>>(0).map_err(|e| e.to_string())? {
                values.push(value);
            }
        }
        Ok(context)
    }

    /// Only acknowledge after the receiver has committed its deduplication key
    /// and queue. Inputs for a later turn can already be present by then.
    pub(crate) fn acknowledge(&self, item: &Delivery, context: &str) -> Result<(), String> {
        let _guard = store_write_guard()?;
        self.connection.execute(
            "DELETE FROM event_outbox WHERE run_id=?1 AND ((topic=?2 AND sequence=?3) OR (topic=?4 AND sequence<=?3))",
            params![item.run, item.topic, item.sequence, context],
        ).map_err(|e| e.to_string())?;
        Ok(())
    }
}
