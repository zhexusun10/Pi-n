//! Two-pass private batch admission. The driver owns one slot, not a Run lock
//! or a Planner gate, while checking the host and building native inputs.
use super::*;
use crate::environment::{EnvironmentConfig, Environments};

#[derive(PartialEq, Eq)]
struct Request {
    root: PathBuf,
    run: String,
    epoch: Uuid,
    planning_id: Option<String>,
    sequence: Option<i64>,
    repository: PathBuf,
    // A path can be rebound, or acquire/lose Git metadata, without a Run event.
    directory_id: u128,
    git_marker: bool,
    mode: DispatchMode,
    new_batch: bool,
    worktrees: PathBuf,
    head: String,
    capture: bool,
    // DAG dispatch seals each source epoch before starting any worker.
    // Legacy private batches retain lazy materialization.
    pin_exclusions: Option<Vec<String>>,
    inputs: disk::Inputs,
    automatic: bool,
    policy: Option<EnvironmentConfig>,
    has_baseline: bool,
}

enum Prepared {
    Ready(Vec<EventKind>, disk::Budget, Option<String>),
    Deferred(disk::Shortage),
}

type Events = Result<Prepared, String>;

// Only the freshly allocated UUID manifest belongs to this preparation. Blobs
// and launch records are content-addressed and may be shared with older inputs.
struct ProvisionalVersion {
    root: PathBuf,
    path: PathBuf,
    id: String,
}

impl Request {
    fn execute(&self, provisional: &mut Option<ProvisionalVersion>) -> Events {
        let estimate = match disk::Estimate::measure(
            &self.repository,
            self.worktrees.clone(),
            &self.head,
            self.capture,
            &self.inputs,
        ) {
            Ok(estimate) => estimate,
            Err(shortage) => return Ok(Prepared::Deferred(shortage)),
        };
        let mut budget = match estimate.reserve() {
            Ok(budget) => budget,
            Err(shortage) => return Ok(Prepared::Deferred(shortage)),
        };
        #[cfg(not(feature = "fixture"))]
        if self.new_batch {
            crate::native::require_graph_execution()?;
        }
        let mut events = Vec::new();
        let resolved;
        let policy = if self.automatic {
            let (environment, reason) =
                crate::environment_automatic::resolve(&self.repository, false)?;
            events.push(EventKind::EnvironmentPolicyResolved {
                environment: environment.clone(),
                reason,
            });
            resolved = environment;
            resolved.as_ref()
        } else {
            self.policy.as_ref()
        };
        if let Some(policy) = policy.filter(|_| !self.has_baseline) {
            let store = Environments::new(&self.root, &self.run, policy)?;
            let result = store.initialize(&self.repository)?;
            *provisional = Some(ProvisionalVersion {
                root: self.root.clone(),
                path: store.files.version_path(&result.environment_ref)?,
                id: result.environment_ref.clone(),
            });
            events.push(EventKind::EnvironmentInitialized { result });
            // Baseline commands can take minutes and consume space on either
            // volume. Refresh the free-space sample without rescanning source.
            drop(budget);
            budget = match estimate.reserve() {
                Ok(budget) => budget,
                Err(shortage) => return Ok(Prepared::Deferred(shortage)),
            };
        }
        let pinned_source = if let Some(exclusions) = &self.pin_exclusions {
            let mut paths = exclusions.clone();
            if let Some(policy) = policy {
                paths.extend(policy.exclusions());
                paths.sort();
                paths.dedup();
            }
            let lock = source_lock(&self.repository)?;
            let _guard = lock.lock().map_err(|e| e.to_string())?;
            Some(collect_source_snapshot(&self.repository, &paths, true)?)
        } else {
            None
        };
        Ok(Prepared::Ready(events, budget, pinned_source))
    }
}

#[derive(Default)]
enum Stage {
    #[default]
    Idle,
    Inline,
    Requested(Box<Request>),
    Prepared(Box<Request>, Events),
}

#[derive(Default)]
pub(crate) struct BatchPreflight {
    stage: Stage,
    pub(super) budget: Option<disk::Budget>,
    pub(super) pinned_source: Option<String>,
    provisional: Option<ProvisionalVersion>,
}

impl BatchPreflight {
    pub(super) fn inline() -> Self {
        Self {
            stage: Stage::Inline,
            budget: None,
            pinned_source: None,
            provisional: None,
        }
    }

    pub(super) fn confirm_baseline(&mut self, state: &Snapshot) {
        if let (Some(pending), Some(baseline)) = (&self.provisional, &state.environment_baseline) {
            if pending.id == baseline.environment_ref {
                self.provisional = None;
            }
        }
    }

