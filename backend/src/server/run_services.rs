//! Run identity, service lookup and lifetime.
use super::{transcript, Service};
use std::{
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Condvar, Mutex, OnceLock, Weak},
};

pub(super) type RunServiceMap =
    std::collections::HashMap<PathBuf, std::collections::HashMap<String, Weak<Service>>>;
type HotServiceQueue = std::collections::VecDeque<(PathBuf, String, Arc<Service>)>;

// Keep only weak references: active workers own their service; idle runs can
// always be reconstructed from the shared event store on demand.
pub(super) static RUN_SERVICES: OnceLock<Mutex<RunServiceMap>> = OnceLock::new();
// Active workers retain their own services; only two idle/historical services
// are pinned so repeated polls do not replay a Run on every HTTP request.
pub(super) static HOT_SERVICES: OnceLock<Mutex<HotServiceQueue>> = OnceLock::new();

// Roots are immutable for a Service. Weak ownership must not keep a Runtime
// lease alive after its last reader/worker has gone away.
type ServiceRoots = std::collections::HashMap<usize, (Weak<Service>, PathBuf)>;
static SERVICE_ROOTS: OnceLock<Mutex<ServiceRoots>> = OnceLock::new();

pub(super) fn remember_service_root(service: &Arc<Service>, root: &std::path::Path) {
    if let Ok(mut roots) = SERVICE_ROOTS.get_or_init(Default::default).lock() {
        roots.retain(|_, (service, _)| service.strong_count() > 0);
        roots.insert(
            Arc::as_ptr(service) as usize,
            (Arc::downgrade(service), root.to_owned()),
        );
    }
}

pub(super) fn known_service_root(service: &Arc<Service>) -> Option<PathBuf> {
    let roots = SERVICE_ROOTS.get()?.lock().ok()?;
    let (owner, root) = roots.get(&(Arc::as_ptr(service) as usize))?;
    owner
        .upgrade()
        .filter(|owner| Arc::ptr_eq(owner, service))
        .map(|_| root.clone())
}

fn cache_service(root: &std::path::Path, id: &str, service: Arc<Service>) -> Arc<Service> {
    remember_service_root(&service, root);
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

pub(super) fn invalidate_service_cache(root: &std::path::Path, id: Option<&str>) {
    if let Some(registry) = RUN_SERVICES.get() {
        if let Ok(mut registry) = registry.lock() {
            if let Some(runs) = registry.get_mut(root) {
                runs.retain(|key, _| id.is_some_and(|id| key != id));
            }
        }
    }
    if let Ok(mut cache) = HOT_SERVICES.get_or_init(Default::default).lock() {
        cache.retain(|(path, key, _)| path != root || id.is_some_and(|id| key != id));
    }
    transcript::invalidate_steer_offset_cache(id);
}

pub(super) const SERVICE_LOOKUP_BUSY: &str =
    "Run lookup is busy; retry after the current workspace operation";

/// How long an existing-Run lookup waits for an unrelated Run to release its
/// projection lock before reporting [`SERVICE_LOOKUP_BUSY`].
///
/// A colliding reader usually finishes in milliseconds, but scheduler jitter on
/// a loaded host stretches even a short critical section by an order of
/// magnitude, so this budget cannot be a tight bound on that work. It must stay
/// far below client retry patience instead: a genuinely busy alias still fails
/// fast rather than queueing behind a long replay.
pub(super) const SERVICE_LOOKUP_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// Polling a background Run can collide with another Run's replay. That is a
/// retryable condition, not a client error; encode it in the same shape as a
/// busy Run lock so the poller backs off without a failed HTTP request.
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
    Some(serde_json::json!({
        "version": version, "snapshot": null, "activity": [], "busy": true
    }))
}

pub(super) fn remember_run_service(
    root: &std::path::Path,
    run_id: &str,
    service: Arc<Service>,
) -> Result<Arc<Service>, String> {
    RUN_SERVICES
        .get_or_init(Default::default)
        .lock()
        .map_err(|error| error.to_string())?
        .entry(root.to_owned())
        .or_default()
        .insert(run_id.to_owned(), Arc::downgrade(&service));
    Ok(cache_service(root, run_id, service))
}

pub(super) fn hot_child_service(
    primary: &Arc<Service>,
    run_id: &str,
) -> Result<Option<Arc<Service>>, String> {
    let Some(root) = known_service_root(primary) else {
        return Ok(None);
    };
    let cached = RUN_SERVICES.get().and_then(|registry| {
        registry
            .lock()
            .ok()
            .and_then(|runs| runs.get(&root)?.get(run_id)?.upgrade())
    });
    if let Some(cached) = cached.filter(|cached| !Arc::ptr_eq(cached, primary)) {
        let reader = crate::store::Store::open_reader(&root.join("events.sqlite"))?;
        if !reader.contains_run(run_id)? {
            return Err("Run not found".into());
        }
        return Ok(Some(cache_service(&root, run_id, cached)));
    }
    Ok(None)
}

