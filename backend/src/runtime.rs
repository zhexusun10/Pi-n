use crate::{
    compiler::{compile, downstream},
    engine,
    model::*,
    runtime_lock::{acquire, RuntimeLock},
    store::Store,
    workspace,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

mod completion;
mod retention;
mod execution;
mod feedback;
mod messaging;
mod planning;
mod publication;
mod result;
mod slots;
mod workspaces;
mod worker;
pub use worker::{perform, perform_with_merger};
pub(crate) use result::perform_result;

#[path = "feedback_continuation.rs"]
mod feedback_continuation;
#[path = "workspace_policy.rs"]
mod workspace_policy;

/// Confirmation is tied to the completed result the user actually reviewed.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualNodeConfirmation {
    pub id: String,
    pub revision: usize,
    pub head: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualNodeRequest {
    pub node: Node,
    pub from: Option<String>,
    pub to: Option<String>,
    pub feedback: bool,
    #[serde(default)]
    pub confirmed_completed: Vec<ManualNodeConfirmation>,
}

#[derive(Clone)]
pub struct Job {
    pub execution: Execution,
    pub agent_kind: engine::AgentKind,
    /// Batch inputs are fully resolved by the scheduler, including an empty
    /// parent set when those results were already delivered into source.
    pub batch_workspaces: bool,
    pub run_id: String,
    pub parent_heads: Vec<String>,
    pub config: Config,
    pub task: String,
    pub images: Option<Vec<ImageAttachment>>,
    pub resume_execution_id: Option<String>,
    pub session_fork: Option<Execution>,
    pub feedback_workspace: Option<FeedbackWorkspace>,
    /// A previous attempt of this node already failed inside the pinned
    /// feedback source directory. Its residue (unrecorded snapshot commit or
    /// interrupted writes) belongs to this node's repair, not to a foreign
    /// mutation, so the cleanliness check may adopt it as the retry base.
    pub feedback_repair_retry: bool,
    /// The selected worktree already contains the inherited commit; do not rebuild it from refs.
    pub inherit_workspace: bool,
    /// A failed attempt with durable Prepared evidence. Its own working tree,
    /// including uncommitted files and agent commits, must not be recomposed.
    pub preserved_workspace: Option<Execution>,
    /// Physical baseline for one-time copies of files that are outside the
    /// recorded Git commit; normal project outputs are inherited through Git.
    pub copy_from_workspace: Option<String>,
    pub history_edit: bool,
    pub feedback_source: bool,
    /// Bound user turn whose delivery must be reconciled with Pi's session.
    pub feedback_delivery_id: Option<String>,
    /// First private batch of a plain-directory Run or promoted shared Run:
    /// capture the source before any preparation/handoff.
    pub materialize_source: bool,
    /// Explicit source-native ownership: adaptive shared Graph work or a
    /// post-publication follow-up. No worktree, composition or result commit.
    pub source_direct: bool,
    /// Source input for new work, or the retained prepared input when resuming
    /// a paused private writer after other branches advanced the Run baseline.
    pub expected_source_head: String,
    pub environment_input: Option<crate::environment::CompositeResult>,
    pub environment_sources: Vec<crate::environment::CompositeResult>,
    pub environment_previous: Option<crate::environment::CompositeResult>,
    pub previous_environment_launch: Option<String>,
    pub preserve_failed_environment: bool,
    /// Resume the existing Pi session through its public continuation boundary
    /// rather than sending the original task again.
    pub continuation: bool,
    /// The previous attempt never persisted a Pi conversation (an explicitly
    /// paused preparation, or a startup failure before Pi created its session).
    /// Send the initial task, but retain the selected workspace and session slot.
    pub initial_recovery: bool,
}

/// Test builds alone support actuator selection.
#[cfg(feature = "fixture")]
fn known_engine(engine: &str) -> bool {
    #[cfg(feature = "fixture")]
    if engine == crate::fixture::ENGINE {
        return true;
    }
    engine == "pi"
}

#[cfg(test)]
thread_local! {
    static REPOSITORY_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn resolve_repository(root: &Path, config: &Config) -> Result<PathBuf, String> {
    #[cfg(test)]
    REPOSITORY_RESOLUTIONS.with(|count| count.set(count.get() + 1));
    #[cfg(feature = "fixture")]
    if config.engine == crate::fixture::ENGINE {
        return crate::fixture::repository(root);
    }
    let _ = root;
    let repository = PathBuf::from(&config.repository);
    workspace::validate_binding(&repository)?;
    Ok(repository)
}

pub(crate) fn is_transient_source_change_error(error: &str) -> bool {
    error.contains("Source changed while copying project Git")
        || error.contains("Source changed while capturing its workspace")
        || error.contains("Project changed while binding its byte snapshot")
        || error.contains("Project changed while capturing SHA-256 bytes")
        || error.contains("Project hardlinks changed during capture")
        || error.contains("Workspace file changed while snapshotting:")
        || error.contains("Source changed during private block clone")
}

pub(crate) const SOURCE_SNAPSHOT_RETRY_BACKOFFS: [std::time::Duration; 4] = [
    std::time::Duration::from_millis(150),
    std::time::Duration::from_millis(300),
    std::time::Duration::from_millis(600),
    std::time::Duration::from_millis(1000),
];

pub(crate) fn sleep_interruptible(duration: std::time::Duration) -> Result<(), String> {
    let deadline = std::time::Instant::now() + duration;
    loop {
        crate::process_control::check_current_owner_stop()?;
        let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return Ok(());
        };
        if remaining.is_zero() {
            return Ok(());
        }
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(50)));
    }
}

