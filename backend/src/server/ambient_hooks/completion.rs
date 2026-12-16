//! Only a local handler or the managed stdout transport can end a registration.
//! A final message must be handed off before the completion becomes durable.
use super::*;

pub(super) fn finished(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.prepare_cached("SELECT 1 FROM hook_state WHERE id=?1 AND status='finished'")?
        .exists([id])
}

// Serialize only the last handoff for a Hook. Never hold a SQLite writer lock,
// the supervisor edit guard or the set mutex while running scripts or delivering.
static ENDING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub(super) fn pending(id: &str) -> bool {
    ENDING.lock().is_ok_and(|ending| ending.contains(id))
}

// A snapshot is only a scheduling hint. Admission still checks the live set.
// Drop the lock before the queue reads either database.
pub(super) fn pending_ids() -> Option<String> {
    let ending = ENDING.lock().ok()?;
    (!ending.is_empty()).then(|| json!(&*ending).to_string())
}

pub(super) struct Permit(String);

impl Permit {
    pub(super) fn reserve(id: &str) -> Result<Self, HttpFailure> {
        let mut ending = ENDING.lock().map_err(internal)?;
        if !ending.insert(id.into()) {
            return Err((429, "Hook is finishing".into()));
        }
        Ok(Self(id.into()))
    }

    // A handler may decide to finish after another worker has already won,
    // or after the user has replaced the definition. Do not send a second wake.
    pub(super) fn after_handler(
        db: &Connection,
        id: &str,
        snapshot: &str,
    ) -> Result<Option<Self>, String> {
        let permit = match Self::reserve(id) {
            Ok(p) => p,
            Err((429, _)) => return Ok(None),
            Err((_, error)) => return Err(error),
        };
        let active = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM file_hooks WHERE id=?1 AND active_definition=?2)",
                params![id, snapshot],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(active.then_some(permit))
    }

    // Compare the original receiver snapshot again at commit. A delayed
    // decision has no authority over a replacement or a paused registration.
    pub(super) fn commit(
        &self,
        db: &mut Connection,
        root: &Path,
        directory: &Path,
        snapshot: &str,
        receipt: Option<(&str, &str)>,
    ) -> rusqlite::Result<bool> {
        let id = &self.0;
        let tx = db.transaction()?;
        if let Some((event, status)) = receipt {
            tx.execute(
                "UPDATE deliveries SET status=?1,error=NULL WHERE hook=?2 AND event=?3",
                params![status, id, event],
            )?;
        }
        let changed = tx.execute(
            "UPDATE file_hooks SET active_definition=NULL WHERE id=?1 AND active_definition=?2",
            params![id, snapshot],
        )? != 0;
        if changed {
            tx.execute(
                "INSERT INTO hook_state(id,status,name) VALUES(?1,'finished',substr(json_extract(?2,'$.definition.name'),1,160))
                 ON CONFLICT(id) DO UPDATE SET status='finished',name=excluded.name,error=NULL,paused=0",
                params![id, snapshot],
            )?;
            tx.execute("DELETE FROM internal_pending WHERE hook=?1", [id])?;
        }
        tx.commit()?;
        if changed {
            // Only the watcher may join the listener tree. The caller can be
            // the stdout reader itself, or a worker racing initial publication.
            listeners::request_stop(directory);
            changes::subscription(root, id, None);
            changes::refresh(root, id.clone());
            sse::notify_hook_activity(id);
        }
        Ok(changed)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut ending) = ENDING.lock() {
            ending.remove(&self.0);
        }
    }
}