    fn discard_unclaimed(&mut self) {
        self.budget = None;
        self.pinned_source = None;
        let Some(version) = self.provisional.take() else {
            return;
        };
        let result = crate::path_safety::real_child_path(&version.root, &version.path, true)
            .and_then(|path| match path {
                Some(path) => fs::remove_file(path).map_err(|e| e.to_string()),
                None => Ok(()),
            });
        if let Err(error) = result {
            eprintln!(
                "Cannot discard provisional environment version {}: {error}",
                version.id
            );
        }
    }

    /// Called outside both locks. A result not claimed on the very next pass
    /// (e.g. because the Run paused) is discarded, including stale errors.
    pub(crate) fn run_pending(&mut self) -> bool {
        self.discard_unclaimed();
        let Stage::Requested(request) = std::mem::take(&mut self.stage) else {
            return false;
        };
        let started = std::time::Instant::now();
        let result = request.execute(&mut self.provisional);
        if trace_enabled() {
            eprintln!(
                "[Pi^n] [Dispatch] run={} preflight_us={} ok={}",
                request.run,
                started.elapsed().as_micros(),
                result.is_ok()
            );
        }
        self.stage = Stage::Prepared(request, result);
        true
    }
}

impl Drop for BatchPreflight {
    fn drop(&mut self) {
        // A panic after SQLite COMMIT but before projection is ambiguous.
        // Leave those files to ordinary reachability-based cleanup.
        if !std::thread::panicking() {
            self.discard_unclaimed();
        }
    }
}

pub(super) enum Availability {
    Pending,
    Ready(Vec<EventKind>),
    SharedOnly,
}

impl Runtime {
    /// Pending means yield before reserving any batch, slot or Started event.
    /// The next pass must reach the same policy decision on the live snapshot.
    pub(super) fn private_environment_events(
        &mut self,
        repository: &Path,
        mode: DispatchMode,
        new_batch: bool,
        ready: &[Node],
        alternatives: &[Node],
        planned_private: Option<&BTreeSet<String>>,
        slot: &mut BatchPreflight,
    ) -> Result<Availability, String> {
        let config = self.state.config.as_ref().ok_or("Missing config")?;
        let automatic = config.environment.is_none()
            && self.state.environment_policy.is_some()
            && (planned_private.is_none() || new_batch);
        let has_baseline = self.state.environment_baseline.is_some();
        let head = if new_batch {
            ""
        } else {
            self.latest_source_head()
        };
        // Immediate refills race the first worker's source capture. Wait for
        // the pinned tree rather than scanning the same project a second time.
        if !new_batch && head.is_empty() && !self.disk_permits.is_empty() {
            return Ok(Availability::Pending);
        }
        let metadata = fs::metadata(repository).map_err(|e| e.to_string())?;
        let request = Request {
            root: self.root.clone(),
            run: self.state.run_id.clone(),
            epoch: self.epoch,
            planning_id: self.state.planning_id.clone(),
            // Pause/Resume can return to the same apparent state. Keep the
            // durable fence, but do not restart a slow probe for every usage
            // update from the same Planner turn or a conversation rename.
            sequence: self
                .state
                .events
                .iter()
                .rev()
                .find(|event| {
                    !matches!(
                        event.kind,
                        EventKind::PlannerTurnProgress { .. }
                            | EventKind::ConversationRenamed { .. }
                    )
                })
                .map(|event| event.sequence),
            repository: repository.to_owned(),
            directory_id: crate::workspace_metadata::file_identity(repository, &metadata)?.0,
            git_marker: repository
                .join(".git")
                .try_exists()
                .map_err(|e| e.to_string())?,
            mode,
            new_batch,
            worktrees: self.run_workspace_root(),
            head: head.to_owned(),
            capture: head.is_empty() && (!self.active() || planned_private.is_some()),
            pin_exclusions: if new_batch && planned_private.is_some() {
                Some(self.exclusions()?)
            } else {
                None
            },
            inputs: disk::Inputs::for_batch(self, ready, alternatives, planned_private),
            automatic,
            policy: config.environment.clone(),
            has_baseline,
        };
        let result = match std::mem::take(&mut slot.stage) {
            Stage::Inline => request.execute(&mut slot.provisional)?,
            Stage::Prepared(previous, result) if request == *previous => result?,
            _ => {
                slot.stage = Stage::Requested(Box::new(request));
                return Ok(Availability::Pending);
            }
        };
        match result {
            Prepared::Ready(events, budget, pinned_source) => {
                slot.budget = Some(budget);
                slot.pinned_source = pinned_source;
                Ok(Availability::Ready(events))
            }
            Prepared::Deferred(_)
                if planned_private.is_some_and(|ids| {
                    ready
                        .iter()
                        .chain(alternatives)
                        .any(|node| !ids.contains(&node.id))
                }) =>
            {
                Ok(Availability::SharedOnly)
            }
            Prepared::Deferred(shortage) => {
                // Let active siblings drain and release their reservations.
                // Never switch a private node to source to fit the budget.
                if !self.active() {
                    self.emit(shortage.event())?;
                }
                Ok(Availability::Pending)
            }
        }
    }
}