pub(crate) fn retry_transient_source_change<T>(
    mut collect: impl FnMut() -> Result<T, String>,
    backoffs: &[std::time::Duration],
) -> Result<T, String> {
    let mut attempt = 0usize;
    loop {
        crate::process_control::check_current_owner_stop()?;
        match collect() {
            Ok(value) => return Ok(value),
            Err(error) if is_transient_source_change_error(&error) && attempt < backoffs.len() => {
                sleep_interruptible(backoffs[attempt])?;
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn snapshot_repository_scoped_with_retry(
    repository: &Path,
    exclusions: &[String],
) -> Result<String, String> {
    let mut wait_budget = crate::engine::LOCKED_SOURCE_WRITE_WAIT;
    retry_transient_source_change(
        || {
            crate::engine::wait_for_source_writers_with_budget(repository, &mut wait_budget)?;
            workspace::snapshot_repository_scoped(repository, exclusions)
        },
        &SOURCE_SNAPSHOT_RETRY_BACKOFFS,
    )
}

/// Collect (or reuse) the lazy source snapshot for a plain-directory job or
/// the first private batch after shared-source promotion. `fresh` is true when this Run has no recorded snapshot yet: the current
/// source files are force-collected then. Git work runs without the runtime
/// lock; production callers serialize it with the per-source lock.
pub(crate) fn collect_source_snapshot(
    repository: &Path,
    exclusions: &[String],
    fresh: bool,
) -> Result<String, String> {
    if fresh {
        let mut wait_budget = crate::engine::INITIAL_SOURCE_WRITE_WAIT;
        return retry_transient_source_change(
            || {
                crate::engine::wait_for_source_writers_with_budget(repository, &mut wait_budget)?;
                if workspace::is_standard_git(repository) {
                    workspace::snapshot_repository_scoped(repository, exclusions)
                } else {
                    workspace::materialize_shadow_repo(repository, exclusions)
                }
            },
            &SOURCE_SNAPSHOT_RETRY_BACKOFFS,
        );
    }
    let shadow = workspace::shadow_repo_if_exists(repository)?
        .ok_or_else(|| "临时 Git 快照不存在或已回收；请重新派发节点或开启新对话。".to_string())?;
    let git_dir = shadow.to_str().ok_or("Invalid shadow path")?;
    workspace::git(repository, &["--git-dir", git_dir, "rev-parse", "HEAD"])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoveryScope {
    AllFailed,
    InterruptedOnly,
}

/// Runtime-owned graph and completed results captured for one Planner edit.
/// The edit remains provisional, so the runtime re-evaluates it at commit.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannerRevisionContext {
    pub graph: Graph,
    pub completed_nodes: BTreeSet<String>,
    pub approved: bool,
}

impl PlannerRevisionContext {
    pub fn invalidated_completed(&self, graph: &Graph) -> Vec<String> {
        if self.completed_nodes.is_empty() {
            return Vec::new();
        }
        Runtime::revision_invalidated_between(&self.graph, graph)
            .intersection(&self.completed_nodes)
            .cloned()
            .collect()
    }

    /// Partition affected completed nodes into updated-task and original-task reruns.
    pub fn invalidated_completed_by_task(&self, graph: &Graph) -> (Vec<String>, Vec<String>) {
        self.invalidated_completed(graph)
            .into_iter()
            .partition(|id| Runtime::node_revision_changes(&self.graph, graph, id).0)
    }
}

pub(crate) struct SlotReclaimPlan {
    canonical_root: PathBuf,
    /// `(original_slot_path, parked_or_original_path)` pairs.
    retired: Vec<(PathBuf, PathBuf)>,
}

impl SlotReclaimPlan {
    pub(crate) fn execute(self) -> Result<(), String> {
        for (original, parked) in self.retired {
            crate::workspace::remove_private_git(&original)?;
            crate::workspace_state::reclaim(&original)?;
            crate::workspace_cleanup::remove_tree(&parked).map_err(|error| error.to_string())?;
        }
        crate::workspace::reclaim_orphan_git_metadata(&self.canonical_root)?;
        Ok(())
    }
}

/// Read-only projection for consumers of a Runtime. In particular, a live
/// Service cannot change `state.run_id` independently of its routing entry.
/// ```compile_fail
/// fn bypass(runtime: &mut pi_n::runtime::Runtime) {
///     runtime.state.run_id = "another".into();
/// }
/// ```
pub struct RuntimeProjection {
    pub state: Snapshot,
}

pub struct Runtime {
    pub store: Store,
    projection: RuntimeProjection,
    run_binding: Option<crate::server::RunBinding>,
    // Changes whenever the in-memory snapshot changes. The epoch prevents a
    // client from reusing a version after a backend restart.
    epoch: Uuid,
    revision: u64,
    file_changes_revision: u64,
    browser_metadata: std::cell::RefCell<Option<(String, u64, Arc<serde_json::Value>)>>,
    browser_base: Option<(String, Arc<serde_json::Value>)>,
    pub root: PathBuf,
    _lock: Arc<RuntimeLock>,
}

impl std::ops::Deref for Runtime {
    type Target = RuntimeProjection;
    fn deref(&self) -> &Self::Target {
        &self.projection
    }
}

// Unit fixtures build synthetic, detached projections field by field. This
// access is absent from the library API and never available on a live owner.
#[cfg(test)]
impl std::ops::DerefMut for Runtime {
    fn deref_mut(&mut self) -> &mut Self::Target {
        assert!(self.run_binding.is_none(), "use replace_state for a registered Run");
        &mut self.projection
    }
}

impl Runtime {
    pub fn open(root: &Path) -> Result<Self, String> {
        Self::open_with(root, true)
    }

    /// Dev-mode variant: open the store without replaying the selected Run.
    /// Long transcript logs are loaded on demand by `open_run` when a run is
    /// actually viewed, so restarting the dev backend does not pay for history
    /// that the browser is not going to display.
    pub fn open_lazy(root: &Path) -> Result<Self, String> {
        Self::open_with(root, false)
    }

    fn open_with(root: &Path, load_selected: bool) -> Result<Self, String> {
        fs::create_dir_all(root).map_err(|error| error.to_string())?;
        let lock = Arc::new(acquire(root)?);
        Self::open_primary_with_lease(root, load_selected, lock)
    }

    pub(crate) fn open_primary_with_lease(
        root: &Path,
        load_selected: bool,
        lock: Arc<RuntimeLock>,
    ) -> Result<Self, String> {
        let store = Store::open(&root.join("events.sqlite"))?;
        #[allow(unused_mut)]
        let mut state = if load_selected {
            if let Some(run) = store.selected_run()? {
                store.load(&run)?
            } else {
                Snapshot::default()
            }
        } else {
            Snapshot::default()
        };
        #[cfg(feature = "fixture")]
        if let Some(config) = state.config.as_mut() {
            if !known_engine(&config.engine) {
                config.engine = "pi".into();
            }
        }
        let mut runtime = Self {
            store,
            projection: RuntimeProjection { state },
            epoch: Uuid::new_v4(),
            revision: 0,
            browser_metadata: Default::default(),
            browser_base: None,
            file_changes_revision: 0,
            run_binding: None,
            root: root.into(),
            _lock: lock,
        };
        // The durable file-change sidecar is large on build-heavy Runs and is
        // only read on demand (`get_file_changes`); `persist_run` re-reads and
        // merges it, so opening a Run does not need to parse it up front.
        let interrupted: Vec<_> = runtime
            .state
            .executions
            .iter()
            .filter(|execution| execution.status == "running")
            .cloned()
            .collect();
        for execution in interrupted {
            runtime.emit(EventKind::Failed { node: execution.node, execution_id: Some(execution.id), output_bytes: 0, metrics: None, error: "Application stopped during this execution. Its result is not trusted; inspect and rerun with a fresh Execution Instance.".into() })?;
        }
        // A crash can record a failure before the normal finish path has
        // synchronized its retry selection. Repair that projection on open.
        runtime.sync_failed_node_models(None)?;
        runtime.recover_publication()?;
        if runtime.state.approved
            && !matches!(
                runtime.state.phase.as_str(),
                "completed" | "needs_attention" | "publication_failed" | "paused"
            )
        {
            runtime.emit(EventKind::Paused { paused: true })?;
        }
        Ok(runtime)
    }

    /// A run-scoped runtime has its own projection and scheduler but shares the
    /// database and the single-process data-directory lease with its parent.
    pub fn open_run(&self, run_id: &str) -> Result<Self, String> {
        Self::open_run_with_lease(self.root.clone(), self._lock.clone(), run_id)
    }

    pub(crate) fn weak_lease(&self) -> std::sync::Weak<RuntimeLock> {
        Arc::downgrade(&self._lock)
    }

    /// Replace a live projection only after claiming its new identity. Unscoped
    /// recovery/read runtimes never register themselves as service owners.
    pub(crate) fn replace_state(&mut self, next: Snapshot) -> Result<(), String> {
        if let Some(binding) = &mut self.run_binding {
            binding.rebind(&self.root, &next.run_id)?;
        }
        self.projection.state = next;
        Ok(())
    }

    /// Initialize a detached projection, never a registered Service.
    pub fn unbound_state_mut(&mut self) -> Result<&mut Snapshot, String> {
        if self.run_binding.is_some() {
            return Err("Cannot directly mutate a registered Run projection".into());
        }
        Ok(&mut self.projection.state)
    }

    pub(crate) fn bind(&mut self, binding: crate::server::RunBinding) {
        self.run_binding = Some(binding);
    }

    pub(crate) fn into_snapshot(self) -> Snapshot { self.projection.state }

    pub(crate) fn executions_mut(&mut self) -> impl Iterator<Item = &mut Execution> {
        let state = &mut self.projection.state;
        state.executions.iter_mut().chain(&mut state.mergers)
    }

    pub(crate) fn refresh_run_metrics(&mut self) {
        self.projection.state.run_metrics = Some(self.state.compute_run_metrics());
    }

    pub(crate) fn open_run_with_lease(
        root: PathBuf,
        lock: Arc<RuntimeLock>,
        run_id: &str,
    ) -> Result<Self, String> {
        let store = Store::open(&root.join("events.sqlite"))?;
        #[allow(unused_mut)]
        let mut state = if run_id.is_empty() {
            Snapshot::default()
        } else {
            store.load(run_id)?
        };
        #[cfg(feature = "fixture")]
        if let Some(config) = state.config.as_mut() {
            if !known_engine(&config.engine) {
                config.engine = "pi".into();
            }
        }
        let mut runtime = Self {
            store,
            projection: RuntimeProjection { state },
            epoch: Uuid::new_v4(),
            revision: 0,
            browser_metadata: Default::default(),
            browser_base: None,
            file_changes_revision: 0,
            run_binding: None,
            root,
            _lock: lock,
        };
        // Lazy sidecar hydration, as in the primary runtime above.
        let interrupted: Vec<_> = runtime
            .state
            .executions
            .iter()
            .filter(|execution| execution.status == "running")
            .cloned()
            .collect();
        for execution in interrupted {
            runtime.emit(EventKind::Failed {
                node: execution.node,
                execution_id: Some(execution.id),
                error: "Application stopped during this execution. Inspect and rerun.".into(),
                output_bytes: 0,
                metrics: None,
            })?;
        }
        runtime.sync_failed_node_models(None)?;
        runtime.recover_publication()?;
        if runtime.state.approved
            && !matches!(
                runtime.state.phase.as_str(),
                "completed" | "needs_attention" | "publication_failed" | "paused"
            )
        {
            runtime.emit(EventKind::Paused { paused: true })?;
        }
        Ok(runtime)
    }

    /// Defaults for future runs are deliberately separate from the event projection.
    pub fn save_default_config(&self, config: &Config) -> Result<(), String> {
        let mut defaults = config.clone();
        defaults.environment = None;
        let bytes = serde_json::to_vec_pretty(&defaults).map_err(|e| e.to_string())?;
        // Different Run services share this file but not their mutexes. Publish
        // a complete replacement so readers never observe a truncated setting.
        let temporary = self.root.join(format!(".config-{}.tmp", Uuid::new_v4()));
        let result = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, self.root.join("config.json"))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.map_err(|error| format!("Cannot save settings: {error}"))
    }

    /// Only an absent settings file may use the caller's initial configuration.
    /// A corrupt/unreadable file must not silently restore a stale opt-in.
    pub(crate) fn feedback_enabled(&self, fallback: bool) -> Result<bool, String> {
        let bytes = match fs::read(self.root.join("config.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(fallback),
            Err(error) => return Err(format!("Cannot read Feedback setting: {error}")),
        };
        serde_json::from_slice::<Config>(&bytes)
            .map(|config| config.feedback_enabled)
            .map_err(|error| format!("Cannot read Feedback setting: {error}"))
    }

    /// All graph ingress paths gate new routes, not retained historical work.
    fn validate_feedback_additions(
        graph: &Graph,
        previous: Option<&Graph>,
        enabled: bool,
    ) -> Result<(), String> {
        if enabled {
            return Ok(());
        }
        let retained: BTreeSet<_> = previous
            .into_iter()
            .flat_map(|old| old.edges.iter())
            .filter(|edge| edge.feedback)
            .map(|edge| (&edge.from, &edge.to))
            .collect();
        if graph
            .edges
            .iter()
            .any(|edge| edge.feedback && !retained.contains(&(&edge.from, &edge.to)))
        {
            return Err("Enable Feedback in Settings before adding a feedback edge".into());
        }
        Ok(())
    }

    pub(crate) fn validate_feedback_revision(&self, graph: &Graph) -> Result<(), String> {
        let enabled = self
            .state
            .config
            .as_ref()
            .is_some_and(|config| config.feedback_enabled);
        Self::validate_feedback_additions(graph, Some(&self.state.graph), enabled)
    }

    pub fn snapshot_version(&self) -> String {
        format!("{}:{}", self.epoch, self.revision)
    }

    /// File evidence tracks tool output independently. Ordinary transcript
    /// chunks only affect the browser snapshot, even when live metrics change.
    pub(crate) fn file_changes_version(&self) -> (Uuid, u64) {
        (self.epoch, self.file_changes_revision)
    }

    /// Repeated readers share the projection for this exact version. The HTTP
    /// layer clones/serializes it after releasing the Run mutex.
    pub(crate) fn browser_metadata(&self) -> Result<Arc<serde_json::Value>, String> {
        if let Some((run, revision, value)) = self.browser_metadata.borrow().as_ref() {
            if run == &self.state.run_id && *revision == self.revision {
                return Ok(value.clone());
            }
        }
        let value = Arc::new(crate::snapshot_view::snapshot_metadata(&self.state)?);
        *self.browser_metadata.borrow_mut() =
            Some((self.state.run_id.clone(), self.revision, value.clone()));
        Ok(value)
    }

    pub(crate) fn browser_delta_base(&self, version: &str) -> Option<Arc<serde_json::Value>> {
        self.browser_base
            .as_ref()
            .filter(|(base, _)| base == version)
            .map(|(_, value)| value.clone())
    }

    pub fn touch(&mut self) {
        self.file_changes_revision = self.file_changes_revision.wrapping_add(1);
        self.touch_browser();
    }

    fn touch_browser(&mut self) {
        if let Some((_, revision, value)) = self.browser_metadata.get_mut().take() {
            self.browser_base = Some((format!("{}:{}", self.epoch, revision), value));
        }
        self.revision = self.revision.wrapping_add(1);
        crate::server::notify_snapshot_changed(&self.state.run_id, &self.snapshot_version());
    }

    fn execution_bytes(&self, execution_id: &str) -> usize {
        self.state
            .executions
            .iter()
            .chain(&self.state.mergers)
            .find(|e| e.id == execution_id)
            .map(|e| e.output.len().max(e.output_bytes))
            .unwrap_or(0)
    }

    /// Persist the per-Run file-change summary after durable terminal
    /// events, so reopening a conversation never replays its logs for counts.
    fn persist_file_changes_if(&self, terminal: bool) {
        if !terminal {
            return;
        }
        if let Err(error) = crate::file_changes::persist_run(&self.root, &self.state.run_id) {
            eprintln!("[Pi^n] Cannot persist file-change summary: {error}");
        }
    }

    pub fn emit(&mut self, mut kind: EventKind) -> Result<(), String> {
        kind.validate_current_format()?;
        if let EventKind::Prepared { execution_id, .. } = &kind {
            if !self.shared_source_workspace()
                && self
                    .state
                    .config
                    .as_ref()
                    .and_then(|c| c.environment.as_ref())
                    .is_some()
                && self.state.executions.iter().any(|e| e.id == *execution_id)
            {
                let input = self
                    .environments()?
                    .ok_or("Missing environment store")?
                    .load_record_metadata(execution_id, "before")?;
                if self
                    .state
                    .environment_baseline
                    .as_ref()
                    .is_none_or(|baseline| baseline.domain != input.domain)
                {
                    return Err(
                        "Prepared composite evidence differs from the frozen native domain".into(),
                    );
                }
                return self.emit_outputs(vec![
                    kind.clone(),
                    EventKind::ExecutionInputRecorded {
                        execution_id: execution_id.clone(),
                        input,
                    },
                ]);
            }
        }
        if let EventKind::PublicationCompleted { head } = &kind {
            match self.publication_descriptor(head) {
                Ok(Some(descriptor)) => {
                    return self.emit_outputs(vec![EventKind::ResultPublished { descriptor }, kind])
                }
                Ok(None) => {}
                Err(error) => eprintln!(
                    "[Pi^n] Result descriptor unavailable; publishing code without it: {error}"
                ),
            }
        }
        crate::cleanup::remember_event(&self.root, &self.store, &self.state, &kind)?;
        if let EventKind::MergerFailed {
            execution_id,
            error,
            ..
        } = &kind
        {
            self.store.append(
                &mut self.projection.state,
                EventKind::Output {
                    execution_id: execution_id.clone(),
                    text: format!("\nMerger failed: {error}\n"),
                },
            )?;
        }
        let terminal = match &mut kind {
            EventKind::Failed {
                execution_id: Some(id),
                output_bytes,
                metrics,
                ..
            }
            | EventKind::MergerFinished {
                execution_id: id,
                output_bytes,
                metrics,
                ..
            }
            | EventKind::MergerFailed {
                execution_id: id,
                output_bytes,
                metrics,
                ..
            } => Some((id, output_bytes, metrics)),
            _ => None,
        };
        if let Some((id, output_bytes, metrics)) = terminal {
            *output_bytes = self.store.log_bytes(&self.state.run_id, id)?;
            if let Some(execution) = self
                .state
                .executions
                .iter()
                .chain(&self.state.mergers)
                .find(|e| e.id == *id)
            {
                *output_bytes = (*output_bytes)
                    .max(execution.output_bytes)
                    .max(execution.output.len());
                if metrics.is_none() {
                    // Restart recovery has metadata but no live buffer. Parse
                    // its committed logs once here, not during snapshot load.
                    let recovered;
                    let text = if execution.output.len() != *output_bytes {
                        recovered = self
                            .store
                            .execution_log_page(&self.state.run_id, id, 0, usize::MAX)?
                            .content;
                        &recovered
                    } else {
                        &execution.output
                    };
                    *metrics = Some(parse_execution_metrics(text, execution.started_at, now()));
                }
            }
        }
        // Snapshot watchers must refresh when a streamed record actually moves
        // the live metrics projection (usage, context, model or tool counters),
        // so session token details do not wait for the bounded watchdog poll.
        let output_target = match &kind {
            EventKind::Output { execution_id, .. } => {
                Some((execution_id.clone(), self.execution_bytes(execution_id)))
            }
            _ => None,
        };
        let terminal_target = match &kind {
            EventKind::Finished { execution_id, .. }
            | EventKind::Failed {
                execution_id: Some(execution_id),
                ..
            }
            | EventKind::MergerFinished { execution_id, .. }
            | EventKind::MergerFailed { execution_id, .. } => Some(execution_id.clone()),
            _ => None,
        };
        let persist_changes = matches!(
            &kind,
            EventKind::Finished { .. }
                | EventKind::Failed {
                    execution_id: Some(_),
                    ..
                }
                | EventKind::MergerFinished { .. }
                | EventKind::MergerFailed { .. }
                | EventKind::PublicationCompleted { .. }
        );
        let metrics_changed = self
            .store
            .append_reporting_metrics(&mut self.projection.state, kind)?;
        self.persist_file_changes_if(persist_changes);
        if let Some((execution_id, before_bytes)) = output_target {
            let after_bytes = self.execution_bytes(&execution_id);
            if (before_bytes == 0 && after_bytes > 0) || metrics_changed {
                self.touch_browser();
            } else {
                self.revision = self.revision.wrapping_add(1);
            }
            crate::server::notify_output_available(
                &self.state.run_id,
                &execution_id,
                after_bytes,
                false,
            );
        } else {
            self.touch();
            if let Some(execution_id) = terminal_target {
                let after_bytes = self.execution_bytes(&execution_id);
                crate::server::notify_output_available(
                    &self.state.run_id,
                    &execution_id,
                    after_bytes,
                    true,
                );
            }
        }
        Ok(())
    }

    pub fn emit_outputs(&mut self, events: Vec<EventKind>) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        // Batched creation/admission must preserve the same physical ownership
        // and adopted-source receipts as single-event emit before persistence.
        let mut batch_plan_type = self.state.plan_type.as_deref();
        for kind in &events {
            if let EventKind::Routed { plan_type, .. } = kind {
                batch_plan_type = Some(plan_type.as_str());
            }
            crate::cleanup::remember_event_with_plan_type(
                &self.root,
                &self.store,
                &self.state,
                kind,
                batch_plan_type,
            )?;
        }
        let mut has_non_output = false;
        let mut targets: std::collections::BTreeMap<String, (usize, bool)> =
            std::collections::BTreeMap::new();
        for kind in &events {
            match kind {
                EventKind::Output { execution_id, .. } => {
                    let before = self.execution_bytes(execution_id);
                    targets
                        .entry(execution_id.clone())
                        .or_insert((before, false));
                }
                EventKind::Finished { execution_id, .. }
                | EventKind::Failed {
                    execution_id: Some(execution_id),
                    ..
                }
                | EventKind::MergerFinished { execution_id, .. }
                | EventKind::MergerFailed { execution_id, .. } => {
                    has_non_output = true;
                    let before = self.execution_bytes(execution_id);
                    targets
                        .entry(execution_id.clone())
                        .or_insert((before, false))
                        .1 = true;
                }
                _ => {
                    has_non_output = true;
                }
            }
        }
        let persist_changes = events.iter().any(|kind| {
            matches!(
                kind,
                EventKind::Finished { .. }
                    | EventKind::Failed {
                        execution_id: Some(_),
                        ..
                    }
                    | EventKind::MergerFinished { .. }
                    | EventKind::MergerFailed { .. }
                    | EventKind::PublicationCompleted { .. }
            )
        });
        let metrics_changed = self
            .store
            .append_batch_reporting_metrics(&mut self.projection.state, events)?;
        self.persist_file_changes_if(persist_changes);
        let mut crossed_zero = false;
        let mut notifications = Vec::with_capacity(targets.len());
        for (execution_id, (before_bytes, settled)) in targets {
            let after_bytes = self.execution_bytes(&execution_id);
            if before_bytes == 0 && after_bytes > 0 {
                crossed_zero = true;
            }
            notifications.push((execution_id, after_bytes, settled));
        }
        if has_non_output {
            self.touch();
        } else if crossed_zero || metrics_changed {
            self.touch_browser();
        } else {
            self.revision = self.revision.wrapping_add(1);
        }
        for (execution_id, after_bytes, settled) in notifications {
            crate::server::notify_output_available(
                &self.state.run_id,
                &execution_id,
                after_bytes,
                settled,
            );
        }
        Ok(())
    }

    pub(crate) fn result_writer_active(&self) -> bool {
        self.state.phase == "launching_result"
            || self.state.result_execution.as_ref().is_some_and(|e| e.status == "running")
    }

    pub fn active(&self) -> bool {
        matches!(self.state.phase.as_str(), "publishing" | "merging")
            || self.result_writer_active()
            || self
                .state
                .nodes
                .values()
                .any(|node| node.status == "running")
            || self
                .state
                .mergers
                .iter()
                .any(|merger| merger.status == "running")
    }

    /// Resolved source binding of the current Run, when it has one.
    pub(crate) fn source_repository(&self) -> Result<Option<PathBuf>, String> {
        match self.state.effective_config() {
            Some(config) => Ok(Some(resolve_repository(&self.root, &config)?)),
            None => Ok(None),
        }
    }

    /// A plain-directory Run has no source snapshot until its first node
    /// dispatch. A pre-existing shared snapshot is still re-collected so
    /// Planner writes made after another Run's snapshot are included.
    pub(crate) fn job_source_is_fresh(&self, repository: &Path) -> Result<bool, String> {
        Ok(self.latest_source_head().is_empty()
            || workspace::shadow_repo_if_exists(repository)?.is_none())
    }

    /// Record ownership, the one-time `SourceSnapshotted` event and the
    /// resolved base on the Job. Must be called after the (lock-free) Git
    /// collection; it only needs a short runtime lock.
    pub(crate) fn record_job_source(
        &mut self,
        job: &mut Job,
        repository: &Path,
        head: &str,
    ) -> Result<(), String> {
        let name = workspace::shadow_repo_dir(repository)?
            .file_name()
            .ok_or("Invalid shadow directory")?
            .to_string_lossy()
            .into_owned();
        self.store.remember_cleanup_targets(
            &job.run_id,
            &BTreeSet::from([crate::cleanup::Target::Shadow {
                root: workspace::data_root(),
                name,
                source: Some(
                    crate::path_identity::actual_path(&repository).unwrap_or_else(|_| {
                        repository
                            .canonicalize()
                            .unwrap_or_else(|_| repository.to_path_buf())
                    }),
                ),
            }]),
        )?;
        if head != self.latest_source_head() {
            self.emit(EventKind::SourceSnapshotted {
                head: head.to_string(),
            })?;
        }
        let source_based =
            job.execution.before.is_empty() || job.execution.before == job.expected_source_head;
        job.expected_source_head = head.to_string();
        // A history edit or feedback repair pins its own base (the anchor or the
        // feedback source). `Started` clears `node.edit_execution_id` during
        // dispatch, so consult the immutable Job flags instead.
        let pinned = job.history_edit || job.feedback_workspace.is_some();
        if (!pinned && source_based) || job.execution.before.is_empty() {
            job.execution.before = head.to_string();
        }
        job.materialize_source = false;
        Ok(())
    }

    /// Convenience entry for tests: collect and record in one step.
    #[cfg(test)]
    pub(crate) fn attach_job_source(
        &mut self,
        job: &mut Job,
        exclusions: &[String],
    ) -> Result<String, String> {
        let repository = resolve_repository(&self.root, &job.config)?;
        let fresh = self.job_source_is_fresh(&repository)?;
        let head = collect_source_snapshot(&repository, exclusions, fresh)?;
        self.record_job_source(job, &repository, &head)?;
        Ok(head)
    }

    /// Safe without another Run's runtime mutex: deleted IDs cannot be reused,
    /// and stale writers are rejected by the store's deletion tombstones.
    pub fn retry_deleted_cleanups(&self) -> Result<(), String> {
        for task in self.store.pending_cleanups()? {
            if task.manifest.sequence.is_none() {
                if let Err(error) = crate::cleanup::attempt(&self.root, &self.store, &task) {
                    eprintln!("[Pi^n] Pending cleanup {}: {error}", task.run_id);
                }
            }
        }
        Ok(())
    }

    pub fn reset_workspace(&mut self) -> Result<Snapshot, String> {
        if self.active() {
            return Err("Pause and wait for the current executions to finish first".into());
        }
        self.cleanup_worktrees()?;
        self.store.select_run(None)?;
        self.replace_state(Snapshot {
            config: self.state.config.clone(),
            ..Snapshot::default()
        })?;
        self.touch();
        Ok(self.state.clone())
    }

    fn is_run_active(state: &Snapshot) -> bool {
        matches!(
            state.phase.as_str(),
            "planning" | "publishing" | "merging" | "launching_result"
        ) || state.nodes.values().any(|node| node.status == "running")
            || state
                .mergers
                .iter()
                .any(|merger| merger.status == "running")
            || state
                .result_execution
                .as_ref()
                .is_some_and(|result| result.status == "running")
    }

    pub fn clear_history(&mut self) -> Result<(), String> {
        self.clear_history_deferred()?;
        self.store.reclaim_deleted_pages();
        if let Err(error) = self.retry_deleted_cleanups() {
            eprintln!("[Pi^n] History cleared; filesystem cleanup remains queued: {error}");
        }
        Ok(())
    }

    /// Online callers commit deletion under the Run locks, then let the
    /// maintenance worker remove files without blocking API requests.
    pub(crate) fn clear_history_deferred(&mut self) -> Result<(), String> {
        if self.active() {
            return Err("Pause and wait for the current executions to finish first".into());
        }
        let mut cleanups = Vec::new();
        for run_id in self.store.runs()? {
            let stored;
            let state = if run_id == self.state.run_id {
                &self.state
            } else {
                stored = self.store.load(&run_id)?;
                &stored
            };
            if Self::is_run_active(state) {
                return Err("Cannot clear history while another Run is active; reopen interrupted Runs first".into());
            }
            cleanups.push((
                run_id,
                crate::cleanup::manifest(&self.root, &self.store, state, true)?,
            ));
        }
        // Validate every directory first, then atomically transfer ownership to
        // the cleanup queue with deletion. Filesystem failure cannot orphan it.
        self.store.clear_with_cleanup_deferred(&cleanups)?;
        self.replace_state(Snapshot {
            config: self.state.config.clone(),
            ..Snapshot::default()
        })?;
        self.touch();
        Ok(())
    }

    pub fn delete_run(&mut self, run_id: &str) -> Result<(), String> {
        self.delete_runs(&[run_id.to_owned()])
    }

    pub fn delete_runs(&mut self, run_ids: &[String]) -> Result<(), String> {
        self.delete_runs_deferred(run_ids)?;
        self.store.reclaim_deleted_pages();
        // Logical deletion has committed. Filesystem failures remain retryable
        // without making the browser retain a conversation that no longer exists.
        for run_id in run_ids {
            if let Err(error) = self.retry_cleanup(run_id) {
                eprintln!(
                    "[Pi^n] Run {run_id} deleted; filesystem cleanup remains queued: {error}"
                );
            }
        }
        Ok(())
    }

    /// Persist cleanup ownership atomically with deletion, but do no recursive
    /// filesystem cleanup while the server holds one or more Run locks.
    pub(crate) fn delete_runs_deferred(&mut self, run_ids: &[String]) -> Result<(), String> {
        let mut cleanups = Vec::new();
        for run_id in run_ids {
            let stored;
            let target = if self.state.run_id == *run_id {
                &self.state
            } else {
                stored = self.store.load(run_id)?;
                &stored
            };
            if Self::is_run_active(target) {
                return Err("Cannot delete a running execution".into());
            }
            cleanups.push((
                run_id.clone(),
                crate::cleanup::manifest(&self.root, &self.store, target, true)?,
            ));
        }
        // Validate the whole batch before either SQL deletion or filesystem I/O.
        self.store.delete_runs_with_cleanup_deferred(&cleanups)?;
        self.forget_deleted_runs(run_ids)
    }

    pub(crate) fn forget_deleted_runs(&mut self, run_ids: &[String]) -> Result<(), String> {
        if run_ids.contains(&self.state.run_id) {
            self.replace_state(Snapshot {
                config: self.state.config.clone(),
                ..Snapshot::default()
            })?;
            self.touch();
        }
        Ok(())
    }

    pub fn load_run(&mut self, run_id: &str) -> Result<Snapshot, String> {
        if self.active() {
            return Err("Pause and wait for the current executions to finish first".into());
        }
        #[allow(unused_mut)]
        let mut state = self.store.load(run_id)?;
        #[cfg(feature = "fixture")]
        if let Some(config) = state.config.as_mut() {
            if !known_engine(&config.engine) {
                config.engine = "pi".into();
            }
        }
        let interrupted: Vec<_> = state
            .executions
            .iter()
            .filter(|execution| execution.status == "running")
            .cloned()
            .collect();
        let select = || self.store.select_run(Some(run_id));
        if let Some(binding) = &mut self.run_binding {
            binding.rebind_after(&self.root, &state.run_id, select)?;
        } else {
            select()?;
        }
        self.projection.state = state;
        self.touch();
        for execution in interrupted {
            self.emit(EventKind::Failed {
                node: execution.node,
                execution_id: Some(execution.id),
                error: "Application stopped during this execution. Its result is not trusted; inspect and rerun with a fresh Execution Instance.".into(),
                output_bytes: 0,
                metrics: None,
            })?;
        }
        self.sync_failed_node_models(None)?;
        self.recover_publication()?;
        if self.state.approved
            && !matches!(
                self.state.phase.as_str(),
                "completed" | "needs_attention" | "publication_failed" | "paused"
            )
        {
            self.emit(EventKind::Paused { paused: true })?;
        }
        Ok(self.state.clone())
    }

    pub fn create(&mut self, graph: Graph, config: Config) -> Result<(), String> {
        self.create_with_planning(graph, config, None, None)
    }

    pub fn create_with_planning(
        &mut self,
        graph: Graph,
        config: Config,
        planning_id: Option<String>,
        planning: Option<crate::model::PlanningSummary>,
    ) -> Result<(), String> {
        if self.active() {
            return Err("Pause and wait for the current executions to finish first".into());
        }
        let mut config = config;
        let completing_planning = self.state.phase == "planning"
            && planning_id.is_some()
            && self.state.planning_id == planning_id;
        config.feedback_enabled = if completing_planning {
            self.state
                .config
                .as_ref()
                .map(|frozen| frozen.feedback_enabled)
                .unwrap_or(config.feedback_enabled)
        } else {
            self.feedback_enabled(config.feedback_enabled)?
        };
        Self::validate_feedback_additions(&graph, None, config.feedback_enabled)?;
        compile(&graph, true)
            .map_err(|errors| serde_json::to_string(&errors).unwrap_or_default())?;
        #[cfg(feature = "fixture")]
        if !known_engine(&config.engine) {
            return Err("Unknown test actuator".into());
        }
        config.max_feedback = config.max_feedback.min(MAX_FEEDBACK);
        // max_parallel = 0 uses DEFAULT_MAX_PARALLEL; positive values are capped at MAX_GRAPH_NODE_WORKERS.
        config.max_parallel = config.max_parallel.min(MAX_GRAPH_NODE_WORKERS);
        #[cfg(feature = "fixture")]
        if config.engine == "pi" && config.pi_command.trim().is_empty() {
            return Err("Test process command is required".into());
        }
        if !completing_planning {
            let run_id = if self.state.events.is_empty() && !self.state.run_id.is_empty() {
                self.state.run_id.clone()
            } else {
                Uuid::new_v4().to_string()
            };
            self.replace_state(Snapshot {
                run_id,
                ..Snapshot::default()
            })?;
            self.touch();
        }
        // Production workspace admission is resolved by Rust after planning;
        // it is not a frontend environment choice.
        let automatic = config.environment.is_none() && !cfg!(feature = "fixture");
        let mut attachment_texts = vec![graph.original_goal.as_str()];
        attachment_texts.extend(graph.nodes.iter().map(|node| node.task.as_str()));
        crate::attachment_inputs::adopt_for_run(
            &self.root,
            &self.store,
            &self.state.run_id,
            &attachment_texts,
        )?;
        let mut events = vec![
            EventKind::Created {
                graph,
                config,
                planning_id,
                planning,
            },
            // Enable batch policy; no workspace is allocated before dispatch.
            EventKind::WorkspaceIsolationSelected { isolated: false },
        ];
        if automatic {
            events.push(EventKind::EnvironmentPolicyRequested);
        }
        self.emit_outputs(events)?;
        self.store.select_run(Some(&self.state.run_id))
    }

    pub fn set_route(&mut self, plan_type: &str) -> Result<(), String> {
        self.set_route_with_images(plan_type, None)
    }

    pub fn set_route_with_images(
        &mut self,
        plan_type: &str,
        images: Option<Vec<ImageAttachment>>,
    ) -> Result<(), String> {
        let valid_phase = self.state.phase == "awaiting_approval"
            || (plan_type == "graph"
                && !self.state.approved
                && self.state.graph.nodes.is_empty()
                && self.state.phase == "completed");
        if !valid_phase
            || !matches!(plan_type, "serial" | "graph")
            || (plan_type == "serial"
                && !(self.state.graph.nodes.len() == 1 && self.state.graph.nodes[0].id == "task"))
        {
            return Err("Invalid execution route or routing phase".into());
        }
        #[cfg(not(feature = "fixture"))]
        if plan_type == "graph" && self.state.isolated_workspaces.is_none() {
            crate::native::require_graph_execution()?;
        }
        let images = images.filter(|imgs| !imgs.is_empty());
        if self.state.plan_type.as_deref() == Some(plan_type) && images.is_none() {
            return Ok(());
        }
        self.emit(EventKind::Routed {
            plan_type: plan_type.into(),
            images,
        })
    }

    pub(crate) fn is_serial(&self) -> bool {
        self.state.plan_type.as_deref() == Some("serial")
    }

    fn uses_legacy_file_channel(&self) -> bool {
        self.state.nodes.values().any(|node| {
            node.result
                .as_ref()
                .is_some_and(|result| !result.resource_refs.is_empty())
        }) || self.state.executions.iter().any(|execution| {
            execution
                .input
                .as_ref()
                .is_some_and(|result| !result.resource_refs.is_empty())
                || execution
                    .result
                    .as_ref()
                    .is_some_and(|result| !result.resource_refs.is_empty())
        }) || self
            .state
            .published_result
            .as_ref()
            .is_some_and(|descriptor| !descriptor.result.resource_refs.is_empty())
    }

    fn legacy_file_channel_error(&self) -> String {
        "Unsupported workspace file format; start a new Run".into()
    }

    fn require_current_file_contract(&self) -> Result<(), String> {
        if self.uses_legacy_file_channel() {
            Err(self.legacy_file_channel_error())
        } else {
            Ok(())
        }
    }

    /// Approval stays immutable; later Planner writes/publications advance the
    /// inputs of future jobs without replacing an in-flight node's workspace.
    pub(crate) fn latest_source_head(&self) -> &str {
        self.state
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                EventKind::GraphRevised {
                    source_head: Some(head),
                    ..
                }
                | EventKind::ManualGraphRevised {
                    source_head: Some(head),
                    ..
                }
                | EventKind::SourceSnapshotted { head }
                | EventKind::PublicationCompleted { head } => Some(head.as_str()),
                // New private batches capture current source after the prior
                // handoff. A suspended batch retains its original baseline:
                // source edits during a pause must not change prepared inputs.
                EventKind::ExecutionBatchStarted {
                    isolated: true,
                    resumed: false,
                    ..
                } => Some(""),
                EventKind::Approved { base } => Some(base.as_str()),
                _ => None,
            })
            .unwrap_or_else(|| {
                self.state
                    .published_head
                    .as_deref()
                    .unwrap_or(&self.state.base)
            })
    }

    pub(crate) fn exclusions(&self) -> Result<Vec<String>, String> {
        let Some(store) = self.environments()? else {
            return Ok(Vec::new());
        };
        let mut paths = self
            .state
            .config
            .as_ref()
            .and_then(|c| c.environment.as_ref())
            .map(|e| e.exclusions())
            .unwrap_or_default();
        let refs = self
            .state
            .executions
            .iter()
            .flat_map(|execution| [execution.input.as_ref(), execution.result.as_ref()])
            .flatten()
            .chain(
                self.state
                    .nodes
                    .values()
                    .filter_map(|node| node.result.as_ref()),
            )
            .chain(
                self.state
                    .published_result
                    .as_ref()
                    .map(|descriptor| &descriptor.result),
            );
        for input in refs {
            paths.extend(store.exclusions(&input.launch_ref)?);
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    fn environments(&self) -> Result<Option<crate::environment::Environments>, String> {
        self.state
            .config
            .as_ref()
            .and_then(|c| c.environment.as_ref())
            .map(|config| {
                crate::environment::Environments::new(&self.root, &self.state.run_id, config)
            })
            .transpose()
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;

#[cfg(all(test, feature = "fixture"))]
#[path = "feedback_settings_tests.rs"]
mod feedback_settings_tests;

#[cfg(test)]
mod source_snapshot_retry_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn retries_transient_source_change_until_success() {
        let attempts = AtomicUsize::new(0);
        let result = retry_transient_source_change(
            || {
                let n = attempts.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    Err("Source changed while copying project Git (foo.txt modified); original data retained, retry preparation".into())
                } else {
                    Ok("deadbeef".to_string())
                }
            },
            &[Duration::from_millis(1), Duration::from_millis(1)],
        );
        assert_eq!(result.unwrap(), "deadbeef");
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn fails_immediately_on_non_transient_error_and_stops_after_budget() {
        let non_transient_attempts = AtomicUsize::new(0);
        let err = retry_transient_source_change(
            || {
                non_transient_attempts.fetch_add(1, Ordering::SeqCst);
                Err::<String, String>("Unresolved merge conflicts remain".into())
            },
            &[Duration::from_millis(1), Duration::from_millis(1)],
        )
        .unwrap_err();
        assert_eq!(err, "Unresolved merge conflicts remain");
        assert_eq!(non_transient_attempts.load(Ordering::SeqCst), 1);

        let exhausted_attempts = AtomicUsize::new(0);
        let err = retry_transient_source_change(
            || {
                exhausted_attempts.fetch_add(1, Ordering::SeqCst);
                Err::<String, String>(
                    "Source changed while capturing its workspace; retry preparation".into(),
                )
            },
            &[Duration::from_millis(1), Duration::from_millis(1)],
        )
        .unwrap_err();
        assert!(err.contains("Source changed while capturing its workspace"));
        assert_eq!(exhausted_attempts.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn recognizes_all_transient_source_capture_errors() {
        for message in [
            "Source changed while copying project Git (foo.txt modified)",
            "Source changed while capturing its workspace; retry preparation",
            "Project changed while binding its byte snapshot (a.txt disappeared); retry preparation",
            "Project changed while capturing SHA-256 bytes",
            "Project hardlinks changed during capture",
            "Workspace file changed while snapshotting: /tmp/a.txt",
            "Source changed during private block clone",
        ] {
            assert!(
                is_transient_source_change_error(message),
                "expected transient error: {message}"
            );
        }
        assert!(!is_transient_source_change_error(
            "Unresolved merge conflicts remain"
        ));
    }
}
