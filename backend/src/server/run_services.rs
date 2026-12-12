//! Run identity, service lookup and lifetime.
use super::{transcript, Service};
use crate::{runtime::Runtime, runtime_lock::RuntimeLock, store::Store};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, Condvar, Mutex, OnceLock, RwLock, TryLockError, Weak},
};

pub(super) type RunServiceMap = HashMap<PathBuf, HashMap<String, Weak<Service>>>;
type HotServiceQueue = std::collections::VecDeque<(PathBuf, String, Arc<Service>)>;
pub(super) static RUN_SERVICES: OnceLock<Mutex<RunServiceMap>> = OnceLock::new();
// Active workers own their services; pin only two historical projections.
pub(super) static HOT_SERVICES: OnceLock<Mutex<HotServiceQueue>> = OnceLock::new();

#[derive(Clone)]
struct LookupContext {
    root: PathBuf,
    lease: Weak<RuntimeLock>,
    construction: Arc<RwLock<()>>,
}
type Contexts = HashMap<usize, (Weak<Service>, LookupContext)>;
static CONTEXTS: OnceLock<Mutex<Contexts>> = OnceLock::new();

fn known_context(service: &Arc<Service>) -> Option<LookupContext> {
    let contexts = CONTEXTS.get()?.lock().ok()?;
    let (owner, context) = contexts.get(&(Arc::as_ptr(service) as usize))?;
    owner
        .ptr_eq(&Arc::downgrade(service))
        .then(|| context.clone())
}

pub(super) fn known_service_root(service: &Arc<Service>) -> Option<PathBuf> {
    known_context(service).map(|context| context.root)
}

fn lookup_lock(root: &Path, id: &str) -> Result<Arc<Mutex<()>>, String> {
    type Locks = HashMap<(PathBuf, String), Weak<Mutex<()>>>;
    static LOCKS: OnceLock<Mutex<Locks>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    locks.retain(|_, weak| weak.strong_count() > 0);
    let entry = locks.entry((root.to_owned(), id.to_owned())).or_default();
    Ok(entry.upgrade().unwrap_or_else(|| {
        let lock = Arc::new(Mutex::new(()));
        *entry = Arc::downgrade(&lock);
        lock
    }))
}

/// Kept in the Runtime, so identity transitions publish to the index while
/// still holding the projection lock, before the new ID can become durable.
pub(crate) struct RunBinding {
    owner: Weak<Service>,
    id: String,
}

impl RunBinding {
    pub(crate) fn rebind(&mut self, root: &Path, next: &str) -> Result<(), String> {
        self.rebind_after(root, next, || Ok(()))
    }

    pub(crate) fn rebind_after(
        &mut self,
        root: &Path,
        next: &str,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        if self.id == next {
            return commit();
        }
        // Construction/replay reserves just its target. Never wait behind it
        // with a live Runtime locked, or behind an unrelated projection.
        if next.is_empty() {
            commit()?;
            return self.publish(root, next);
        }
        let reservation = lookup_lock(root, next)?;
        let _guard = reservation.try_lock().map_err(lookup_contention)?;
        if indexed(root, next)?.is_some_and(|other| !self.owner.ptr_eq(&Arc::downgrade(&other))) {
            return Err("Run already has another live owner".into());
        }
        // The reservation excludes other claimants without holding the global
        // index across SQLite. A failed selection leaves both identities alone.
        commit()?;
        self.publish(root, next)
    }

    // Caller owns the target reservation (or is only releasing an identity).
    fn publish(&mut self, root: &Path, next: &str) -> Result<(), String> {
        let mut registry = RUN_SERVICES
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| e.to_string())?;
        let runs = registry.entry(root.to_owned()).or_default();
        runs.retain(|_, owner| owner.strong_count() > 0);
        if runs
            .get(next)
            .is_some_and(|other| other.strong_count() > 0 && !other.ptr_eq(&self.owner))
        {
            return Err("Run already has another live owner".into());
        }
        if runs
            .get(&self.id)
            .is_some_and(|old| old.ptr_eq(&self.owner))
        {
            runs.remove(&self.id);
        }
        if !next.is_empty() {
            runs.insert(next.to_owned(), self.owner.clone());
        }
        self.id = next.to_owned();
        Ok(())
    }
}

fn attach(
    service: &Arc<Service>,
    runtime: &mut Runtime,
    context: &LookupContext,
) -> Result<(), String> {
    let mut binding = RunBinding {
        owner: Arc::downgrade(service),
        id: String::new(),
    };
    binding.publish(&context.root, &runtime.state.run_id)?;
    runtime.bind(binding);
    let mut contexts = CONTEXTS
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    contexts.retain(|_, (owner, _)| owner.strong_count() > 0);
    contexts.insert(
        Arc::as_ptr(service) as usize,
        (Arc::downgrade(service), context.clone()),
    );
    Ok(())
}

fn lookup_context(primary: &Arc<Service>) -> Result<LookupContext, String> {
    if let Some(context) = known_context(primary) {
        return Ok(context);
    }
    // Bootstrap calls this before accepting requests. Standalone Services can
    // attach lazily; double-check after acquiring the initialization lock.
    let mut runtime = primary.runtime.lock().map_err(|e| e.to_string())?;
    if let Some(context) = known_context(primary) {
        return Ok(context);
    }
    let context = LookupContext {
        root: runtime.root.clone(),
        lease: runtime.weak_lease(),
        construction: Default::default(),
    };
    let lock = lookup_lock(&context.root, &runtime.state.run_id)?;
    let _guard = lock.lock().map_err(|e| e.to_string())?;
    attach(primary, &mut runtime, &context)?;
    Ok(context)
}

