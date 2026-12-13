use crate::committed::{publish, CommittedEvent};
use crate::model::{now, Event, EventKind, Snapshot};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Mutex, MutexGuard, OnceLock},
};

mod append;
mod cleanup;
mod conversations;
mod logs;
pub(crate) mod outbox;
#[cfg(test)]
pub(crate) use conversations::forget_catalog;
pub use conversations::{conversation_summaries, ConversationCatalog, ConversationSummary};
pub(crate) use conversations::truncate_summary_title;
pub use logs::LogPage;
/// Breaking persisted-format boundary. Unversioned databases belong to older releases.
pub(crate) const FORMAT_VERSION: i64 = 1;
const CHECKPOINT_INTERVAL: usize = 128;

// Count work on the calling thread only; concurrency tests use independent
// data roots and must not change each other's regression budgets.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct AccessCounts {
    pub initializations: usize,
    pub writers: usize,
    pub replays: usize,
}

#[cfg(test)]
thread_local! {
    pub(crate) static ACCESS_COUNTS: RefCell<AccessCounts> = RefCell::new(AccessCounts::default());
}

static STORE_WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn store_write_guard() -> Result<MutexGuard<'static, ()>, String> {
    STORE_WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|error| error.to_string())
}

/// Serde tag of an event, stored as a column so maintenance and compaction can
/// filter without parsing the payload it is stored next to.
fn event_kind_name(kind: &EventKind) -> &'static str {
    match kind {
        EventKind::PlanningStarted { .. } => "planning_started",
        EventKind::PlanningFailed { .. } => "planning_failed",
        EventKind::PlannerReviewStarted { .. } => "planner_review_started",
        EventKind::PlannerReviewProgress { .. } => "planner_review_progress",
        EventKind::PlannerPreviewProgress { .. } => "planner_preview_progress",
        EventKind::PlannerTurnProgress { .. } => "planner_turn_progress",
        EventKind::PlannerSteerSubmitted { .. } => "planner_steer_submitted",
        EventKind::PlannerSteerStatus { .. } => "planner_steer_status",
        EventKind::PlannerReviewFinished { .. } => "planner_review_finished",
        EventKind::PlannerTurnAborted { .. } => "planner_turn_aborted",
        EventKind::PlannerWorkspaceSelected { .. } => "planner_workspace_selected",
        EventKind::PlannerReworkNoteInjected => "planner_rework_note_injected",
        EventKind::PlannerWorkspaceRedirected { .. } => "planner_workspace_redirected",
        EventKind::PlannerWorkspaceSnapshotted { .. } => "planner_workspace_snapshotted",
        EventKind::Created { .. } => "created",
        EventKind::Routed { .. } => "routed",
        EventKind::Approved { .. } => "approved",
        EventKind::WorkspaceIsolationSelected { .. } => "workspace_isolation_selected",
        EventKind::WorkspaceIsolationRequested => "workspace_isolation_requested",
        EventKind::PrivateBatchSelected { .. } => "private_batch_selected",
        EventKind::PrivateBatchExtended { .. } => "private_batch_extended",
        EventKind::ExecutionBatchStarted { .. } => "execution_batch_started",
        EventKind::BatchHandoffRequested { .. } => "batch_handoff_requested",
        EventKind::SharedWorkspaceReviewRequested { .. } => "shared_workspace_review_requested",
        EventKind::SourceSnapshotted { .. } => "source_snapshotted",
        EventKind::EnvironmentPolicyRequested => "environment_policy_requested",
        EventKind::EnvironmentPolicyResolved { .. } => "environment_policy_resolved",
        EventKind::EnvironmentInitialized { .. } => "environment_initialized",
        EventKind::ExecutionInputRecorded { .. } => "execution_input_recorded",
        EventKind::ExecutionResultRecorded { .. } => "execution_result_recorded",
        EventKind::ResultPublished { .. } => "result_published",
        EventKind::ResultExecutionStarted { .. } => "result_execution_started",
        EventKind::ResultExecutionPrepared { .. } => "result_execution_prepared",
        EventKind::ResultExecutionFinished { .. } => "result_execution_finished",
        EventKind::ResultExecutionFailed { .. } => "result_execution_failed",
        EventKind::GraphRevised { .. } => "graph_revised",
        EventKind::ManualGraphRevised { .. } => "manual_graph_revised",
        EventKind::NodeTaskUpdated { .. } => "node_task_updated",
        EventKind::DraftEdited { .. } => "draft_edited",
        EventKind::ConversationRenamed { .. } => "conversation_renamed",
        EventKind::ConversationBranched { .. } => "conversation_branched",
        EventKind::Paused { .. } => "paused",
        EventKind::NodeModelOverrideUpdated { .. } => "node_model_override_updated",
        EventKind::ConversationModelsUpdated { .. } => "conversation_models_updated",
        EventKind::RecoveryQueued { .. } => "recovery_queued",
        EventKind::StopRequested => "stop_requested",
        EventKind::ExecutionStopRequested { .. } => "execution_stop_requested",
        EventKind::Rejected => "rejected",
        EventKind::Started { .. } => "started",
        EventKind::Prepared { .. } => "prepared",
        EventKind::NodeInputBound { .. } => "node_input_bound",
        EventKind::Steered { .. } => "steered",
        EventKind::NodeSteerStatus { .. } => "node_steer_status",
        EventKind::SteersWithdrawn { .. } => "steers_withdrawn",
        EventKind::QueueWithdrawalRecorded { .. } => "queue_withdrawal_recorded",
        EventKind::NodeMessaged { .. } => "node_messaged",
        EventKind::Output { .. } => "output",
        EventKind::Finished { .. } => "finished",
        EventKind::Failed { .. } => "failed",
        EventKind::Blocked { .. } => "blocked",
        EventKind::WorkspaceResolved { .. } => "workspace_resolved",
        EventKind::Invalidated { .. } => "invalidated",
        EventKind::FeedbackContinuationQueued { .. } => "feedback_continuation_queued",
        EventKind::ConversationEdited { .. } => "conversation_edited",
        EventKind::PlannerConversationEdited { .. } => "planner_conversation_edited",
        EventKind::FeedbackQueued { .. } => "feedback_queued",
        EventKind::FeedbackResolved { .. } => "feedback_resolved",
        EventKind::Feedback { .. } => "feedback",
        EventKind::FeedbackExhausted { .. } => "feedback_exhausted",
        EventKind::PublicationStarted { .. } => "publication_started",
        EventKind::PublicationCompleted { .. } => "publication_completed",
        EventKind::PublicationFailed { .. } => "publication_failed",
        EventKind::MergerStarted { .. } => "merger_started",
        EventKind::MergerFinished { .. } => "merger_finished",
        EventKind::MergerFailed { .. } => "merger_failed",
        EventKind::Settled => "settled",
    }
}