pub(super) fn service_for_run(
    primary: &Arc<Service>,
    run_id: &str,
    create: bool,
) -> Result<Arc<Service>, String> {
    // A hot child Run already has an identity owner. Do not queue its reads
    // (including nonblocking snapshot polls) behind an unrelated primary Run.
    if !create {
        if let Some(cached) = hot_child_service(primary, run_id)? {
            return Ok(cached);
        }
    }
    let (root, exists, open_run) = {
        let runtime = primary.runtime.lock().map_err(|e| e.to_string())?;
        remember_service_root(primary, &runtime.root);
        if runtime.state.run_id == run_id {
            return Ok(primary.clone());
        }
        (
            runtime.root.clone(),
            runtime.store.contains_run(run_id)?,
            runtime.run_opener(),
        )
    };
    if !create && !exists {
        return Err("Run not found".into());
    }
    // Serialize construction of this identity only. Never hold the primary or
    // registry mutex while waiting on another Run or replaying its database.
    type LookupLocks = std::collections::HashMap<(PathBuf, String), Weak<Mutex<()>>>;
    static LOOKUP_LOCKS: OnceLock<Mutex<LookupLocks>> = OnceLock::new();
    let lookup = {
        let mut locks = LOOKUP_LOCKS
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| e.to_string())?;
        locks.retain(|_, weak| weak.strong_count() > 0);
        let key = (root.clone(), run_id.to_owned());
        let lock = locks
            .get(&key)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| Arc::new(Mutex::new(())));
        locks.insert(key, Arc::downgrade(&lock));
        lock
    };
    let _lookup = lookup.lock().map_err(|e| e.to_string())?;
    let (cached, candidates) = {
        let mut registry = RUN_SERVICES
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| e.to_string())?;
        let runs = registry.entry(root.clone()).or_default();
        runs.retain(|_, weak| weak.strong_count() > 0);
        (
            runs.get(run_id).and_then(Weak::upgrade),
            runs.values().filter_map(Weak::upgrade).collect::<Vec<_>>(),
        )
    };
    if let Some(service) = cached {
        return Ok(cache_service(&root, run_id, service));
    }
    // Planning persists identities before publishing them. A new provisional
    // ID cannot alias an existing service, so it need not inspect busy Runs.
    if exists {
        let mut busy_candidates = Vec::new();
        for service in candidates {
            let mut alias = false;
            let mut busy = false;
            match service.runtime.try_lock() {
                Ok(runtime) => alias = runtime.state.run_id == run_id,
                Err(std::sync::TryLockError::WouldBlock) => busy = true,
                Err(error) => return Err(error.to_string()),
            }
            if alias {
                return remember_run_service(&root, run_id, service);
            }
            if busy {
                busy_candidates.push(service);
            }
        }
        // A poll can collide with another Run's snapshot/replay for a few
        // milliseconds. Give those short-lived readers a moment to release
        // before treating an unverifiable identity as a real alias conflict.
        if !busy_candidates.is_empty() {
            let deadline = std::time::Instant::now() + SERVICE_LOOKUP_GRACE;
            loop {
                let mut remaining = Vec::new();
                for service in busy_candidates {
                    let mut alias = false;
                    let mut busy = false;
                    match service.runtime.try_lock() {
                        Ok(runtime) => alias = runtime.state.run_id == run_id,
                        Err(std::sync::TryLockError::WouldBlock) => busy = true,
                        Err(error) => return Err(error.to_string()),
                    }
                    if alias {
                        return remember_run_service(&root, run_id, service);
                    }
                    if busy {
                        remaining.push(service);
                    }
                }
                if remaining.is_empty() {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    return Err(SERVICE_LOOKUP_BUSY.into());
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
                busy_candidates = remaining;
            }
        }
    }
    let mut child_runtime = open_run(if exists { run_id } else { "" })?;
    if !exists {
        child_runtime.state.run_id = run_id.to_owned();
    }
    let child = Arc::new(Service {
        runtime: Mutex::new(child_runtime),
        driving: AtomicBool::new(false),
        drive_signal: (Mutex::new(0), Condvar::new()),
        planning: AtomicBool::new(false),
        extension: primary.extension.clone(),
    });
    RUN_SERVICES
        .get()
        .unwrap()
        .lock()
        .map_err(|e| e.to_string())?
        .entry(root.clone())
        .or_default()
        .insert(run_id.to_owned(), Arc::downgrade(&child));
    Ok(cache_service(&root, run_id, child))
}
