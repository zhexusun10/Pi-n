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
    automatic: bool,
    policy: Option<EnvironmentConfig>,
    has_baseline: bool,
}

type Events = Result<Vec<EventKind>, String>;

// Only the freshly allocated UUID manifest belongs to this preparation. Blobs
// and launch records are content-addressed and may be shared with older inputs.
struct ProvisionalVersion {
    root: PathBuf,
    path: PathBuf,
    id: String,
}

impl Request {
    fn execute(&self, provisional: &mut Option<ProvisionalVersion>) -> Events {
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
        }
        Ok(events)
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
    provisional: Option<ProvisionalVersion>,
}

impl BatchPreflight {
    pub(super) fn inline() -> Self {
        Self {
            stage: Stage::Inline,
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

impl Runtime {
    /// None means yield before reserving *any* batch, slot or Started event.
    /// The next pass must reach the same policy decision on the live snapshot.
    pub(super) fn private_environment_events(
        &self,
        repository: &Path,
        mode: DispatchMode,
        new_batch: bool,
        slot: &mut BatchPreflight,
    ) -> Result<Option<Vec<EventKind>>, String> {
        let config = self.state.config.as_ref().ok_or("Missing config")?;
        let automatic = config.environment.is_none() && self.state.environment_policy.is_some();
        let has_baseline = self.state.environment_baseline.is_some();
        let check_native = new_batch && !cfg!(feature = "fixture");
        if !check_native && !automatic && (config.environment.is_none() || has_baseline) {
            return Ok(Some(Vec::new()));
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
            automatic,
            policy: config.environment.clone(),
            has_baseline,
        };
        if matches!(slot.stage, Stage::Inline) {
            return request.execute(&mut slot.provisional).map(Some);
        }
        if let Stage::Prepared(previous, result) = std::mem::take(&mut slot.stage) {
            if request == *previous {
                return result.map(Some);
            }
        }
        slot.stage = Stage::Requested(Box::new(request));
        Ok(None)
    }
}