fn event_execution_id(kind: &EventKind) -> Option<&str> {
    match kind {
        EventKind::Started { execution, .. } | EventKind::MergerStarted { execution } => {
            Some(&execution.id)
        }
        EventKind::Prepared { execution_id, .. }
        | EventKind::NodeInputBound { execution_id, .. }
        | EventKind::ExecutionInputRecorded { execution_id, .. }
        | EventKind::ExecutionResultRecorded { execution_id, .. }
        | EventKind::PlannerWorkspaceSnapshotted { execution_id, .. }
        | EventKind::Steered { execution_id, .. }
        | EventKind::NodeSteerStatus { execution_id, .. }
        | EventKind::SteersWithdrawn { execution_id, .. }
        | EventKind::Output { execution_id, .. }
        | EventKind::Finished { execution_id, .. }
        | EventKind::FeedbackExhausted { execution_id, .. }
        | EventKind::FeedbackResolved { execution_id, .. }
        | EventKind::WorkspaceResolved { execution_id, .. }
        | EventKind::MergerFinished { execution_id, .. }
        | EventKind::MergerFailed { execution_id, .. } => Some(execution_id),
        EventKind::Failed { execution_id, .. } => execution_id.as_deref(),
        EventKind::ResultExecutionStarted { input, .. } => Some(&input.generation),
        EventKind::ResultExecutionFinished { descriptor } => Some(&descriptor.result.generation),
        EventKind::ResultExecutionFailed { generation, .. } => Some(generation),
        _ => None,
    }
}

fn created_planning_ids(kind: &EventKind) -> (Option<&str>, Option<&str>) {
    match kind {
        EventKind::Created {
            planning_id,
            planning,
            ..
        } => (
            planning_id.as_deref(),
            planning.as_ref().map(|p| p.planning_id.as_str()),
        ),
        EventKind::PlanningStarted { planning, .. }
        | EventKind::PlanningFailed { planning }
        | EventKind::PlannerReviewStarted { planning }
        | EventKind::PlannerReviewFinished { planning, .. }
        | EventKind::PlannerTurnAborted { planning }
        | EventKind::GraphRevised { planning, .. } => (Some(&planning.planning_id), None),
        _ => (None, None),
    }
}

fn database_version(connection: &Connection) -> Result<i64, String> {
    connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| e.to_string())
}

fn incompatible_version(connection: &Connection) -> Result<Option<i64>, String> {
    let version = database_version(connection)?;
    if version == FORMAT_VERSION {
        return Ok(None);
    }
    let objects: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    Ok((version != 0 || objects != 0).then_some(version))
}

/// Startup may select a separate directory for a known incompatible format.
/// Permission/I/O/corruption errors stay errors; probing never initializes it.
pub(crate) fn incompatible_database_version(path: &Path) -> Result<Option<i64>, String> {
    if !path.try_exists().map_err(|error| error.to_string())? {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| error.to_string())?;
    connection
        .busy_timeout(std::time::Duration::from_secs(10))
        .map_err(|error| error.to_string())?;
    incompatible_version(&connection)
}

fn unsupported_database(version: i64) -> String {
    format!(
        "Unsupported Pi^n database format {version}; use a new data directory for this release"
    )
}

pub(super) fn validate_database(connection: &Connection) -> Result<(), String> {
    let version = database_version(connection)?;
    if version != FORMAT_VERSION {
        return Err(unsupported_database(version));
    }
    connection.prepare("SELECT sequence,run_id,timestamp,payload,planning_id,nested_planning_id,kind,execution_id FROM events LIMIT 0")
        .map_err(|e| format!("Invalid current Pi^n database schema: {e}"))?;
    let selected: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_selection WHERE id=1)",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !selected {
        return Err("Missing explicit workspace selection state".into());
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RunMetadataRow {
    pub run_id: String,
    pub repository: String,
    pub plan_type: Option<String>,
    pub phase: String,
    pub undelivered_result: bool,
}

pub struct Store {
    connection: Connection,
    pub(crate) producer: Option<Box<dyn outbox::Producer>>,
    // Output batches count toward projection checkpoint cadence without ever
    // creating rows in the business event log.
    appended_since_checkpoint: Cell<usize>,
    execution_offsets: RefCell<HashMap<String, usize>>,
    metric_streams: RefCell<HashMap<String, crate::model::MetricStream>>,
}