pub(super) fn register_primary(service: &Arc<Service>) -> Result<(), String> {
    lookup_context(service).map(|_| ())
}

// Clearing history must enumerate a stable set of live projections. Cold
// lookups share this gate with each other; only a workspace-wide clear is exclusive.
pub(super) fn construction_gate(service: &Arc<Service>) -> Result<Arc<RwLock<()>>, String> {
    Ok(lookup_context(service)?.construction)
}

fn lookup_contention<T>(error: TryLockError<T>) -> String {
    match error {
        TryLockError::WouldBlock => SERVICE_LOOKUP_BUSY.to_owned(),
        TryLockError::Poisoned(error) => error.to_string(),
    }
}

fn cache_service(root: &Path, id: &str, service: Arc<Service>) -> Arc<Service> {
    if let Ok(mut cache) = HOT_SERVICES.get_or_init(Default::default).lock() {
        cache.retain(|(path, key, saved)| {
            path != root || (key != id && !Arc::ptr_eq(saved, &service))
        });
        cache.push_back((root.to_owned(), id.to_owned(), service.clone()));
        while cache.len() > 2 {
            cache.pop_front();
        }
    }
    service
}

pub(super) fn invalidate_service_cache(root: &Path, id: Option<&str>) {
    // Identity is released by the Runtime transition, not by cache eviction.
    // Removing an index entry here could unpublish a concurrent new owner.
    if let Ok(mut cache) = HOT_SERVICES.get_or_init(Default::default).lock() {
        cache.retain(|(path, key, _)| path != root || id.is_some_and(|id| key != id));
    }
    transcript::invalidate_steer_offset_cache(id);
}

pub(super) const SERVICE_LOOKUP_BUSY: &str =
    "Run lookup is busy; retry after the current workspace operation";

pub(super) fn busy_snapshot_poll(
    command: &str,
    input: &str,
    error: &str,
) -> Option<serde_json::Value> {
    if command != "snapshot_if_changed" || error != SERVICE_LOOKUP_BUSY {
        return None;
    }
    let version = serde_json::from_str::<serde_json::Value>(input)
        .ok()
        .and_then(|body| {
            body.get("version")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    Some(serde_json::json!({"version": version, "snapshot": null, "activity": [], "busy": true}))
}

fn indexed(root: &Path, id: &str) -> Result<Option<Arc<Service>>, String> {
    let registry = RUN_SERVICES
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    Ok(registry
        .get(root)
        .and_then(|runs| runs.get(id))
        .and_then(Weak::upgrade))
}

pub(super) fn hot_child_service(
    primary: &Arc<Service>,
    run_id: &str,
) -> Result<Option<Arc<Service>>, String> {
    let Some(root) = known_service_root(primary) else {
        return Ok(None);
    };
    if let Some(child) = indexed(&root, run_id)?.filter(|child| !Arc::ptr_eq(child, primary)) {
        if !Store::open_reader(&root.join("events.sqlite"))?.contains_run(run_id)? {
            return Err("Run not found".into());
        }
        return Ok(Some(cache_service(&root, run_id, child)));
    }
    Ok(None)
}

pub(super) fn service_for_run(
    primary: &Arc<Service>,
    run_id: &str,
    create: bool,
) -> Result<Arc<Service>, String> {
    let context = lookup_context(primary)?;
    let root = &context.root;
    if run_id.is_empty() {
        return if primary
            .runtime
            .lock()
            .map_err(|e| e.to_string())?
            .state
            .run_id
            .is_empty()
        {
            Ok(primary.clone())
        } else {
            Err("Run not found".into())
        };
    }
    let reader = Store::open_reader(&root.join("events.sqlite"))?;
    let existing_owner = || -> Result<Option<Arc<Service>>, String> {
        let Some(service) = indexed(root, run_id)? else {
            return Ok(None);
        };
        let is_primary = Arc::ptr_eq(&service, primary);
        // A primary/provisional owner may not have written its first event
        // yet. Never use a cached projection to resurrect a deleted Run.
        if !reader.contains_run(run_id)?
            && ((!create && !is_primary) || reader.run_was_deleted(run_id)?)
        {
            return Err("Run not found".into());
        }
        Ok(Some(if is_primary {
            service
        } else {
            cache_service(root, run_id, service)
        }))
    };
    if let Some(owner) = existing_owner()? {
        return Ok(owner);
    }
    let lookup = lookup_lock(root, run_id)?;
    let _guard = lookup.lock().map_err(|e| e.to_string())?;
    if let Some(owner) = existing_owner()? {
        return Ok(owner);
    }
    let _construction = context.construction.try_read().map_err(lookup_contention)?;
    let exists = reader.contains_run(run_id)?;
    if !exists && (!create || reader.run_was_deleted(run_id)?) {
        return Err("Run not found".into());
    }
    let lease = context.lease.upgrade().ok_or("Workspace is closed")?;
    let mut runtime =
        Runtime::open_run_with_lease(root.clone(), lease, if exists { run_id } else { "" })?;
    if !exists {
        runtime.unbound_state_mut()?.run_id = run_id.to_owned();
    }
    let child = Arc::new(Service {
        runtime: Mutex::new(runtime),
        driving: AtomicBool::new(false),
        drive_signal: (Mutex::new(0), Condvar::new()),
        planning: AtomicBool::new(false),
        extension: primary.extension.clone(),
    });
    attach(
        &child,
        &mut *child.runtime.lock().map_err(|e| e.to_string())?,
        &context,
    )?;
    Ok(cache_service(root, run_id, child))
}