impl Store {
    /// Standalone entry point for tools which also own database initialization.
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::initialize(path)
    }

    /// Only the data directory owner performs schema admission and upgrades.
    pub(crate) fn initialize(path: &Path) -> Result<Self, String> {
        #[cfg(test)]
        ACCESS_COUNTS.with_borrow_mut(|counts| counts.initializations += 1);
        let _write_guard = store_write_guard()?;
        let connection = Connection::open(path).map_err(|error| error.to_string())?;
        connection
            .busy_timeout(std::time::Duration::from_secs(10))
            .map_err(|error| error.to_string())?;
        if let Some(version) = incompatible_version(&connection)? {
            return Err(unsupported_database(version));
        }
        if database_version(&connection)? == FORMAT_VERSION {
            validate_database(&connection)?;
        }
        connection.execute_batch("PRAGMA auto_vacuum=INCREMENTAL; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
            BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS execution_logs (
                run_id TEXT NOT NULL, execution_id TEXT NOT NULL, offset INTEGER NOT NULL,
                bytes INTEGER NOT NULL, text TEXT NOT NULL, PRIMARY KEY(execution_id, offset)
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS idx_exec_logs_run ON execution_logs(run_id);
            CREATE TABLE IF NOT EXISTS events (sequence INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL, timestamp INTEGER NOT NULL, payload TEXT NOT NULL, planning_id TEXT, nested_planning_id TEXT, kind TEXT NOT NULL, execution_id TEXT);
            CREATE INDEX IF NOT EXISTS events_run ON events(run_id, sequence);
            CREATE INDEX IF NOT EXISTS events_hook_inputs ON events(run_id)
              WHERE kind IN ('created','planning_started','steered','node_messaged','invalidated','conversation_edited')
                AND instr(payload,'ambient-hooks')>0 AND instr(payload,'hook.json')>0;
            CREATE TABLE IF NOT EXISTS event_outbox (
                run_id TEXT NOT NULL, topic TEXT NOT NULL, sequence INTEGER NOT NULL,
                payload TEXT NOT NULL, seal TEXT, PRIMARY KEY(run_id,topic,sequence)
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS outbox_topic ON event_outbox(topic,sequence);
            CREATE TABLE IF NOT EXISTS outbox_faults (
                run_id TEXT NOT NULL, topic TEXT NOT NULL, sequence INTEGER NOT NULL,
                attempts INTEGER NOT NULL, next_retry_at INTEGER, last_error TEXT NOT NULL,
                PRIMARY KEY(run_id,topic,sequence)
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS outbox_pending_seals (
                run_id TEXT NOT NULL, topic TEXT NOT NULL, sequence INTEGER NOT NULL,
                seal TEXT NOT NULL, PRIMARY KEY(run_id,topic,sequence)
            ) WITHOUT ROWID;
            CREATE TRIGGER IF NOT EXISTS forget_pending_seal AFTER DELETE ON event_outbox
            BEGIN
                DELETE FROM outbox_pending_seals WHERE run_id=OLD.run_id AND topic=OLD.topic AND sequence=OLD.sequence;
            END;
            CREATE TRIGGER IF NOT EXISTS forget_outbox_fault AFTER DELETE ON event_outbox
            BEGIN
                DELETE FROM outbox_faults WHERE run_id=OLD.run_id AND topic=OLD.topic AND sequence=OLD.sequence;
            END;
            CREATE TABLE IF NOT EXISTS checkpoints (run_id TEXT PRIMARY KEY, sequence INTEGER NOT NULL, payload TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS run_metadata (run_id TEXT PRIMARY KEY, last_sequence INTEGER NOT NULL, repository TEXT NOT NULL, plan_type TEXT, phase TEXT NOT NULL, undelivered_result INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS workspace_selection (id INTEGER PRIMARY KEY CHECK(id=1), run_id TEXT);
            CREATE TABLE IF NOT EXISTS deleted_runs (run_id TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS run_owned_directories (run_id TEXT NOT NULL, target TEXT NOT NULL, PRIMARY KEY(run_id,target));
            CREATE INDEX IF NOT EXISTS run_owned_target ON run_owned_directories(target,run_id);
            CREATE TABLE IF NOT EXISTS cleanup_tasks (run_id TEXT PRIMARY KEY, payload TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT);
            CREATE TABLE IF NOT EXISTS workspace_cleanup_done (run_id TEXT PRIMARY KEY, sequence INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS detached_workspaces (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS cleanup_sources (path TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS cleanup_state (key TEXT PRIMARY KEY);
            INSERT OR IGNORE INTO workspace_selection(id,run_id) VALUES(1,NULL);
            CREATE INDEX IF NOT EXISTS events_planning_id ON events(planning_id) WHERE planning_id IS NOT NULL;
            CREATE INDEX IF NOT EXISTS events_nested_planning_id ON events(nested_planning_id) WHERE nested_planning_id IS NOT NULL;
            CREATE INDEX IF NOT EXISTS events_execution ON events(execution_id,kind);
            CREATE INDEX IF NOT EXISTS events_branch_parent ON events(json_extract(payload,'$.lineage[#-1].parent'))
              WHERE kind='conversation_branched';
            PRAGMA user_version=1;
            COMMIT;")
            .map_err(|error| error.to_string())?;
        Ok(Self {
            connection,
            producer: None,
            appended_since_checkpoint: Cell::new(0),
            execution_offsets: RefCell::new(HashMap::new()),
            metric_streams: Default::default(),
        })
    }

    /// Independent read-only connection for cold log projection. No schema
    /// setup, write transaction, or Runtime mutex is needed for these reads.
    pub(crate) fn open_reader(path: &Path) -> Result<Self, String> {
        Self::open_existing(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    }

    /// The data-directory lease has already admitted and initialized this DB.
    /// Never create a replacement, re-run schema DDL or contend for a write
    /// transaction just to open a child projection or batch cleanup writer.
    pub(crate) fn open_writer(path: &Path) -> Result<Self, String> {
        #[cfg(test)]
        ACCESS_COUNTS.with_borrow_mut(|counts| counts.writers += 1);
        let store = Self::open_existing(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        store.connection.execute_batch("PRAGMA synchronous=NORMAL;").map_err(|e| e.to_string())?;
        Ok(store)
    }

    fn open_existing(path: &Path, flags: rusqlite::OpenFlags) -> Result<Self, String> {
        let connection =
            Connection::open_with_flags(path, flags).map_err(|error| error.to_string())?;
        connection
            .busy_timeout(std::time::Duration::from_secs(10))
            .map_err(|error| error.to_string())?;
        validate_database(&connection)?;
        Ok(Self {
            connection,
            producer: None,
            appended_since_checkpoint: Cell::new(0),
            execution_offsets: RefCell::new(HashMap::new()),
            metric_streams: Default::default(),
        })
    }

    pub fn append(&self, state: &mut Snapshot, kind: EventKind) -> Result<(), String> {
        self.append_events(state, vec![kind]).map(|_| ())
    }

    pub fn append_reporting_metrics(
        &self,
        state: &mut Snapshot,
        kind: EventKind,
    ) -> Result<bool, String> {
        self.append_events(state, vec![kind])
    }

    /// Logs, business events and their derived projections commit together.
    pub fn append_batch(
        &mut self,
        state: &mut Snapshot,
        kinds: Vec<EventKind>,
    ) -> Result<(), String> {
        self.append_events(state, kinds).map(|_| ())
    }

    pub fn append_batch_reporting_metrics(
        &mut self,
        state: &mut Snapshot,
        kinds: Vec<EventKind>,
    ) -> Result<bool, String> {
        self.append_events(state, kinds)
    }

    /// Output writes also trigger checkpoints, retaining live pid/byte metadata.
    fn note_appended(&self, state: &Snapshot, count: usize, update_metadata: bool) {
        let pending = self.appended_since_checkpoint.get() + count;
        if pending >= CHECKPOINT_INTERVAL {
            self.appended_since_checkpoint.set(0);
            self.save_checkpoint(state, update_metadata);
        } else {
            self.appended_since_checkpoint.set(pending);
            if update_metadata {
                self.upsert_run_metadata(state);
            }
        }
    }

    /// Rewrite the database without the freed pages. Requires exclusive access.
    pub fn vacuum(&self) -> Result<(), String> {
        let _write_guard = store_write_guard()?;
        self.connection
            .execute_batch(
                "PRAGMA auto_vacuum=INCREMENTAL; VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
            )
            .map_err(|error| error.to_string())
    }

    fn run_metadata_fields(state: &Snapshot) -> Option<(i64, &str, Option<&str>, &str, i64)> {
        let last = state.events.last()?;
        let repository = state
            .config
            .as_ref()
            .map(|c| c.repository.as_str())
            .unwrap_or_default();
        let undelivered = state.published_head.is_none()
            && state.nodes.values().any(|node| {
                node.status == "completed"
                    && node.head.as_deref().is_some_and(|head| !head.is_empty())
            });
        Some((
            last.sequence,
            repository,
            state.plan_type.as_deref(),
            state.phase.as_str(),
            i64::from(undelivered),
        ))
    }

    fn upsert_run_metadata(&self, state: &Snapshot) {
        let Some((last_sequence, repository, plan_type, phase, undelivered)) =
            Self::run_metadata_fields(state)
        else {
            return;
        };
        let Ok(_guard) = store_write_guard() else {
            return;
        };
        if self.run_was_deleted(&state.run_id).unwrap_or(true) {
            return;
        }
        let _ = self.connection.execute(
            "INSERT INTO run_metadata(run_id, last_sequence, repository, plan_type, phase, undelivered_result)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(run_id) DO UPDATE SET
                last_sequence=excluded.last_sequence,
                repository=excluded.repository,
                plan_type=excluded.plan_type,
                phase=excluded.phase,
                undelivered_result=excluded.undelivered_result
             WHERE excluded.last_sequence >= run_metadata.last_sequence",
            params![
                state.run_id,
                last_sequence,
                repository,
                plan_type,
                phase,
                undelivered
            ],
        );
    }

    // Checkpoints are optional accelerators. A failed write must not report a
    // committed event as failed; load can always replay the event log instead.
    fn save_checkpoint(&self, state: &Snapshot, update_metadata: bool) {
        let Some(last) = state.events.last() else {
            return;
        };
        // Build and serialize the checkpoint once outside STORE_WRITE_LOCK.
        let projection = crate::snapshot_view::checkpoint_projection(state);
        let Ok(mut bytes) = serde_json::to_vec(&projection) else {
            return;
        };
        let Ok(checksum) = git2::Oid::hash_object(git2::ObjectType::Blob, &bytes) else {
            return;
        };
        if bytes.last() != Some(&b'}') {
            return;
        }
        bytes.pop();
        let suffix = format!(",\"checksum\":\"{checksum}\"}}");
        bytes.extend_from_slice(suffix.as_bytes());
        let Ok(payload) = String::from_utf8(bytes) else {
            return;
        };
        let metadata = update_metadata
            .then(|| Self::run_metadata_fields(state))
            .flatten();
        let Ok(_guard) = store_write_guard() else {
            return;
        };
        if self.run_was_deleted(&state.run_id).unwrap_or(true) {
            return;
        }
        if let Some((last_sequence, repository, plan_type, phase, undelivered)) = metadata {
            if let Ok(tx) = self.connection.unchecked_transaction() {
                let cp = tx.execute(
                    "INSERT INTO checkpoints(run_id, sequence, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(run_id) DO UPDATE SET sequence=excluded.sequence, payload=excluded.payload
                     WHERE excluded.sequence >= checkpoints.sequence",
                    params![state.run_id, last.sequence, payload],
                );
                let md = tx.execute(
                    "INSERT INTO run_metadata(run_id, last_sequence, repository, plan_type, phase, undelivered_result)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(run_id) DO UPDATE SET
                        last_sequence=excluded.last_sequence,
                        repository=excluded.repository,
                        plan_type=excluded.plan_type,
                        phase=excluded.phase,
                        undelivered_result=excluded.undelivered_result
                     WHERE excluded.last_sequence >= run_metadata.last_sequence",
                    params![
                        state.run_id,
                        last_sequence,
                        repository,
                        plan_type,
                        phase,
                        undelivered
                    ],
                );
                if cp.is_ok() && md.is_ok() {
                    let _ = tx.commit();
                }
            }
        } else {
            let _ = self.connection.execute(
                "INSERT INTO checkpoints(run_id, sequence, payload) VALUES (?1, ?2, ?3)
                 ON CONFLICT(run_id) DO UPDATE SET sequence=excluded.sequence, payload=excluded.payload
                 WHERE excluded.sequence >= checkpoints.sequence",
                params![state.run_id, last.sequence, payload],
            );
        }
    }

    /// Selection is explicit, including an empty workspace.
    pub fn selected_run(&self) -> Result<Option<String>, String> {
        self.connection
            .query_row(
                "SELECT run_id FROM workspace_selection WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())
    }

    pub fn select_run(&self, run_id: Option<&str>) -> Result<(), String> {
        let _write_guard = store_write_guard()?;
        // Replay can start before a project removal and finish after its
        // reservations are released. Never publish a tombstoned selection.
        if let Some(id) = run_id {
            self.ensure_not_deleted(id)?;
        }
        self.connection.execute(
            "INSERT INTO workspace_selection(id,run_id) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET run_id=excluded.run_id",
            [run_id],
        ).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn run_was_deleted(&self, run_id: &str) -> Result<bool, String> {
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM deleted_runs WHERE run_id=?1)",
                [run_id],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    }

    pub fn deleted_runs(&self) -> Result<Vec<String>, String> {
        let mut statement = self
            .connection
            .prepare("SELECT run_id FROM deleted_runs")
            .map_err(|error| error.to_string())?;
        let runs = statement
            .query_map([], |row| row.get(0))
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        Ok(runs)
    }

    pub(crate) fn run_for_execution(&self, execution_id: &str) -> Result<Option<String>, String> {
        self.connection.query_row(
            "SELECT run_id FROM events WHERE execution_id=?1 AND kind IN ('started','merger_started') ORDER BY sequence LIMIT 1",
            [execution_id], |row| row.get(0),
        ).optional().map_err(|e| e.to_string())
    }

    /// Resolve a stale running sidecar without loading the Run or its logs.
    pub(crate) fn terminal_planning_summary(
        &self, run_id: &str, planning_id: &str,
    ) -> Result<Option<crate::model::PlanningSummary>, String> {
        let json: Option<String> = self.connection.query_row(
            "SELECT json_extract(payload, '$.planning') FROM events
             WHERE run_id=?1 AND (planning_id=?2 OR nested_planning_id=?2)
             AND kind IN ('created','graph_revised','planner_review_finished','planner_turn_aborted','planning_failed')
             ORDER BY sequence DESC LIMIT 1",
            params![run_id, planning_id], |row| row.get::<_, Option<String>>(0),
        ).optional().map_err(|error| error.to_string())?.flatten();
        let summary: Option<crate::model::PlanningSummary> = json
            .map(|json| serde_json::from_str(&json)).transpose().map_err(|error| error.to_string())?;
        Ok(summary.filter(|p| p.planning_id == planning_id && matches!(p.status.as_deref(), Some("success" | "failed"))))
    }

    pub fn run_for_planning_id(&self, planning_id: &str) -> Result<Option<String>, String> {
        self.connection.query_row(
            "SELECT run_id FROM events WHERE planning_id=?1 OR nested_planning_id=?1 ORDER BY sequence DESC LIMIT 1",
            [planning_id], |row| row.get(0),
        ).optional().map_err(|e| e.to_string())
    }

    pub fn contains_run(&self, run_id: &str) -> Result<bool, String> {
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE run_id=?1)",
                [run_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())
    }

    /// Sparse index includes historical first turns and later Direct messages.
    /// No session/log reads and no per-Run history replay on sidebar refresh.
    pub(crate) fn hook_author_inputs(&self) -> Result<Vec<(String, String, String)>, String> {
        let mut query = self.connection.prepare(
            "SELECT e.run_id,
                (SELECT CASE WHEN json_valid(c.payload) THEN json_extract(c.payload,'$.config.repository') END
                 FROM events c WHERE c.run_id=e.run_id AND c.kind IN ('created','planning_started')
                 ORDER BY c.sequence LIMIT 1),
                CASE WHEN json_valid(e.payload) THEN json_extract(e.payload, CASE e.kind
                    WHEN 'created' THEN '$.graph.originalGoal' WHEN 'planning_started' THEN '$.goal'
                    ELSE '$.instruction' END) END
             FROM events e
             WHERE kind IN ('created','planning_started','steered','node_messaged','invalidated','conversation_edited')
               AND instr(payload,'ambient-hooks')>0 AND instr(payload,'hook.json')>0
               AND NOT EXISTS (SELECT 1 FROM deleted_runs WHERE run_id=e.run_id)",
        ).map_err(|e| e.to_string())?;
        let mut rows = query.query([]).map_err(|e| e.to_string())?;
        let mut inputs = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            // A malformed row must not prevent unrelated Hooks from appearing.
            if let (Ok(run), Ok(repo), Ok(text)) = (row.get(0), row.get(1), row.get(2)) {
                inputs.push((run, repo, text));
            }
        }
        Ok(inputs)
    }

    /// Check a sidebar's candidates against both indexes in one read snapshot.
    /// A single JSON parameter avoids SQLite's variable limit for large projects.
    pub(crate) fn visible_run_ids(&self, ids: &[&str]) -> Result<HashSet<String>, String> {
        let mut query = self.connection.prepare(
            "SELECT candidate.value FROM json_each(?1) AS candidate
             WHERE EXISTS(SELECT 1 FROM events WHERE run_id=candidate.value)
               AND NOT EXISTS(SELECT 1 FROM deleted_runs WHERE run_id=candidate.value)",
        ).map_err(|e| e.to_string())?;
        let rows = query.query_map([serde_json::to_string(ids).map_err(|e| e.to_string())?], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    pub fn runs(&self) -> Result<Vec<String>, String> {
        let mut statement = self
            .connection
            .prepare("SELECT run_id FROM events GROUP BY run_id ORDER BY MAX(sequence) DESC")
            .map_err(|error| error.to_string())?;
        let runs = statement
            .query_map([], |row| row.get(0))
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<String>, _>>()
            .map_err(|error| error.to_string());
        runs
    }

    fn load_valid_checkpoint(&self, run_id: &str) -> Option<(i64, Snapshot)> {
        let (sequence, payload): (i64, String) = self
            .connection
            .query_row(
                "SELECT c.sequence, c.payload FROM checkpoints c
                 WHERE c.run_id=?1 AND EXISTS(
                     SELECT 1 FROM events e WHERE e.run_id=c.run_id AND e.sequence=c.sequence
                 )",
                [run_id],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .ok()?;
        let mut value: serde_json::Value = serde_json::from_str(&payload).ok()?;
        if value["formatVersion"] != 1 {
            return None;
        }
        let checksum = value.as_object_mut()?.remove("checksum")?;
        let bytes = serde_json::to_vec(&value).ok()?;
        let expected = git2::Oid::hash_object(git2::ObjectType::Blob, &bytes).ok()?;
        if checksum.as_str() != Some(expected.to_string().as_str()) {
            return None;
        }
        serde_json::from_value::<Snapshot>(value)
            .ok()
            .filter(|state| {
                state.run_id == run_id
                    // Old ambiguous budget keys cannot be split reliably. Replay
                    // the authoritative Feedback events with their literal endpoints.
                    && !state.feedback_counts.keys().any(|key| key.matches("->").nth(1).is_some())
                    && (state.events.is_empty()
                        || state.events.last().map(|e| e.sequence) == Some(sequence))
            })
            .map(|state| (sequence, state))
    }

    /// Lightweight metadata-only load using checkpoint + tail events only.
    /// Never hydrates historical `events` or queries `execution_logs`.
    fn load_run_metadata_only(&self, run_id: &str) -> Result<RunMetadataRow, String> {
        let (sequence, mut state) = self.load_valid_checkpoint(run_id).unwrap_or_else(|| {
            (
                0,
                Snapshot {
                    run_id: run_id.into(),
                    ..Snapshot::default()
                },
            )
        });
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT sequence, timestamp, payload FROM events WHERE run_id=?1 AND sequence>?2 ORDER BY sequence",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![run_id, sequence], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in rows {
            let (event_sequence, timestamp, payload) = row.map_err(|error| error.to_string())?;
            let kind = serde_json::from_str(&payload).map_err(|error| error.to_string())?;
            let event = Event {
                sequence: event_sequence,
                timestamp,
                kind,
            };
            crate::model::apply_without_metrics(&mut state, &event);
            state.events.clear();
        }
        let repository = state
            .config
            .as_ref()
            .map(|c| c.repository.clone())
            .unwrap_or_default();
        let undelivered_result = state.published_head.is_none()
            && state.nodes.values().any(|node| {
                node.status == "completed"
                    && node.head.as_deref().is_some_and(|head| !head.is_empty())
            });
        Ok(RunMetadataRow {
            run_id: run_id.to_owned(),
            repository,
            plan_type: state.plan_type,
            phase: state.phase,
            undelivered_result,
        })
    }

    pub(crate) fn run_metadata_entries(&self) -> Result<Vec<RunMetadataRow>, String> {
        let has_table: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='run_metadata')",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        let mut entries = Vec::new();
        if has_table {
            let mut stmt = self
                .connection
                .prepare_cached(
                    "SELECT e.run_id, MAX(e.sequence), m.last_sequence, m.repository, m.plan_type, m.phase, m.undelivered_result
                     FROM events e
                     LEFT JOIN run_metadata m ON m.run_id = e.run_id
                     WHERE e.run_id NOT IN (SELECT run_id FROM deleted_runs)
                     GROUP BY e.run_id
                     ORDER BY MAX(e.sequence) DESC",
                )
                .map_err(|error| error.to_string())?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<i64>>(6)?,
                    ))
                })
                .map_err(|error| error.to_string())?;
            let mut stale = Vec::new();
            for row in rows {
                let (run_id, max_seq, cached_seq, repo, plan_type, phase, undelivered) =
                    row.map_err(|error| error.to_string())?;
                if cached_seq == Some(max_seq) {
                    entries.push(RunMetadataRow {
                        run_id,
                        repository: repo.unwrap_or_default(),
                        plan_type,
                        phase: phase.unwrap_or_default(),
                        undelivered_result: undelivered.unwrap_or(0) != 0,
                    });
                } else {
                    stale.push((entries.len(), run_id));
                    entries.push(RunMetadataRow::default());
                }
            }
            for (idx, run_id) in stale {
                entries[idx] = self.load_run_metadata_only(&run_id)?;
            }
            return Ok(entries);
        }
        let deleted: std::collections::HashSet<String> =
            self.deleted_runs()?.into_iter().collect();
        for run_id in self.runs()? {
            if deleted.contains(&run_id) {
                continue;
            }
            entries.push(self.load_run_metadata_only(&run_id)?);
        }
        Ok(entries)
    }

    pub fn runs_for_repository(&self, repository: &str) -> Result<Vec<String>, String> {
        let mut ids = Vec::new();
        for entry in self.run_metadata_entries()? {
            if !entry.repository.is_empty()
                && crate::path_identity::same_repository_binding(&entry.repository, repository)
            {
                ids.push(entry.run_id);
            }
        }
        Ok(ids)
    }

    pub fn has_other_run_for_repository(
        &self,
        excluded_run_id: &str,
        repository: &Path,
    ) -> Result<bool, String> {
        for entry in self.run_metadata_entries()? {
            if entry.run_id == excluded_run_id || entry.repository.is_empty() {
                continue;
            }
            let candidate = Path::new(&entry.repository);
            let matches_repo = candidate == repository
                || crate::path_identity::same_path(candidate, repository)
                || repository.to_str().is_some_and(|repo_str| {
                    crate::path_identity::same_repository_binding(&entry.repository, repo_str)
                });
            if matches_repo {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Indexed history stamp used to authorize and version read-side caches.
    pub(crate) fn run_event_revision(&self, run_id: &str) -> Result<Option<i64>, String> {
        self.connection.query_row(
            "SELECT sequence FROM events WHERE run_id=?1
             AND NOT EXISTS (SELECT 1 FROM deleted_runs WHERE run_id=?1)
             ORDER BY sequence DESC LIMIT 1",
            [run_id],
            |row| row.get(0),
        ).optional().map_err(|error| error.to_string())
    }

    pub fn load(&self, run_id: &str) -> Result<Snapshot, String> {
        self.load_optional(run_id)?.ok_or_else(|| "Run not found".to_owned())
    }

    /// Distinguish absence on the same WAL snapshot from a failed read.
    pub(crate) fn load_optional(&self, run_id: &str) -> Result<Option<Snapshot>, String> {
        #[cfg(test)]
        ACCESS_COUNTS.with_borrow_mut(|counts| counts.replays += 1);
        let started = crate::trace_enabled().then(std::time::Instant::now);
        let (mut state, log_totals, checkpoint) = {
            // Keep `contains_run`, checkpoint lookup, event replay, and log
            // totals on one WAL read snapshot so concurrent writers or deletes
            // cannot produce a torn or half-deleted projection.
            let _tx = self
                .connection
                .unchecked_transaction()
                .map_err(|error| error.to_string())?;
            if !self.contains_run(run_id)? || self.run_was_deleted(run_id)? {
                return Ok(None);
            }
            let (sequence, mut state) = self.load_valid_checkpoint(run_id).unwrap_or_else(|| {
                (
                    0,
                    Snapshot {
                        run_id: run_id.into(),
                        ..Snapshot::default()
                    },
                )
            });
            state.events.clear();
            for execution in state.executions.iter_mut().chain(state.mergers.iter_mut()) {
                execution.output.clear();
            }
            let mut statement = self
                .connection
                .prepare_cached(
                    "SELECT sequence, timestamp, payload FROM events WHERE run_id=?1 ORDER BY sequence",
                )
                .map_err(|error| error.to_string())?;
            // Even a checkpointed Run needs its historical events. Decode the
            // borrowed SQLite text before advancing instead of copying every
            // payload (some include the entire user input and attachments).
            let mut rows = statement.query([run_id]).map_err(|e| e.to_string())?;
            while let Some(row) = rows.next().map_err(|e| e.to_string())? {
                let event_sequence = row.get::<_, i64>(0).map_err(|e| e.to_string())?;
                let timestamp = row.get::<_, u64>(1).map_err(|e| e.to_string())?;
                let payload = row.get_ref(2).map_err(|e| e.to_string())?
                    .as_str().map_err(|e| e.to_string())?;
                let kind = serde_json::from_str(payload).map_err(|error| error.to_string())?;
                let event = Event {
                    sequence: event_sequence,
                    timestamp,
                    kind,
                };
                if event_sequence > sequence {
                    crate::model::apply_without_metrics(&mut state, &event);
                } else {
                    state.events.push(event);
                }
            }
            let log_totals = self.all_log_bytes(run_id)?;
            (state, log_totals, sequence)
        };
        state.rebuild_planning_turns();
        state.backfill_consumed_tokens();
        for execution in state.executions.iter_mut().chain(state.mergers.iter_mut()) {
            if let Some(&bytes) = log_totals.get(&execution.id) {
                execution.output_bytes = execution.output_bytes.max(bytes);
            }
            execution.output = String::new();
        }
        state.run_metrics = Some(state.compute_run_metrics());
        if let Some(started) = started {
            eprintln!("[Pi^n] [Replay] run={run_id} events={} checkpoint={checkpoint} replay_us={}",
                state.events.len(), started.elapsed().as_micros());
        }
        Ok(Some(state))
    }

    pub fn delete_run(&self, run_id: &str) -> Result<(), String> {
        self.delete_run_with_cleanup(run_id, None)
    }

    pub fn delete_run_with_cleanup(
        &self,
        run_id: &str,
        cleanup: Option<&crate::cleanup::Manifest>,
    ) -> Result<(), String> {
        self.delete_runs([(run_id, cleanup)], true)
    }

    /// A workspace removal deletes every conversation in one transaction, not
    /// a partially successful loop of independent conversation deletions.
    pub fn delete_runs_with_cleanup(
        &self,
        cleanups: &[(String, crate::cleanup::Manifest)],
    ) -> Result<(), String> {
        self.delete_runs(
            cleanups
                .iter()
                .map(|(id, manifest)| (id.as_str(), Some(manifest))),
            true,
        )
    }

    /// Commit logical deletion and cleanup ownership without running SQLite
    /// page reclamation or WAL truncation while the caller holds Run locks.
    pub(crate) fn delete_runs_with_cleanup_deferred(
        &self,
        cleanups: &[(String, crate::cleanup::Manifest)],
    ) -> Result<(), String> {
        self.delete_runs(
            cleanups
                .iter()
                .map(|(id, manifest)| (id.as_str(), Some(manifest))),
            false,
        )
    }

    fn delete_runs<'a>(
        &self,
        runs: impl IntoIterator<Item = (&'a str, Option<&'a crate::cleanup::Manifest>)>,
        reclaim_pages: bool,
    ) -> Result<(), String> {
        let mut deleted = Vec::new();
        {
            let _write_guard = store_write_guard()?;
            let tx = self
                .connection
                .unchecked_transaction()
                .map_err(|e| e.to_string())?;
            for (run_id, cleanup) in runs {
                // Ownership and tombstones commit with ALL event/log deletions.
                // A crash or locked file after commit cannot orphan cleanup.
                if let Some(cleanup) = cleanup {
                    self.insert_cleanup(&tx, run_id, cleanup, true)?;
                }
                tx.execute(
                    "INSERT OR IGNORE INTO deleted_runs(run_id) VALUES(?1)",
                    [run_id],
                )
                .map_err(|e| e.to_string())?;
                tx.execute(
                    "UPDATE workspace_selection SET run_id=NULL WHERE run_id=?1",
                    [run_id],
                )
                .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM checkpoints WHERE run_id=?1", [run_id])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM run_metadata WHERE run_id=?1", [run_id])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM event_outbox WHERE run_id=?1", [run_id])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM events WHERE run_id=?1", [run_id])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM execution_logs WHERE run_id=?1", [run_id])
                    .map_err(|e| e.to_string())?;
                deleted.push(run_id);
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        for run_id in deleted {
            publish(CommittedEvent::Deleted(run_id));
        }
        self.execution_offsets.borrow_mut().clear();
        self.metric_streams.borrow_mut().clear();
        if reclaim_pages {
            self.reclaim_deleted_pages();
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<(), String> {
        self.clear_with_cleanup(&[])
    }

    pub fn clear_with_cleanup(
        &self,
        cleanups: &[(String, crate::cleanup::Manifest)],
    ) -> Result<(), String> {
        self.clear_with_cleanup_inner(cleanups, true)
    }

    /// Commit full history deletion without running SQLite page reclamation or
    /// WAL truncation while online callers hold Run locks.
    pub(crate) fn clear_with_cleanup_deferred(
        &self,
        cleanups: &[(String, crate::cleanup::Manifest)],
    ) -> Result<(), String> {
        self.clear_with_cleanup_inner(cleanups, false)
    }

    fn clear_with_cleanup_inner(
        &self,
        cleanups: &[(String, crate::cleanup::Manifest)],
        reclaim_pages: bool,
    ) -> Result<(), String> {
        let cleared = {
            let _write_guard = store_write_guard()?;
            let tx = self
                .connection
                .unchecked_transaction()
                .map_err(|e| e.to_string())?;
            for (run_id, cleanup) in cleanups {
                self.insert_cleanup(&tx, run_id, cleanup, true)?;
                tx.execute(
                    "INSERT OR IGNORE INTO deleted_runs(run_id) VALUES(?1)",
                    [run_id],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO deleted_runs(run_id) SELECT DISTINCT run_id FROM events",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.execute("INSERT INTO workspace_selection(id,run_id) VALUES(1,NULL) ON CONFLICT(id) DO UPDATE SET run_id=NULL", [])
                .map_err(|e| e.to_string())?;
            // Include newly tombstoned Runs and provisional cleanup owners, but
            // never invalidate live accumulators belonging to another data store.
            let cleared = self.deleted_runs()?;
            tx.execute("DELETE FROM checkpoints", [])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM run_metadata", [])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM event_outbox", [])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM events", [])
                .map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM execution_logs", [])
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            cleared
        };
        for run_id in cleared {
            publish(CommittedEvent::Deleted(&run_id));
        }
        self.execution_offsets.borrow_mut().clear();
        self.metric_streams.borrow_mut().clear();
        if reclaim_pages {
            self.reclaim_deleted_pages();
        }
        Ok(())
    }

    pub(crate) fn reclaim_deleted_pages(&self) {
        self.reclaim_deleted_pages_inner(true);
    }

    /// Background-safe page reclamation using a non-blocking `PASSIVE` WAL
    /// checkpoint so concurrent readers never stall.
    pub(crate) fn reclaim_deleted_pages_passive(&self) {
        self.reclaim_deleted_pages_inner(false);
    }

    fn reclaim_deleted_pages_inner(&self, truncate_wal: bool) {
        // Best effort after the delete commits: errors must not leave callers
        // believing a committed deletion failed (or retaining stale Services).
        // rusqlite::execute_batch steps a row-producing PRAGMA only once.
        // incremental_vacuum yields after EACH reclaimed page, so consume it
        // fully. Bound work to 4096 pages (~16 MiB at the default page size)
        // to avoid a full VACUUM-sized lock alongside active Workers.
        let Ok(_write_guard) = store_write_guard() else {
            return;
        };
        if let Ok(mut statement) = self.connection.prepare("PRAGMA incremental_vacuum(4096)") {
            if let Ok(mut rows) = statement.query([]) {
                while let Ok(Some(_)) = rows.next() {}
            }
        }
        // Promote the truncation from WAL to the physical database file.
        let checkpoint = if truncate_wal {
            "PRAGMA wal_checkpoint(TRUNCATE);"
        } else {
            "PRAGMA wal_checkpoint(PASSIVE);"
        };
        let _ = self.connection.execute_batch(checkpoint);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;
    use crate::model::{Config, Graph};

    #[test]
    fn has_other_run_for_repository_recognizes_macos_case_and_unicode_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(&temp.path().join("events.sqlite")).unwrap();
        let repo = temp.path().join("Caf\u{00e9}Repo");
        std::fs::create_dir(&repo).unwrap();
        let config: Config = serde_json::from_value(serde_json::json!({
            "repository": repo,
            "model": "test/model",
        }))
        .unwrap();
        let mut state = Snapshot::default();
        state.run_id = "run-1".into();
        store
            .append(
                &mut state,
                EventKind::Created {
                    graph: Graph {
                        original_goal: "test".into(),
                        nodes: vec![],
                        edges: vec![],
                    },
                    config,
                    planning_id: None,
                    planning: None,
                },
            )
            .unwrap();
        let nfd_alias = if crate::path_identity::case_insensitive_volume(&repo) {
            temp.path().join("cafe\u{0301}repo")
        } else {
            temp.path().join("Cafe\u{0301}Repo")
        };
        assert!(store
            .has_other_run_for_repository("run-2", &nfd_alias)
            .unwrap());
        assert!(!store
            .has_other_run_for_repository("run-1", &nfd_alias)
            .unwrap());
    }
}

#[cfg(test)]
mod load_snapshot_tests {
    use super::*;
    use crate::model::{Config, Graph};

    #[test]
    fn runtime_writer_open_does_not_initialize_or_write_the_database() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("events.sqlite");
        assert!(Store::open_writer(&path).is_err());
        assert!(!path.exists());
        let primary = crate::runtime::Runtime::open_lazy(temp.path()).unwrap();
        let reader = Store::open_reader(&path).unwrap();
        let version = || reader.connection.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0)).unwrap();
        let before = version();
        let child = primary.open_run("").unwrap();
        let _cleanup = Store::open_writer(&path).unwrap();
        assert_eq!(version(), before);
        child.store.select_run(None).unwrap();
    }

    #[test]
    fn load_rejects_deleted_run_and_preserves_consistent_checkpoint_and_logs() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("events.sqlite");
        let store = Store::open(&db).unwrap();
        let reader = Store::open_reader(&db).unwrap();
        let config: Config = serde_json::from_value(serde_json::json!({
            "repository": temp.path(),
            "model": "test/model",
        }))
        .unwrap();
        let mut state = Snapshot {
            run_id: "run-snap".into(),
            ..Snapshot::default()
        };
        store
            .append(
                &mut state,
                EventKind::Created {
                    graph: Graph {
                        original_goal: "snap".into(),
                        nodes: vec![],
                        edges: vec![],
                    },
                    config,
                    planning_id: None,
                    planning: None,
                },
            )
            .unwrap();
        let loaded = reader.load("run-snap").unwrap();
        assert_eq!(loaded.run_id, "run-snap");
        assert_eq!(loaded.events.len(), 1);
        let candidates = ["missing", "run-snap"];
        assert_eq!(reader.visible_run_ids(&candidates).unwrap(), HashSet::from(["run-snap".into()]));
        store.delete_run("run-snap").unwrap();
        assert!(reader.load("run-snap").is_err());
        assert!(reader.visible_run_ids(&candidates).unwrap().is_empty());
    }
}
