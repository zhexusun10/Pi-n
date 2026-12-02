use serde::{Deserialize, Serialize};
use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock, Weak},
};

#[path = "workspace_blob.rs"]
mod blob;
pub(crate) use blob::verify_git_blob;

type HostRepoLocks = OnceLock<Mutex<std::collections::HashMap<PathBuf, Weak<Mutex<()>>>>>;
static HOST_REF_LOCKS: HostRepoLocks = OnceLock::new();
static HOST_INDEX_LOCKS: HostRepoLocks = OnceLock::new();
type ShadowUseLocks =
    OnceLock<Mutex<std::collections::HashMap<PathBuf, Weak<std::sync::RwLock<()>>>>>;
static SHADOW_USE_LOCKS: ShadowUseLocks = OnceLock::new();

fn host_lock(locks: &'static HostRepoLocks, repository: &Path) -> Result<Arc<Mutex<()>>, String> {
    let key = PathBuf::from(crate::path_identity::path_key(repository));
    let mut locks = locks
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    locks.retain(|_, weak| weak.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    Ok(lock)
}

/// Shared/exclusive lifecycle lock keyed by shadow directory path.
/// Active shadow operations hold a shared `read()` lock; background orphan GC
/// uses non-blocking `try_write()` so it never deletes an actively-used shadow
/// repository and never deadlocks against `host_index_lock` / `host_ref_lock`.
pub(crate) fn shadow_use_lock(shadow: &Path) -> Result<Arc<std::sync::RwLock<()>>, String> {
    let key = PathBuf::from(crate::path_identity::path_key(shadow));
    let mut locks = SHADOW_USE_LOCKS
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    locks.retain(|_, weak| weak.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(std::sync::RwLock::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    Ok(lock)
}

pub(crate) fn host_ref_lock(repository: &Path) -> Result<Arc<Mutex<()>>, String> {
    host_lock(&HOST_REF_LOCKS, repository)
}

/// Serializes mutations of the source shadow index independently from ref
/// imports. Node result imports only need the ref lock, so a large source
/// `git add` no longer blocks node completion.
pub(crate) fn host_index_lock(repository: &Path) -> Result<Arc<Mutex<()>>, String> {
    host_lock(&HOST_INDEX_LOCKS, repository)
}

#[derive(Default)]
struct SlotGitLock {
    owner: Mutex<(Option<std::thread::ThreadId>, usize)>,
    changed: std::sync::Condvar,
    views: std::sync::atomic::AtomicUsize,
}
struct SlotGitGuard(Arc<SlotGitLock>);
impl SlotGitGuard {
    fn acquire(path: &Path) -> Result<Self, String> {
        static LOCKS: OnceLock<Mutex<std::collections::HashMap<PathBuf, Weak<SlotGitLock>>>> =
            OnceLock::new();
        let key = PathBuf::from(crate::path_identity::path_key(path));
        let lock = {
            let mut locks = LOCKS
                .get_or_init(Default::default)
                .lock()
                .map_err(|e| e.to_string())?;
            locks.retain(|_, weak| weak.strong_count() > 0);
            if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(SlotGitLock::default());
                locks.insert(key, Arc::downgrade(&lock));
                lock
            }
        };
        let thread = std::thread::current().id();
        let mut owner = lock.owner.lock().map_err(|e| e.to_string())?;
        while owner.0.is_some_and(|current| current != thread) {
            owner = lock.changed.wait(owner).map_err(|e| e.to_string())?;
        }
        owner.0 = Some(thread);
        owner.1 += 1;
        drop(owner);
        Ok(Self(lock))
    }
}
impl Drop for SlotGitGuard {
    fn drop(&mut self) {
        if let Ok(mut owner) = self.0.owner.lock() {
            owner.1 -= 1;
            if owner.1 == 0 {
                owner.0 = None;
                self.0.changed.notify_all();
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryInfo {
    pub path: String,
    pub name: String,
    pub branch: String,
    pub head: String,
    pub clean: bool,
    #[serde(default)]
    pub is_shadow: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDirectory {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickResult {
    pub supported: bool,
    pub repository: Option<WorkspaceDirectory>,
    pub cancelled: bool,
}

#[cfg(test)]
fn inherited_host_data_dir() -> Option<&'static PathBuf> {
    static INHERITED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    INHERITED
        .get_or_init(|| {
            // When `cargo test` runs inside a Pi^n agent subprocess, it
            // inherits the enclosing host app's live `PI_N_DATA_DIR` alongside
            // `PI_N_ENVIRONMENT_DATA`. Ignore that inherited host path so unit
            // tests never pollute real user data, while still honoring any
            // explicit `PI_N_DATA_DIR` override set by a caller or test.
            let env_data = crate::native::environment_path("PI_N_ENVIRONMENT_DATA")?;
            crate::native::environment_path("PI_N_DATA_DIR")
                .filter(|dir| crate::path_identity::same_path(dir, &env_data))
        })
        .as_ref()
}

pub fn data_root() -> PathBuf {
    #[cfg(test)]
    let configured = crate::native::environment_path("PI_N_DATA_DIR").filter(|dir| {
        inherited_host_data_dir()
            .is_none_or(|inherited| !crate::path_identity::same_path(dir, inherited))
    });
    #[cfg(not(test))]
    let configured = crate::native::environment_path("PI_N_DATA_DIR");
    let path = configured.unwrap_or_else(|| {
        // Unit tests must never write shadow/workspace data into the
        // checkout; integration fixtures call `ensure_test_data_root()`
        // explicitly because this library is compiled without `cfg(test)`.
        #[cfg(test)]
        {
            crate::ensure_test_data_root()
        }
        #[cfg(not(test))]
        {
            default_data_root(std::env::consts::OS, |name| {
                crate::native::environment_path(name)
            })
        }
    });
    let path = if path.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    } else {
        path
    };
    // The server canonicalizes this directory after creating it. Other
    // callers (notably the execution sandbox) must resolve the same root,
    // including configured relative paths and platform aliases.
    #[cfg(target_os = "macos")]
    {
        crate::path_identity::actual_path(&path)
            .unwrap_or_else(|_| path.canonicalize().unwrap_or(path))
    }
    #[cfg(not(target_os = "macos"))]
    {
        path.canonicalize().unwrap_or(path)
    }
}

/// Persistent browser/CLI runtime data defaults to an OS user-data directory
/// outside any project checkout so agents targeting Pi^n itself are never
/// blocked by the runtime-data-inside-project isolation guard. Kept separate
/// from the desktop app's `io.github.zhexusun10.pi-n/data` store (avoiding
/// `runtime.lock` contention) and from `default_cache_root()`.
fn default_data_root(platform: &str, env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    let home = if platform == "windows" {
        env("USERPROFILE").or_else(|| env("HOME"))
    } else {
        env("HOME").or_else(|| env("USERPROFILE"))
    }
    .unwrap_or_else(std::env::temp_dir);
    match platform {
        "windows" => env("APPDATA")
            .unwrap_or_else(|| home.join("AppData/Roaming"))
            .join("Pi-n")
            .join("data"),
        "macos" => home.join("Library/Application Support/Pi-n/data"),
        _ => env("XDG_DATA_HOME")
            .unwrap_or_else(|| home.join(".local/share"))
            .join("pi-n")
            .join("data"),
    }
}

/// Large disposable workspace/engine caches must not live beside the checkout.
/// Runtime records stay at data_root() so existing conversations remain visible.
fn default_cache_root(platform: &str, env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    let home = if platform == "windows" {
        env("USERPROFILE").or_else(|| env("HOME"))
    } else {
        env("HOME").or_else(|| env("USERPROFILE"))
    }
    .unwrap_or_else(std::env::temp_dir);
    match platform {
        "windows" => env("LOCALAPPDATA")
            .unwrap_or_else(|| home.join("AppData/Local"))
            .join("Pi-n"),
        "macos" => home.join("Library/Caches/Pi-n"),
        _ => env("XDG_CACHE_HOME")
            .unwrap_or_else(|| home.join(".cache"))
            .join("pi-n"),
    }
}

fn absolute_path(path: PathBuf) -> PathBuf {
    if path.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    } else {
        path
    }
}

fn absolute_cache_path(path: PathBuf) -> PathBuf {
    let path = absolute_path(path);
    #[cfg(target_os = "macos")]
    {
        crate::path_identity::actual_path(&path)
            .unwrap_or_else(|_| path.canonicalize().unwrap_or(path))
    }
    #[cfg(not(target_os = "macos"))]
    {
        path.canonicalize().unwrap_or(path)
    }
}

/// Host-user resource locks must not follow a per-backend cache override.
pub(crate) fn host_cache_root() -> PathBuf {
    absolute_cache_path(default_cache_root(std::env::consts::OS, |name| {
        std::env::var_os(name).map(PathBuf::from)
    }))
}

pub fn cache_root() -> PathBuf {
    absolute_cache_path(
        crate::native::environment_path("PI_N_CACHE_DIR").unwrap_or_else(|| {
            default_cache_root(std::env::consts::OS, |name| {
                std::env::var_os(name).map(PathBuf::from)
            })
        }),
    )
}

pub(crate) fn native_runtime_parent() -> PathBuf {
    // Keep the leaf spelling so storage can reject a linked/redirected parent.
    absolute_path(
        crate::native::environment_path("PI_N_NATIVE_RUNTIME_PARENT")
            .unwrap_or_else(|| cache_root().join("workspaces/.pi-n-workspaces")),
    )
}

pub(crate) fn workspaces_parent(data: &Path) -> PathBuf {
    absolute_cache_path(
        crate::native::environment_path("PI_N_WORKSPACE_PARENT").unwrap_or_else(|| {
            // Fixture/unit-test checkouts are disposable with their test data. Real
            // execution must stay outside both source and protected session data.
            if cfg!(any(test, feature = "fixture")) {
                data.join("workspaces")
            } else {
                cache_root().join("workspaces")
            }
        }),
    )
}

#[cfg(test)]
mod cache_path_tests {
    use super::*;

    #[test]
    fn windows_cache_defaults_to_local_appdata_not_desktop() {
        let profile = PathBuf::from("C:/Users/test");
        let local = PathBuf::from("D:/LocalAppData");
        let root = default_cache_root("windows", |name| match name {
            "USERPROFILE" => Some(profile.clone()),
            "LOCALAPPDATA" => Some(local.clone()),
            _ => None,
        });
        assert_eq!(root, local.join("Pi-n"));
        assert_eq!(
            default_cache_root("windows", |name| (name == "USERPROFILE")
                .then(|| profile.clone())),
            profile.join("AppData/Local/Pi-n")
        );
    }

    #[test]
    fn unix_caches_use_os_conventions() {
        let home = PathBuf::from("/users/test");
        let xdg = PathBuf::from("/custom/cache");
        let env = |name: &str| match name {
            "HOME" => Some(home.clone()),
            "XDG_CACHE_HOME" => Some(xdg.clone()),
            _ => None,
        };
        assert_eq!(
            default_cache_root("macos", env),
            home.join("Library/Caches/Pi-n")
        );
        assert_eq!(default_cache_root("linux", env), xdg.join("pi-n"));
        assert_eq!(
            default_cache_root("linux", |name| (name == "HOME").then(|| home.clone())),
            home.join(".cache/pi-n")
        );
    }

    #[test]
    fn default_data_root_uses_external_os_data_dirs_separate_from_caches() {
        let profile = PathBuf::from("C:/Users/test");
        let roaming = PathBuf::from("D:/RoamingAppData");
        let local = PathBuf::from("D:/LocalAppData");
        let win_env = |name: &str| match name {
            "USERPROFILE" => Some(profile.clone()),
            "APPDATA" => Some(roaming.clone()),
            "LOCALAPPDATA" => Some(local.clone()),
            _ => None,
        };
        assert_eq!(default_data_root("windows", win_env), roaming.join("Pi-n/data"));
        assert_ne!(default_data_root("windows", win_env), default_cache_root("windows", win_env));
        assert_eq!(
            default_data_root("windows", |name| (name == "USERPROFILE").then(|| profile.clone())),
            profile.join("AppData/Roaming/Pi-n/data")
        );

        let home = PathBuf::from("/users/test");
        let xdg_data = PathBuf::from("/custom/data");
        let xdg_cache = PathBuf::from("/custom/cache");
        let unix_env = |name: &str| match name {
            "HOME" => Some(home.clone()),
            "XDG_DATA_HOME" => Some(xdg_data.clone()),
            "XDG_CACHE_HOME" => Some(xdg_cache.clone()),
            _ => None,
        };
        assert_eq!(
            default_data_root("macos", unix_env),
            home.join("Library/Application Support/Pi-n/data")
        );
        assert_eq!(default_data_root("linux", unix_env), xdg_data.join("pi-n/data"));
        assert_ne!(default_data_root("linux", unix_env), default_cache_root("linux", unix_env));
        assert_eq!(
            default_data_root("linux", |name| (name == "HOME").then(|| home.clone())),
            home.join(".local/share/pi-n/data")
        );
    }
}

#[cfg(test)]
mod workspace_guard_tests {
    use super::*;

    #[test]
    fn desktop_is_not_a_valid_workspace_root() {
        let home = PathBuf::from("C:/Users/test");
        let env = |name: &str| match name {
            "USERPROFILE" => Some(home.clone()),
            "OneDrive" => Some(home.join("OneDrive")),
            _ => None,
        };
        assert!(is_desktop_workspace(&home.join("Desktop"), "windows", env));
        assert!(is_desktop_workspace(
            &home.join("OneDrive").join("Desktop"),
            "windows",
            env
        ));
        assert!(is_desktop_workspace(
            &PathBuf::from(r"\\?\c:\users\test\desktop"),
            "windows",
            env
        ));
        assert!(!is_desktop_workspace(
            &home.join("DesktopX"),
            "windows",
            env
        ));
        assert!(!is_desktop_workspace(
            &home.join("Desktop").join("project"),
            "windows",
            env
        ));
        assert!(is_desktop_workspace(
            &PathBuf::from("/home/test/Desktop"),
            "linux",
            |name| (name == "HOME").then(|| PathBuf::from("/home/test"))
        ));
        assert!(!is_desktop_workspace(
            &PathBuf::from("/home/test/DesktopX"),
            "linux",
            |name| (name == "HOME").then(|| PathBuf::from("/home/test"))
        ));
        let mac_home = tempfile::tempdir().unwrap();
        let mac_desktop = mac_home.path().join("Desktop");
        fs::create_dir(&mac_desktop).unwrap();
        let mac_env = |name: &str| (name == "HOME").then(|| mac_home.path().to_path_buf());
        let lower_spelling = mac_home.path().join("desktop");
        assert_eq!(
            is_desktop_workspace(&lower_spelling, "macos", mac_env),
            crate::path_identity::same_path(&lower_spelling, &mac_desktop)
        );
        assert!(!is_desktop_workspace(
            &mac_desktop.join("Project"),
            "macos",
            mac_env
        ));
    }

    #[test]
    fn workspace_size_limit_rejects_oversized_directories() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("my-project");
        fs::create_dir_all(&project).unwrap();

        // Write small files: total 200 bytes
        fs::write(project.join("a.txt"), vec![b'a'; 100]).unwrap();
        fs::write(project.join("b.txt"), vec![b'b'; 100]).unwrap();

        // Under limit (1000 bytes) succeeds
        assert!(check_workspace_size(&project, 1000).is_ok());

        // Over limit (150 bytes) fails with actionable message
        let err = check_workspace_size(&project, 150).unwrap_err();
        assert!(err.contains("15GB"));
        assert!(err.contains("并行节点独立工作区"));
        assert_eq!(MAX_WORKSPACE_BYTES, 15 * 1024 * 1024 * 1024);
        assert!(check_workspace_size(&project, 200).is_ok());
        assert!(check_workspace_size(&project, 199).is_err());
        // Size is admission policy, not a reason to invalidate a live binding.
        assert!(validate_binding(&project).is_ok());
        assert!(err.contains("数据集"));

        // Files in .git and .pi-n* are excluded from project size
        let git_dir = project.join(".git");
        fs::create_dir_all(&git_dir).unwrap();
        fs::write(git_dir.join("large_pack"), vec![b'x'; 500]).unwrap();

        let pi_n_dir = project.join(".pi-n-worktrees");
        fs::create_dir_all(&pi_n_dir).unwrap();
        fs::write(pi_n_dir.join("worktree_cache"), vec![b'y'; 500]).unwrap();

        // Still passes with 200 bytes of actual project files
        assert!(check_workspace_size(&project, 250).is_ok());

        // Exercise the parallel multi-branch walk across nested subdirectories.
        for branch in ["alpha", "beta", "gamma", "delta"] {
            for leaf in ["one", "two"] {
                let nested = project.join(branch).join(leaf);
                fs::create_dir_all(&nested).unwrap();
                fs::write(nested.join("data.bin"), vec![b'z'; 50]).unwrap();
            }
        }
        // Total is now 200 + (4 * 2 * 50) = 600 bytes.
        assert!(check_workspace_size(&project, 600).is_ok());
        assert!(check_workspace_size(&project, 599).is_err());
    }
}

/// Desktop folders are not valid project workspaces. Runtime collection is
/// forced and ignores `.gitignore`, so a desktop binding would drag unrelated
/// personal data into shadow Git history and stall every run. This is a
/// product guard, not a sandbox boundary.
fn is_desktop_workspace(
    candidate: &Path,
    platform: &str,
    env: impl Fn(&str) -> Option<PathBuf>,
) -> bool {
    let home = if platform == "windows" {
        env("USERPROFILE").or_else(|| env("HOME"))
    } else {
        env("HOME").or_else(|| env("USERPROFILE"))
    };
    let Some(home) = home else { return false };
    let mut roots = vec![home.join("Desktop")];
    if platform == "windows" {
        // Redirected desktops live under the OneDrive roots, not the profile.
        for key in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
            if let Some(root) = env(key) {
                roots.push(root.join("Desktop"));
            }
        }
    }
    if platform == "macos" {
        return roots
            .iter()
            .any(|root| crate::path_identity::same_path(candidate, root));
    }
    let normalize = |path: &Path| {
        let text = path.to_string_lossy();
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        let text = text.replace('\\', "/");
        let text = text.trim_end_matches('/').to_string();
        // Windows path bindings may differ only in case and separators.
        if platform == "windows" {
            text.to_lowercase()
        } else {
            text
        }
    };
    let target = normalize(candidate);
    roots.iter().any(|root| normalize(root) == target)
}

pub const MAX_WORKSPACE_BYTES: u64 = 15 * 1024 * 1024 * 1024; // 15 GB

const WORKSPACE_SIZE_EXCEEDED_ERROR: &str = "工作区体积超过 15GB 限制。请将大型文件（例如数据集、模型权重或构建缓存）移至目录外，或进入更里层的子文件夹建立工作区。\n也可以在设置中关闭「并行节点独立工作区」以解决此问题。";

pub fn check_workspace_size(root: &Path, max_bytes: u64) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    let scan_dir = |dir: &Path, total: &mut u64, subdirs: &mut Vec<PathBuf>| -> Result<(), String> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return Ok(()),
        };
        for entry in entries.flatten() {
            #[cfg(windows)]
            {
                // On Windows `FindNextFile` already populates metadata; check
                // `is_link` so both symlinks and directory junctions are skipped.
                let metadata = match entry.metadata() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                if crate::workspace_symlinks::is_link(&metadata) {
                    continue;
                }
                if metadata.is_dir() {
                    if crate::path_identity::is_runtime_metadata_name(&entry.file_name()) {
                        continue;
                    }
                    subdirs.push(entry.path());
                } else if metadata.is_file() {
                    *total = total.saturating_add(metadata.len());
                    if *total > max_bytes {
                        return Err(WORKSPACE_SIZE_EXCEEDED_ERROR.to_string());
                    }
                }
            }
            #[cfg(not(windows))]
            {
                // `DirEntry::file_type` never follows symlinks and avoids `lstat`
                // syscalls on Unix filesystems that populate `d_type`.
                let file_type = match entry.file_type() {
                    Ok(ft) => ft,
                    Err(_) => continue,
                };
                if file_type.is_symlink() {
                    continue;
                }
                if file_type.is_dir() {
                    // Exclude .git and internal .pi-n* directories.
                    if crate::path_identity::is_runtime_metadata_name(&entry.file_name()) {
                        continue;
                    }
                    subdirs.push(entry.path());
                } else if file_type.is_file() {
                    let metadata = match entry.metadata() {
                        Ok(m) => m,
                        Err(_) => continue,
                    };
                    if metadata.file_type().is_symlink() {
                        continue;
                    }
                    *total = total.saturating_add(metadata.len());
                    if *total > max_bytes {
                        return Err(WORKSPACE_SIZE_EXCEEDED_ERROR.to_string());
                    }
                }
            }
        }
        Ok(())
    };

    let mut top_bytes: u64 = 0;
    let mut depth1: Vec<PathBuf> = Vec::new();
    scan_dir(root, &mut top_bytes, &mut depth1)?;
    if depth1.is_empty() {
        return Ok(());
    }

    // Fan out depth-1 directories (e.g. `node_modules/*`, `pi/*`, `backend/*`)
    // before spawning workers so all work units are ready for lock-free stealing.
    let mut work_items: Vec<PathBuf> = Vec::new();
    for dir in &depth1 {
        scan_dir(dir, &mut top_bytes, &mut work_items)?;
    }
    if work_items.is_empty() {
        return Ok(());
    }

    // Small single-branch trees walk inline without thread-spawn overhead.
    if work_items.len() == 1 {
        let mut total_bytes = top_bytes;
        let mut stack = work_items;
        while let Some(current_dir) = stack.pop() {
            scan_dir(&current_dir, &mut total_bytes, &mut stack)?;
        }
        return Ok(());
    }

    let worker_count = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8)
        .min(work_items.len())
        .max(2);
    let total = AtomicU64::new(top_bytes);
    let exceeded = AtomicBool::new(false);
    let next_index = AtomicUsize::new(0);

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                let mut local_stack: Vec<PathBuf> = Vec::new();
                while !exceeded.load(Ordering::Relaxed) {
                    let index = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(seed) = work_items.get(index) else {
                        return;
                    };
                    local_stack.push(seed.clone());
                    while let Some(current_dir) = local_stack.pop() {
                        if exceeded.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut dir_bytes: u64 = 0;
                        if scan_dir(&current_dir, &mut dir_bytes, &mut local_stack).is_err() {
                            exceeded.store(true, Ordering::Relaxed);
                            return;
                        }
                        if dir_bytes > 0 {
                            let prev = total
                                .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                                    Some(cur.saturating_add(dir_bytes))
                                })
                                .unwrap_or(u64::MAX);
                            if prev.saturating_add(dir_bytes) > max_bytes {
                                exceeded.store(true, Ordering::Relaxed);
                                return;
                            }
                        }
                    }
                }
            });
        }
    });

    if exceeded.load(Ordering::Relaxed) {
        Err(WORKSPACE_SIZE_EXCEEDED_ERROR.to_string())
    } else {
        Ok(())
    }
}

pub(crate) fn cached_check_workspace_size(root: &Path) -> Result<(), String> {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    struct SizeCacheState {
        entries: HashMap<PathBuf, (Instant, Result<(), String>)>,
        in_flight: HashSet<PathBuf>,
    }
    struct SizeCache {
        state: Mutex<SizeCacheState>,
        ready: Condvar,
    }
    struct InFlightGuard<'a> {
        cache: &'a SizeCache,
        key: Option<PathBuf>,
    }
    impl Drop for InFlightGuard<'_> {
        fn drop(&mut self) {
            if let Some(key) = self.key.take() {
                if let Ok(mut state) = self.cache.state.lock() {
                    state.in_flight.remove(&key);
                    self.cache.ready.notify_all();
                }
            }
        }
    }

    static CACHE: OnceLock<SizeCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| SizeCache {
        state: Mutex::new(SizeCacheState {
            entries: HashMap::new(),
            in_flight: HashSet::new(),
        }),
        ready: Condvar::new(),
    });

    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let ttl = Duration::from_secs(30);

    // Coalesce concurrent cold scans (e.g. startup `detect_repository` +
    // `repository_status`) so only one thread walks the workspace tree.
    let mut guard = {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            let now = Instant::now();
            if let Some((timestamp, cached_res)) = state.entries.get(&canonical_root) {
                if now.duration_since(*timestamp) < ttl {
                    return cached_res.clone();
                }
            }
            if !state.in_flight.contains(&canonical_root) {
                state.in_flight.insert(canonical_root.clone());
                break InFlightGuard {
                    cache,
                    key: Some(canonical_root.clone()),
                };
            }
            state = cache
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    };

    let result = check_workspace_size(&canonical_root, MAX_WORKSPACE_BYTES);
    let completed = Instant::now();

    if let Ok(mut state) = cache.state.lock() {
        if state.entries.len() > 50 {
            state
                .entries
                .retain(|_, (t, _)| completed.duration_since(*t) < ttl);
        }
        state
            .entries
            .insert(canonical_root.clone(), (completed, result.clone()));
        state.in_flight.remove(&canonical_root);
        guard.key = None;
        cache.ready.notify_all();
    }

    result
}

fn prohibited_workspace_reason(candidate: &Path) -> Option<String> {
    let probe = candidate
        .canonicalize()
        .unwrap_or_else(|_| candidate.to_path_buf());
    if is_desktop_workspace(&probe, std::env::consts::OS, |name| {
        std::env::var_os(name).map(PathBuf::from)
    }) {
        return Some(
            "不能选择系统桌面作为项目工作区：Pi^n 会强制把工作区内所有文件收录进 Git 快照（无视 .gitignore），\
             而桌面通常包含大量无关个人数据，会让运行长时间卡住。请选择具体的项目或代码仓库目录。"
                .to_string(),
        );
    }
    None
}

/// Host-only graph metadata for a physical slot. Its .git, when present,
/// belongs to the independent native project view, never this graph database.
fn private_slot_layout(path: &Path) -> bool {
    path.parent()
        .and_then(Path::parent)
        .is_some_and(crate::workspace_state::is_managed_worktrees_bucket)
}

fn graph_metadata_name(slot: &str) -> Result<String, String> {
    Ok(format!(
        "{}.git",
        crate::workspace_state::slot_digest_for_name(slot)?
    ))
}

fn slot_metadata_dir(path: &Path) -> Result<PathBuf, String> {
    let run = path.parent().ok_or("Missing slot owner")?;
    if path.file_name().and_then(|name| name.to_str()).is_none() {
        return Err("Non-UTF-8 slot".into());
    }
    Ok(run
        .join(".pi-n-git")
        .join(format!("{}.git", crate::workspace_state::slot_digest(path)?)))
}

pub(crate) fn private_git_dir(path: &Path) -> Option<PathBuf> {
    if !private_slot_layout(path) {
        return None;
    }
    let metadata = slot_metadata_dir(path).ok()?;
    fs::symlink_metadata(&metadata)
        .ok()
        .filter(|m| m.is_dir() && !m.file_type().is_symlink())?;
    Some(metadata)
}

fn git_dir_has_head_commit(cwd: &Path, git_dir: &Path) -> bool {
    if !git_dir.join("HEAD").is_file() {
        return false;
    }
    if let Ok(repo) = git2::Repository::open(git_dir) {
        match repo.head() {
            Ok(head) => {
                if head.peel_to_commit().is_ok() {
                    return true;
                }
            }
            Err(error) if error.code() == git2::ErrorCode::UnbornBranch => return false,
            Err(_) => {}
        }
    }
    let Some(git_dir_str) = git_dir.to_str() else {
        return false;
    };
    let Some(work_tree_str) = cwd.to_str() else {
        return false;
    };
    run_git_bytes_allowing(
        cwd,
        &[
            "--git-dir",
            git_dir_str,
            "--work-tree",
            work_tree_str,
            "rev-parse",
            "--verify",
            "-q",
            "HEAD^{commit}",
        ],
        None,
        None,
        false,
        &[],
    )
    .is_ok()
}

pub(crate) fn has_private_git(path: &Path) -> bool {
    let Ok(_lease) = SlotGitGuard::acquire(path) else {
        return false;
    };
    // Hidden slot metadata can outlive the slot directory when the physical
    // workspace is removed (a reclaim that missed it, or a caller deleting the
    // slot directly), and interrupted allocation/init can leave a metadata
    // directory or unborn `git init` repo without a checked-out commit. Only a
    // real directory with an initialized repository whose HEAD resolves to a
    // commit is usable without re-preparation.
    if !path.is_dir() {
        return false;
    }
    if let Some(metadata) = private_git_dir(path) {
        return git_dir_has_head_commit(path, &metadata);
    }
    false
}

pub(crate) fn hide_private_git(path: &Path) -> Result<(), String> {
    if !crate::workspace_view::is_bound(path)
        && private_slot_layout(path)
        && path.join(".git").exists()
    {
        return Err(
            "Unsupported workspace layout; create a new Run instead of relocating project Git"
                .into(),
        );
    }
    Ok(())
}

fn allocate_private_git(path: &Path) -> Result<(), String> {
    if !private_slot_layout(path) {
        return Ok(());
    }
    if path.join(".git").exists() && !crate::workspace_view::is_bound(path) {
        return Err(
            "Unsupported workspace layout; create a new Run (existing workspace retained)".into(),
        );
    }
    let run = path.parent().ok_or("Missing slot owner")?;
    let target = slot_metadata_dir(path)?;
    crate::path_safety::real_child_path(run, &target, false)?;
    if target.join("HEAD").exists() && !target.join("workspace-layout-v4").is_file() {
        return Err(
            "Unsupported slot metadata; create a new Run (existing workspace retained)".into(),
        );
    }
    fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    fs::write(
        target.join("workspace-layout-v4"),
        b"project-git-separated-v4\n",
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Remove the host-only metadata belonging to a reclaimed slot. The slot
/// directory itself is removed by the caller; this keeps its object database
/// from accumulating after the physical workspace is released.
pub(crate) fn remove_private_git(path: &Path) -> Result<(), String> {
    if !private_slot_layout(path) {
        return Ok(());
    }
    let Some(run) = path.parent() else {
        return Ok(());
    };
    if path.file_name().and_then(|name| name.to_str()).is_none() {
        return Ok(());
    }
    let metadata_root = run.join(".pi-n-git");
    let metadata = slot_metadata_dir(path)?;
    match fs::symlink_metadata(&metadata) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "Refusing linked Graph Git metadata: {}",
                metadata.display()
            ));
        }
        Ok(meta) if meta.is_dir() => {
            crate::workspace_cleanup::remove_tree(&metadata).map_err(|error| error.to_string())?;
        }
        Ok(_) => {
            return Err(format!(
                "Graph Git metadata is not a directory: {}",
                metadata.display()
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    }
    // Best effort: leave no empty metadata directory behind.
    if fs::read_dir(&metadata_root)
        .ok()
        .is_some_and(|mut entries| entries.next().is_none())
    {
        let _ = fs::remove_dir(&metadata_root);
    }
    Ok(())
}

/// Reclaim metadata left beside a Run root when its slot directory is already
/// gone. This is a migration and crash-recovery sweep, not a live-slot sweep.
pub(crate) fn reclaim_orphan_git_metadata(run_root: &Path) -> Result<(), String> {
    let metadata_root = run_root.join(".pi-n-git");
    let Ok(meta) = fs::symlink_metadata(&metadata_root) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "Refusing linked Graph Git metadata directory: {}",
            metadata_root.display()
        ));
    }
    // Slot metadata names are digests. Preserve only metadata for live slots;
    // unrecognized names remain untouched below.
    let mut live = std::collections::BTreeSet::new();
    for entry in fs::read_dir(run_root).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            if let Some(name) = entry.file_name().to_str() {
                if let Ok(metadata) = graph_metadata_name(name) {
                    live.insert(metadata);
                }
            }
        }
    }
    let mut remaining = false;
    for entry in fs::read_dir(&metadata_root).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(slot) = name.strip_suffix(".git") else {
            remaining = true;
            continue;
        };
        if slot.len() != 16 || !slot.bytes().all(|b| b.is_ascii_hexdigit()) || live.contains(&name)
        {
            remaining = true;
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "Refusing linked Graph Git metadata: {}",
                path.display()
            ));
        }
        if !path.join("workspace-layout-v4").is_file() {
            remaining = true;
            continue;
        }
        crate::workspace_cleanup::remove_tree(&path).map_err(|error| error.to_string())?;
    }
    if !remaining {
        let _ = fs::remove_dir(&metadata_root);
    }
    Ok(())
}

/// Check that every protected commit that actually exists in `shadow` is
/// reachable from `shadow`'s current refs (either directly a ref tip in
/// `remaining`, or an ancestor of a remaining ref). Objects belonging to other
/// repositories or not present in `shadow` do not block GC of `shadow`.
fn all_present_protected_objects_reachable(
    shadow: &Path,
    shadow_text: &str,
    protected: &std::collections::BTreeSet<String>,
    remaining: &std::collections::BTreeSet<&str>,
) -> bool {
    let not_tips: Vec<&str> = protected
        .iter()
        .map(String::as_str)
        .filter(|oid| !oid.is_empty() && !remaining.contains(oid))
        .collect();
    if not_tips.is_empty() {
        return true;
    }
    let mut batch_input = String::new();
    for oid in &not_tips {
        batch_input.push_str(oid);
        batch_input.push('\n');
    }
    let Ok(check_bytes) = git_bytes(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "cat-file",
            "--batch-check=%(objectname) %(objecttype)",
        ],
        None,
        Some(batch_input.as_bytes()),
    ) else {
        return false;
    };
    let Ok(check_output) = String::from_utf8(check_bytes) else {
        return false;
    };
    let mut present_commits: Vec<&str> = Vec::new();
    for line in check_output.lines() {
        let mut parts = line.split_whitespace();
        let Some(oid) = parts.next() else {
            continue;
        };
        if parts.next() == Some("commit") {
            present_commits.push(oid);
        }
    }
    if present_commits.is_empty() {
        return true;
    }
    let mut args = vec!["--git-dir", shadow_text, "rev-list", "--max-count=1"];
    args.extend(present_commits.iter().copied());
    args.extend(["--not", "--all"]);
    match git(shadow, &args) {
        Ok(unreachable) => unreachable.trim().is_empty(),
        Err(_) => false,
    }
}

/// Remove refs owned by a deleted Run and reclaim objects that are no longer
/// reachable from any remaining Pi^n ref. Shared source databases keep
/// their other Run refs, source snapshots and published results intact.
#[cfg(test)]
pub(crate) fn prune_shadow_run_refs(
    shadow: &Path,
    run_id: &str,
    protected: &std::collections::BTreeSet<String>,
    reclaim_objects: bool,
) -> Result<(), String> {
    prune_shadow_run_refs_for_source(shadow, None, run_id, protected, reclaim_objects)
}

/// Strict lock hierarchy: `shadow_use_lock` (write when GC/view pruning runs) -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_run_refs_for_source(
    shadow: &Path,
    source: Option<&Path>,
    run_id: &str,
    protected: &std::collections::BTreeSet<String>,
    reclaim_objects: bool,
) -> Result<(), String> {
    prune_shadow_run_refs_for_source_with_views(
        shadow,
        source,
        run_id,
        protected,
        None,
        reclaim_objects,
    )
}

/// Strict lock hierarchy: `shadow_use_lock` (write when GC/view pruning runs) -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_run_refs_for_source_with_views(
    shadow: &Path,
    source: Option<&Path>,
    run_id: &str,
    protected: &std::collections::BTreeSet<String>,
    retained_views: Option<&std::collections::BTreeSet<String>>,
    reclaim_objects: bool,
) -> Result<(), String> {
    prune_shadow_run_refs_for_source_with_retention(
        shadow,
        source,
        run_id,
        reclaim_objects,
        retained_views.is_some(),
        || Ok((protected.clone(), retained_views.cloned())),
    )
}

/// Strict lock hierarchy: `shadow_use_lock` (write when GC/view pruning runs) -> `host_ref_lock`.
/// Resolves `protected` and optional `retained_views` *after* acquiring
/// `shadow_use_lock` so concurrent Runs cannot have freshly created commits or
/// views pruned against a stale SQLite snapshot.
pub(crate) fn prune_shadow_run_refs_for_source_with_retention<F>(
    shadow: &Path,
    source: Option<&Path>,
    run_id: &str,
    reclaim_objects: bool,
    prune_views: bool,
    resolve_retention: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<
        (
            std::collections::BTreeSet<String>,
            Option<std::collections::BTreeSet<String>>,
        ),
        String,
    >,
{
    uuid::Uuid::parse_str(run_id).map_err(|_| "Invalid Run ID for shadow cleanup")?;
    let shadow_lock = shadow_use_lock(shadow)?;
    let exclusive = reclaim_objects || prune_views;
    let _write_guard = if exclusive {
        Some(shadow_lock.write().map_err(|e| e.to_string())?)
    } else {
        None
    };
    let _read_guard = if !exclusive {
        Some(shadow_lock.read().map_err(|e| e.to_string())?)
    } else {
        None
    };
    let ref_lock = source.map(host_ref_lock).transpose()?;
    let _ref_guard = ref_lock
        .as_ref()
        .map(|lock| lock.lock().map_err(|e| e.to_string()))
        .transpose()?;
    let (protected, retained_views) = resolve_retention()?;
    let protected = &protected;
    let retained_views = retained_views.as_ref();
    let metadata = match fs::symlink_metadata(shadow) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!(
            "Refusing linked or non-directory shadow repository: {}",
            shadow.display()
        ));
    }
    let shadow_text = shadow.to_str().ok_or("Invalid shadow path")?;
    let prefix = format!("refs/pi-n/runs/{run_id}/");
    let run_refs = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(refname)",
            &prefix,
        ],
    )?;
    let mut transaction = String::new();
    for reference in run_refs.lines().filter(|line| !line.is_empty()) {
        transaction.push_str(&format!("delete {reference}\n"));
    }
    let mut changed = !transaction.is_empty();
    if changed {
        git_bytes(
            shadow,
            &["--git-dir", shadow_text, "update-ref", "--stdin"],
            None,
            Some(transaction.as_bytes()),
        )?;
    }

    // Node result commits are also pinned under refs/pi-n/heads/<commit>,
    // and source deduplication caches live under refs/pi-n/inputs/<key>.
    // Keep cache refs only while a root ref (HEAD, another Run, a published
    // result or protected live-Run evidence) still points at the same object.
    let refs = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(refname) %(objectname)",
        ],
    )?;
    let mut referenced = std::collections::BTreeSet::new();
    if let Ok(head) = git(shadow, &["--git-dir", shadow_text, "rev-parse", "--verify", "HEAD"]) {
        if !head.is_empty() {
            referenced.insert(head);
        }
    }
    let mut cache_refs = Vec::new();
    for line in refs.lines() {
        let Some((reference, object)) = line.split_once(' ') else {
            continue;
        };
        if reference.starts_with("refs/pi-n/heads/")
            || reference.starts_with("refs/pi-n/inputs/")
        {
            cache_refs.push((reference.to_string(), object.to_string()));
        } else {
            referenced.insert(object.to_string());
        }
    }
    let mut head_transaction = String::new();
    for (reference, object) in cache_refs {
        if !referenced.contains(&object) && !protected.contains(&object) {
            head_transaction.push_str(&format!("delete {reference}\n"));
        }
    }
    if !head_transaction.is_empty() {
        changed = true;
        git_bytes(
            shadow,
            &["--git-dir", shadow_text, "update-ref", "--stdin"],
            None,
            Some(head_transaction.as_bytes()),
        )?;
    }
    if changed && reclaim_objects {
        // Refuse to prune when another live Run references a commit that is no
        // longer pinned by any ref; a missing pin is recovery evidence, not a
        // reason to delete it.
        let remaining = git(
            shadow,
            &[
                "--git-dir",
                shadow_text,
                "for-each-ref",
                "--format=%(objectname)",
            ],
        )?;
        let remaining: std::collections::BTreeSet<&str> = remaining.lines().collect();
        if all_present_protected_objects_reachable(shadow, shadow_text, protected, &remaining) {
            // Reflogs can keep otherwise unreachable objects alive; expire them
            // before pruning. The exclusive shadow lock + host ref lock
            // serialize this against concurrent snapshot writes.
            git(
                shadow,
                &[
                    "--git-dir",
                    shadow_text,
                    "reflog",
                    "expire",
                    "--expire=now",
                    "--all",
                ],
            )?;
            git(
                shadow,
                &["--git-dir", shadow_text, "gc", "--prune=now", "--quiet"],
            )?;
            let view_policy = match retained_views {
                Some(retained) => AgentViewPrunePolicy::RecordedCompleted {
                    protected,
                    retained_views: retained,
                },
                None => AgentViewPrunePolicy::DeadCommitsOnly,
            };
            prune_dead_agent_views(shadow, shadow_text, view_policy);
        } else if let Some(retained) = retained_views {
            prune_dead_agent_views(
                shadow,
                shadow_text,
                AgentViewPrunePolicy::RecordedCompleted {
                    protected,
                    retained_views: retained,
                },
            );
        }
    } else if let Some(retained) = retained_views {
        prune_dead_agent_views(
            shadow,
            shadow_text,
            AgentViewPrunePolicy::RecordedCompleted {
                protected,
                retained_views: retained,
            },
        );
    }
    Ok(())
}

/// Reclaim unreferenced cache refs (`refs/pi-n/heads/*`, `refs/pi-n/inputs/*`),
/// dead `agent-views/` and unreachable Git objects from a retained shadow
/// repository (e.g. a standard Git project after a Run settles) without
/// removing any live Run's `refs/pi-n/runs/*` or protected commits.
#[cfg(test)]
pub(crate) fn prune_shadow_unreachable(
    shadow: &Path,
    protected: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    prune_shadow_unreachable_for_source(shadow, None, protected)
}

/// Strict lock hierarchy: `shadow_use_lock.write()` -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_unreachable_for_source(
    shadow: &Path,
    source: Option<&Path>,
    protected: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    prune_shadow_unreachable_for_source_with_views(shadow, source, protected, None)
}

/// Strict lock hierarchy: `shadow_use_lock.write()` -> `host_ref_lock`.
#[cfg(test)]
pub(crate) fn prune_shadow_unreachable_for_source_with_views(
    shadow: &Path,
    source: Option<&Path>,
    protected: &std::collections::BTreeSet<String>,
    retained_views: Option<&std::collections::BTreeSet<String>>,
) -> Result<(), String> {
    prune_shadow_unreachable_for_source_with_retention(shadow, source, || {
        Ok(Some((protected.clone(), retained_views.cloned())))
    })
}

/// Strict lock hierarchy: `shadow_use_lock.write()` -> `host_ref_lock`.
/// Resolves `protected` and optional `retained_views` *after* acquiring
/// `shadow_use_lock.write()` (returning `Ok(None)` to skip when another Run now
/// requires the shadow repository).
pub(crate) fn prune_shadow_unreachable_for_source_with_retention<F>(
    shadow: &Path,
    source: Option<&Path>,
    resolve_retention: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<
        Option<(
            std::collections::BTreeSet<String>,
            Option<std::collections::BTreeSet<String>>,
        )>,
        String,
    >,
{
    let shadow_lock = shadow_use_lock(shadow)?;
    let _shadow_guard = shadow_lock.write().map_err(|e| e.to_string())?;
    let ref_lock = source.map(host_ref_lock).transpose()?;
    let _ref_guard = ref_lock
        .as_ref()
        .map(|lock| lock.lock().map_err(|e| e.to_string()))
        .transpose()?;
    let Some((protected, retained_views)) = resolve_retention()? else {
        return Ok(());
    };
    let protected = &protected;
    let retained_views = retained_views.as_ref();
    let metadata = match fs::symlink_metadata(shadow) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(format!(
            "Refusing linked or non-directory shadow repository: {}",
            shadow.display()
        ));
    }
    let shadow_text = shadow.to_str().ok_or("Invalid shadow path")?;
    let refs = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(refname) %(objectname)",
        ],
    )?;
    let mut referenced = std::collections::BTreeSet::new();
    if let Ok(head) = git(shadow, &["--git-dir", shadow_text, "rev-parse", "--verify", "HEAD"]) {
        if !head.is_empty() {
            referenced.insert(head);
        }
    }
    let mut cache_refs = Vec::new();
    for line in refs.lines() {
        let Some((reference, object)) = line.split_once(' ') else {
            continue;
        };
        if reference.starts_with("refs/pi-n/heads/")
            || reference.starts_with("refs/pi-n/inputs/")
        {
            cache_refs.push((reference.to_string(), object.to_string()));
        } else {
            referenced.insert(object.to_string());
        }
    }
    let mut head_transaction = String::new();
    for (reference, object) in cache_refs {
        if !referenced.contains(&object) && !protected.contains(&object) {
            head_transaction.push_str(&format!("delete {reference}\n"));
        }
    }
    let removed_cache_refs = !head_transaction.is_empty();
    if removed_cache_refs {
        git_bytes(
            shadow,
            &["--git-dir", shadow_text, "update-ref", "--stdin"],
            None,
            Some(head_transaction.as_bytes()),
        )?;
    }
    let remaining = git(
        shadow,
        &[
            "--git-dir",
            shadow_text,
            "for-each-ref",
            "--format=%(objectname)",
        ],
    )?;
    let remaining: std::collections::BTreeSet<&str> = remaining.lines().collect();
    if all_present_protected_objects_reachable(shadow, shadow_text, protected, &remaining) {
        if removed_cache_refs {
            git(
                shadow,
                &[
                    "--git-dir",
                    shadow_text,
                    "reflog",
                    "expire",
                    "--expire=now",
                    "--all",
                ],
            )?;
            git(
                shadow,
                &["--git-dir", shadow_text, "gc", "--prune=now", "--quiet"],
            )?;
        } else {
            let _ = git(
                shadow,
                &["--git-dir", shadow_text, "gc", "--auto", "--quiet"],
            );
        }
        let view_policy = match retained_views {
            Some(retained) => AgentViewPrunePolicy::RecordedCompleted {
                protected,
                retained_views: retained,
            },
            None => AgentViewPrunePolicy::DeadCommitsOnly,
        };
        prune_dead_agent_views(shadow, shadow_text, view_policy);
    }
    Ok(())
}

#[derive(Copy, Clone)]
enum AgentViewPrunePolicy<'a> {
    /// Only remove `agent-views/<sha>` whose Git commit no longer exists.
    DeadCommitsOnly,
    /// Remove dead commits plus views known to belong to recorded completed
    /// Runs (`protected` minus `retained_views`), never touching uncommitted
    /// in-flight views from a concurrent active Run.
    RecordedCompleted {
        protected: &'a std::collections::BTreeSet<String>,
        retained_views: &'a std::collections::BTreeSet<String>,
    },
    /// Caller holds `shadow_use_lock.write()` with no active Graph/Planner
    /// workers and resolved `retained_views` under the lock: reclaim every
    /// view not in `retained_views` or shadow `HEAD`/published refs.
    IdleRetained {
        retained_views: &'a std::collections::BTreeSet<String>,
    },
}

/// Prune obsolete `agent-views/` directories inside `shadow` while the caller
/// already holds `shadow_use_lock(shadow)?.write()` (and no active Graph or
/// Planner work can reference unretained views). Keeps `HEAD`, published refs,
/// and every commit in `retained_views`.
pub(crate) fn prune_shadow_agent_views_locked(
    shadow: &Path,
    retained_views: &std::collections::BTreeSet<String>,
) -> usize {
    let Some(shadow_text) = shadow.to_str() else {
        return 0;
    };
    prune_dead_agent_views(
        shadow,
        shadow_text,
        AgentViewPrunePolicy::IdleRetained { retained_views },
    )
}

fn prune_dead_agent_views(
    shadow: &Path,
    shadow_text: &str,
    policy: AgentViewPrunePolicy<'_>,
) -> usize {
    let views = shadow.join("agent-views");
    let Ok(entries) = fs::read_dir(&views) else {
        return 0;
    };
    let mut keep_heads = std::collections::BTreeSet::new();
    if !matches!(policy, AgentViewPrunePolicy::DeadCommitsOnly) {
        for reference in [
            "HEAD",
            "refs/pi-n/published/source",
            "refs/pi-n/published/composed",
        ] {
            if let Ok(head) = git(
                shadow,
                &["--git-dir", shadow_text, "rev-parse", "--verify", reference],
            ) {
                if !head.is_empty() {
                    keep_heads.insert(head);
                }
            }
        }
    }
    let stale_cutoff = std::time::Duration::from_secs(3600);
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.contains(".pending-") {
            // Leave recent pending captures alone: node view capture runs
            // outside the host ref lock. Only reclaim old crash leftovers.
            if meta
                .modified()
                .ok()
                .and_then(|mtime| mtime.elapsed().ok())
                .is_some_and(|age| age > stale_cutoff)
            {
                if crate::workspace_cleanup::remove_tree(&path).is_ok() {
                    removed += 1;
                }
            }
            continue;
        }
        if matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit()) {
            let unneeded = match policy {
                AgentViewPrunePolicy::DeadCommitsOnly => false,
                AgentViewPrunePolicy::RecordedCompleted {
                    protected,
                    retained_views,
                } => {
                    protected.contains(name)
                        && !retained_views.contains(name)
                        && !keep_heads.contains(name)
                }
                AgentViewPrunePolicy::IdleRetained { retained_views } => {
                    !retained_views.contains(name) && !keep_heads.contains(name)
                }
            };
            let remove = unneeded
                || git(
                    shadow,
                    &[
                        "--git-dir",
                        shadow_text,
                        "cat-file",
                        "-e",
                        &format!("{name}^{{commit}}"),
                    ],
                )
                .is_err();
            if remove && crate::workspace_cleanup::remove_tree(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}
pub(crate) struct MergerGitView {
    path: PathBuf,
    lock: Arc<SlotGitLock>,
}
impl MergerGitView {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let lease = SlotGitGuard::acquire(path)?;
        if let Some(metadata) = private_git_dir(path) {
            if !crate::workspace_view::is_bound(path) {
                return Err(format!("Legacy/internal Git at {} is not an agent project view; prepare a complete view before launch", metadata.display()));
            }
        }
        lease
            .0
            .views
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Self {
            path: path.to_path_buf(),
            lock: lease.0.clone(),
        })
    }
}
impl Drop for MergerGitView {
    fn drop(&mut self) {
        // Never hold a relocation lease while invoking the model or emitting
        // runtime events: another actor may hold Runtime's mutex while reading
        // Git. Only discovery and the short rename itself are serialized.
        if let Ok(_lease) = SlotGitGuard::acquire(&self.path) {
            self.lock
                .views
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            if let Err(error) = hide_private_git(&self.path) {
                eprintln!("Cannot hide Graph Git metadata: {error}");
            }
        }
    }
}

pub fn is_standard_git(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    if path.join(".git").exists() {
        return true;
    }
    if let Ok(top) = git(path, &["rev-parse", "--show-toplevel"]) {
        let top_buf = PathBuf::from(top);
        if let (Ok(c1), Ok(c2)) = (path.canonicalize(), top_buf.canonicalize()) {
            if crate::path_identity::same_path(&c1, &c2) {
                return true;
            }
        }
    }
    false
}

fn canonical_workspace_path(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize()
        .map_err(|error| format!("Cannot resolve workspace path {}: {error}", path.display()))
}

pub(crate) fn normalize_workspace_display_path(path: &Path) -> String {
    crate::native::host_path(path).to_string_lossy().to_string()
}

fn shadow_repo_path_for(resolved: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    // Keep the historical hash input stable: changing it would orphan
    // existing shadow repositories and their snapshots.
    resolved.to_string_lossy().hash(&mut hasher);
    let hash = hasher.finish();
    let name = resolved
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".into());
    let safe_name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    data_root()
        .join("shadow_repos")
        .join(format!("{}_{:016x}.git", safe_name, hash))
}

pub fn shadow_repo_dir(target: &Path) -> Result<PathBuf, String> {
    let canonical = canonical_workspace_path(target)?;
    #[cfg(target_os = "macos")]
    {
        let actual =
            crate::path_identity::actual_path(&canonical).unwrap_or_else(|_| canonical.clone());
        let preferred = shadow_repo_path_for(&actual);
        if actual != canonical && !checked_shadow_directory(&preferred)? {
            let legacy = shadow_repo_path_for(&canonical);
            if checked_shadow_directory(&legacy)? {
                return Ok(legacy);
            }
        }
        return Ok(preferred);
    }
    #[cfg(not(target_os = "macos"))]
    Ok(shadow_repo_path_for(&canonical))
}

fn checked_shadow_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(format!(
            "Refusing shadow repository symlink {}",
            path.display()
        )),
        Ok(metadata) if !metadata.is_dir() => Err(format!(
            "Shadow repository path is not a directory: {}",
            path.display()
        )),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod shadow_safety_tests {
    use super::*;

    #[test]
    fn shadow_directory_validation_rejects_links_and_non_directories() {
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("outside");
        let linked = temp.path().join("linked-shadow.git");
        fs::create_dir(&outside).unwrap();
        crate::path_safety::directory_link(&outside, &linked);
        assert!(checked_shadow_directory(&linked)
            .unwrap_err()
            .contains("symlink"));
        let file = temp.path().join("file");
        fs::write(&file, "not a directory").unwrap();
        assert!(checked_shadow_directory(&file)
            .unwrap_err()
            .contains("not a directory"));
        let real = temp.path().join("real-shadow.git");
        fs::create_dir(&real).unwrap();
        assert!(checked_shadow_directory(&real).unwrap());
    }
}

const MISSING_SHADOW_ERROR: &str =
    "临时 Git 快照不存在或已回收：快照在首次派发节点时建立，发布成功后删除。请开启新对话后重试。";

const STALE_SHADOW_ERROR: &str = "临时 Git 快照不存在：Compile 运行的快照在首次派发节点时建立，并在发布成功后回收。请开启新对话后重试。";

/// Return the existing host-only source database (Git or plain-directory binding).
/// Never creates, initializes, follows a symlink, or invokes Git.
pub fn shadow_repo_if_exists(target: &Path) -> Result<Option<PathBuf>, String> {
    let shadow = shadow_repo_dir(target)?;
    match checked_shadow_directory(&shadow)? {
        true => Ok(Some(shadow)),
        false => Ok(None),
    }
}

fn missing_shadow_error(target: &Path) -> String {
    format!("{STALE_SHADOW_ERROR}（工作区：{}）", target.display())
}

fn copy_shadow_git_settings(source: &Path, shadow: &Path) -> Result<(), String> {
    let shadow_text = shadow.to_str().ok_or("Invalid shadow path")?;
    for key in [
        "core.autocrlf",
        "core.eol",
        "core.filemode",
        "core.symlinks",
        "core.ignorecase",
        "core.safecrlf",
    ] {
        if let Ok(value) = git(source, &["config", "--local", "--get", key]) {
            git(source, &["--git-dir", shadow_text, "config", key, &value])?;
        }
    }
    // Local filter drivers are needed when .gitattributes refers to a filter
    // that is not defined in the global/system config. Only filter.* keys are
    // copied; remotes, credentials and other local settings stay out.
    if let Ok(entries) = git(
        source,
        &["config", "--local", "--null", "--get-regexp", "^filter\\."],
    ) {
        for entry in entries.split('\0').filter(|entry| !entry.is_empty()) {
            let Some((key, value)) = entry.split_once('\n') else {
                continue;
            };
            if !key.starts_with("filter.") {
                continue;
            }
            git(
                source,
                &["--git-dir", shadow_text, "config", "--add", key, value],
            )?;
        }
    }
    // .git/info/attributes is local (not a project file) and can alter text
    // conversion or filters. Mirror it into the private repository.
    if let Ok(info) = git(
        source,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/attributes",
        ],
    ) {
        let info = PathBuf::from(info);
        if info.is_file() {
            let destination = shadow.join("info");
            fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
            fs::copy(&info, destination.join("attributes")).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn ensure_shadow_metadata(target: &Path) -> Result<PathBuf, String> {
    let canonical_target = canonical_workspace_path(target)?;
    if let Some(reason) = prohibited_workspace_reason(&canonical_target) {
        return Err(reason);
    }
    let shadow_dir = shadow_repo_dir(&canonical_target)?;
    let shadow_parent = data_root().join("shadow_repos");
    if !checked_shadow_directory(&shadow_parent)? {
        fs::create_dir_all(&shadow_parent).map_err(|e| e.to_string())?;
        checked_shadow_directory(&shadow_parent)?;
    }
    if !checked_shadow_directory(&shadow_dir)? || !shadow_dir.join("HEAD").is_file() {
        fs::create_dir_all(&shadow_dir).map_err(|e| e.to_string())?;
        checked_shadow_directory(&shadow_dir)?;
        let git_dir_str = shadow_dir.to_str().ok_or("Invalid shadow path")?;
        let work_tree_str = canonical_target.to_str().ok_or("Invalid target path")?;
        let format = if is_standard_git(&canonical_target) {
            git(
                &canonical_target,
                &["rev-parse", "--show-object-format=storage"],
            )?
        } else {
            "sha1".into()
        };
        git(
            &canonical_target,
            &[
                "--git-dir",
                git_dir_str,
                "--work-tree",
                work_tree_str,
                "init",
                &format!("--object-format={format}"),
            ],
        )?;
        if is_standard_git(&canonical_target) {
            copy_shadow_git_settings(&canonical_target, &shadow_dir)?;
        }
        #[cfg(target_os = "macos")]
        git(
            &canonical_target,
            &[
                "--git-dir",
                git_dir_str,
                "config",
                "core.precomposeunicode",
                "false",
            ],
        )?;
    }
    if !checked_shadow_directory(&shadow_dir)? {
        return Err(format!(
            "Shadow repository is missing: {}",
            shadow_dir.display()
        ));
    }
    Ok(shadow_dir)
}

/// Initialize the host-only source database without collecting live files.
/// The source is read-only; even the first node import must never write a ref
/// or an internal commit into the user's .git.
/// Callers must hold `shadow_use_lock` (before `host_ref_lock`) per the strict
/// lock hierarchy.
fn ensure_graph_metadata(target: &Path) -> Result<PathBuf, String> {
    let shadow = ensure_shadow_metadata(target)?;
    if is_standard_git(target) {
        if let Ok(head) = git(target, &["rev-parse", "HEAD"]) {
            if repository_git(target, &["cat-file", "-e", &format!("{head}^{{commit}}")]).is_err() {
                let url = git_file_url(target)?;
                repository_git(
                    target,
                    &[
                        "fetch",
                        "-q",
                        "--no-tags",
                        "--no-write-fetch-head",
                        "--no-auto-gc",
                        &url,
                        &head,
                    ],
                )?;
            }
        }
    }
    Ok(shadow)
}

fn bridge_plain_snapshot(target: &Path) -> Result<String, String> {
    let head = repository_git(target, &["rev-parse", "HEAD"])?;
    if let (Ok(published), Ok(composed)) = (
        repository_git(
            target,
            &["rev-parse", "--verify", "refs/pi-n/published/source"],
        ),
        repository_git(
            target,
            &["rev-parse", "--verify", "refs/pi-n/published/composed"],
        ),
    ) {
        if repository_git(target, &["merge-base", "--is-ancestor", &published, &head]).is_ok()
            && repository_git(target, &["merge-base", "--is-ancestor", &composed, &head]).is_err()
        {
            let tree = repository_git(target, &["rev-parse", &format!("{head}^{{tree}}")])?;
            let bridge = repository_git(
                target,
                &[
                    "commit-tree",
                    &tree,
                    "-p",
                    &head,
                    "-p",
                    &composed,
                    "-m",
                    SNAPSHOT_COMMIT_MESSAGE,
                ],
            )?;
            repository_git(target, &["update-ref", "HEAD", &bridge])?;
            return Ok(bridge);
        }
    }
    Ok(head)
}

fn rollback_shadow_head(canonical: &Path, prior_head: Option<&str>) {
    if let Some(prev) = prior_head {
        let _ = repository_git(canonical, &["update-ref", "HEAD", prev]);
    } else if let Ok(sym) = repository_git(canonical, &["symbolic-ref", "HEAD"]) {
        let _ = repository_git(canonical, &["update-ref", "-d", &sym]);
    }
}

/// Materialize the external shadow repository for a plain directory: create
/// the metadata when needed, then force-collect the current source files into
/// one commit so a usable `HEAD` exists. This is the only lazy creation point.
pub fn materialize_shadow_repo(target: &Path, exclusions: &[String]) -> Result<String, String> {
    let canonical = canonical_workspace_path(target)?;
    let shadow_path = shadow_repo_dir(&canonical)?;
    let shadow_lock = shadow_use_lock(&shadow_path)?;
    let _shadow_guard = shadow_lock.read().map_err(|e| e.to_string())?;
    let index_lock = host_index_lock(&canonical)?;
    let _index_guard = index_lock.lock().map_err(|e| e.to_string())?;
    let shadow = {
        let lock = host_ref_lock(&canonical)?;
        let _guard = lock.lock().map_err(|e| e.to_string())?;
        let shadow = ensure_shadow_metadata(&canonical)?;
        let git_dir = shadow.to_str().ok_or("Invalid shadow path")?;
        let head_exists = git(
            &canonical,
            &["--git-dir", git_dir, "rev-parse", "-q", "--verify", "HEAD"],
        )
        .is_ok();
        if !head_exists {
            // A crashed first collection can leave a stale lock behind. Only a
            // missing `HEAD` justifies removing it; a valid repository keeps its lock.
            let lock = shadow.join("index.lock");
            if lock.exists() {
                fs::remove_file(&lock).map_err(|error| error.to_string())?;
            }
        }
        shadow
    };
    let git_dir = shadow.to_str().ok_or("Invalid shadow path")?;
    let work_tree = canonical.to_str().ok_or("Invalid target path")?;
    let inspected = crate::workspace_view::inspect_source_scoped_with_stats(&canonical, exclusions)?;
    let identity = crate::workspace_view::view_identity(&inspected.view)?;
    crate::workspace_view::stage_project_with_view(&canonical, &shadow, &inspected.view)?;
    let lock = host_ref_lock(&canonical)?;
    let _guard = lock.lock().map_err(|e| e.to_string())?;
    let prior_head = git(
        &canonical,
        &["--git-dir", git_dir, "rev-parse", "-q", "--verify", "HEAD"],
    )
    .ok();
    let head_exists = prior_head.is_some();
    let mut commit = vec![
        "--git-dir",
        git_dir,
        "--work-tree",
        work_tree,
        "commit",
        "-q",
    ];
    let mut head_moved = false;
    if !head_exists {
        // First collection of an empty or populated directory needs a HEAD.
        commit.push("--allow-empty");
    } else {
        let staged = git(
            &canonical,
            &[
                "--git-dir",
                git_dir,
                "--work-tree",
                work_tree,
                "diff",
                "--cached",
                "--name-only",
            ],
        )?;
        if staged.trim().is_empty() {
            // Git omits empty directories and most filesystem metadata. Reuse
            // HEAD only when its recorded project view is still equivalent.
            let head = bridge_plain_snapshot(&canonical)?;
            head_moved = prior_head.as_deref() != Some(head.as_str());
            let changed = match crate::workspace_view::source_record_changed(
                &canonical,
                &head,
                &inspected.view,
            ) {
                Ok(changed) => changed,
                Err(error) => {
                    if head_moved {
                        rollback_shadow_head(&canonical, prior_head.as_deref());
                    }
                    return Err(error);
                }
            };
            if !changed {
                if !crate::workspace_view::has_record(&canonical, &head) {
                    if let Err(error) = crate::workspace_view::capture_source_with_inspection(
                        &canonical, &head, &identity, exclusions, inspected,
                    ) {
                        if head_moved {
                            rollback_shadow_head(&canonical, prior_head.as_deref());
                        }
                        return Err(error);
                    }
                }
                return Ok(head);
            }
            commit.push("--allow-empty");
        }
    }
    commit.extend(["-m", "Pi^n source snapshot"]);
    if let Err(error) = git(&canonical, &commit) {
        if head_moved {
            rollback_shadow_head(&canonical, prior_head.as_deref());
        }
        return Err(error);
    }
    let head = match bridge_plain_snapshot(&canonical) {
        Ok(head) => head,
        Err(error) => {
            rollback_shadow_head(&canonical, prior_head.as_deref());
            return Err(error);
        }
    };
    if !crate::workspace_view::has_record(&canonical, &head) {
        if let Err(error) = crate::workspace_view::capture_source_with_inspection(
            &canonical, &head, &identity, exclusions, inspected,
        ) {
            rollback_shadow_head(&canonical, prior_head.as_deref());
            return Err(error);
        }
    }
    Ok(head)
}

pub fn remove_shadow_repo(target: &Path) -> Result<(), String> {
    remove_shadow_repo_if(target, |_| Ok(true))
}

pub(crate) fn remove_shadow_repo_if(
    target: &Path,
    reclaimable: impl FnOnce(&Path) -> Result<bool, String>,
) -> Result<(), String> {
    let canonical = canonical_workspace_path(target)?;
    let shadow = shadow_repo_dir(&canonical)?;
    // Acquire locks in the strict hierarchy: shadow_use_lock (write) ->
    // host_index_lock -> host_ref_lock so removal can never race a reader or
    // concurrent snapshot materialization.
    let shadow_lock = shadow_use_lock(&shadow)?;
    let _shadow_guard = shadow_lock.write().map_err(|e| e.to_string())?;
    let index_lock = host_index_lock(&canonical)?;
    let _index_guard = index_lock.lock().map_err(|e| e.to_string())?;
    let ref_lock = host_ref_lock(&canonical)?;
    let _ref_guard = ref_lock.lock().map_err(|e| e.to_string())?;
    if !checked_shadow_directory(&data_root().join("shadow_repos"))?
        || !checked_shadow_directory(&shadow)?
        || !reclaimable(&shadow)?
    {
        return Ok(());
    }
    crate::workspace_cleanup::remove_tree(&shadow).map_err(|error| error.to_string())
}

pub fn pick_folder() -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
            try
                tell application (path to frontmost application as text)
                    set chosenFolder to choose folder with prompt "请选择本地项目文件夹"
                    return POSIX path of chosenFolder
                end tell
            on error number -128
                return ""
            end try
        "#;
        let mut output = Command::new("osascript").arg("-e").arg(script).output();

        if !matches!(&output, Ok(out) if out.status.success()) {
            // Without Automation permission for the frontmost app, the dialog
            // belongs to this background osascript process; activate it so the
            // picker is not hidden behind the browser.
            let fallback_script = r#"
                try
                    activate
                    set chosenFolder to choose folder with prompt "请选择本地项目文件夹"
                    return POSIX path of chosenFolder
                on error number -128
                    return ""
                end try
            "#;
            output = Command::new("osascript")
                .arg("-e")
                .arg(fallback_script)
                .output();
        }

        match output {
            Ok(out) if out.status.success() => {
                let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !path_str.is_empty() {
                    Ok(Some(PathBuf::from(path_str)))
                } else {
                    Ok(None)
                }
            }
            Ok(out) => Err(format!(
                "macOS folder picker failed with exit status: {}",
                out.status
            )),
            Err(err) => Err(format!("macOS folder picker is unavailable: {err}")),
        }
    }
    #[cfg(target_os = "windows")]
    {
        // The script is constant: the selected path is returned through stdout,
        // never interpolated into PowerShell source. The backend is a background
        // process, so an unowned dialog can open behind the browser that started
        // the request. Give it an invisible topmost owner so the picker is
        // always visible above the page the user clicked from.
        let script = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
[System.Windows.Forms.Application]::EnableVisualStyles()
$owner = New-Object System.Windows.Forms.Form
$owner.Text = 'Pi^n folder picker'
$owner.TopMost = $true
$owner.ShowInTaskbar = $false
$owner.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
$owner.StartPosition = [System.Windows.Forms.FormStartPosition]::CenterScreen
$owner.Size = New-Object System.Drawing.Size(1, 1)
$owner.Opacity = 0
$owner.Show()
try {
  $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
  $dialog.Description = 'Select a project folder'
  $dialog.ShowNewFolderButton = $false
  if ($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
    [Console]::Out.WriteLine($dialog.SelectedPath)
  }
} finally {
  $owner.Close()
  $owner.Dispose()
}
"#;
        let output = Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                script,
            ])
            .output()
            .map_err(|error| format!("Windows folder picker is unavailable: {error}"))?;
        if !output.status.success() {
            return Err(
                "Windows folder picker failed; use the absolute path prompt instead".into(),
            );
        }
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((!path.is_empty()).then(|| PathBuf::from(path)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(None)
    }
}

pub fn pick_repository() -> Result<PickResult, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let folder = match pick_folder() {
            Ok(Some(folder)) => folder,
            Ok(None) => {
                return Ok(PickResult {
                    supported: true,
                    repository: None,
                    cancelled: true,
                });
            }
            Err(err) => {
                eprintln!("Native folder picker unavailable: {err}");
                return Ok(PickResult {
                    supported: false,
                    repository: None,
                    cancelled: false,
                });
            }
        };

        let info = inspect_directory(Some(&folder))?;
        if let Some(info) = info {
            Ok(PickResult {
                supported: true,
                repository: Some(info),
                cancelled: false,
            })
        } else {
            Err(format!(
                "所选目录「{}」无法初始化为有效工作区。",
                folder.display()
            ))
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(PickResult {
            supported: false,
            repository: None,
            cancelled: false,
        })
    }
}

/// Navigation needs a directory identity, not a Git repository or its state.
/// Preserve the selected directory even when its .git metadata is unavailable.
/// Workspace size is not checked on folder discovery or binding; it is deferred
/// to Compile Runs that isolate parallel node workspaces.
pub fn inspect_directory(target: Option<&Path>) -> Result<Option<WorkspaceDirectory>, String> {
    let candidate = match target {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir().map_err(|error| error.to_string())?,
    };
    if !candidate.is_dir() {
        return Ok(None);
    }
    let canonical = canonical_workspace_path(&candidate)?;
    #[cfg(target_os = "macos")]
    let canonical = crate::path_identity::actual_path(&canonical).unwrap_or(canonical);
    validate_binding(&canonical)?;
    let path = normalize_workspace_display_path(&canonical);
    let name = canonical
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.clone());
    Ok(Some(WorkspaceDirectory { path, name }))
}

fn detect_git_metadata_fast(candidate: &Path) -> Option<(PathBuf, String, String)> {
    // Use `open` (not `discover`) so a corrupt `.git` entry inside `candidate`
    // never climbs into an unrelated parent repository.
    let repo = git2::Repository::open(candidate).ok()?;
    let workdir = repo.workdir()?;
    let top_level = workdir
        .canonicalize()
        .unwrap_or_else(|_| workdir.components().collect());
    let (branch, head) = match repo.head() {
        Ok(reference) => {
            let branch = if repo.head_detached().unwrap_or(false) {
                "HEAD".to_string()
            } else {
                reference.shorthand().unwrap_or("HEAD").to_string()
            };
            let head = reference
                .peel_to_commit()
                .ok()
                .and_then(|commit| commit.as_object().short_id().ok())
                .and_then(|buf| buf.as_str().ok().map(str::to_owned))
                .unwrap_or_default();
            (branch, head)
        }
        Err(_) => ("HEAD".to_string(), String::new()),
    };
    Some((top_level, branch, head))
}

/// Git-aware metadata for execution and internal discovery. Sidebar navigation
/// uses `inspect_directory` instead. Workspace size is deferred to Compile Runs
/// that isolate parallel node workspaces.
pub fn detect(target: Option<&Path>) -> Result<Option<RepositoryInfo>, String> {
    let candidate = match target {
        Some(path) => {
            if !path.exists() {
                return Ok(None);
            }
            path.to_path_buf()
        }
        None => match std::env::current_dir() {
            Ok(dir) => dir,
            Err(_) => return Ok(None),
        },
    };
    if let Some(reason) = prohibited_workspace_reason(&candidate) {
        return Err(reason);
    }

    if is_standard_git(&candidate) {
        let (top_level, branch, head) = match detect_git_metadata_fast(&candidate) {
            Some(metadata) => metadata,
            None => {
                let top_level = match git(&candidate, &["rev-parse", "--show-toplevel"]) {
                    Ok(top) => PathBuf::from(top),
                    Err(_) => return Ok(None),
                };
                let branch = git(&top_level, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .unwrap_or_else(|_| "HEAD".into());
                let head = git(&top_level, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
                (top_level, branch, head)
            }
        };
        #[cfg(target_os = "macos")]
        let top_level = crate::path_identity::actual_path(&top_level).unwrap_or(top_level);
        let path_str = normalize_workspace_display_path(&top_level);
        let name = top_level
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path_str.clone());
        // 避免在添加/检测工作区时全量递归扫描大仓库的 untracked 状态导致 CPU 与 I/O 过载；
        // 前端仅消费分支与提交元信息，初始 clean 状态默认为 true。
        let clean = true;

        Ok(Some(RepositoryInfo {
            path: path_str,
            name,
            branch,
            head,
            clean,
            is_shadow: false,
        }))
    } else if candidate.is_dir() {
        // A pure filesystem report: never create, read or delete shadow Git
        // metadata here. The snapshot is materialized lazily on first dispatch.
        let canonical = canonical_workspace_path(&candidate)?;
        #[cfg(target_os = "macos")]
        let canonical = crate::path_identity::actual_path(&canonical).unwrap_or(canonical);
        let path_str = normalize_workspace_display_path(&canonical);
        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path_str.clone());

        Ok(Some(RepositoryInfo {
            path: path_str,
            name,
            branch: "shadow".into(),
            head: String::new(),
            clean: true,
            is_shadow: true,
        }))
    } else {
        Ok(None)
    }
}

// Read-only hot paths use libgit2 rather than spawning Git for every node
// state check. Leave mutations and uncommon porcelain states to Git CLI.
fn git_read(cwd: &Path, args: &[&str]) -> Option<Result<String, String>> {
    // Source/parent queries explicitly select the host-only shadow database.
    // Recognize only these simple absolute bindings; relative paths, extra
    // options and mutations keep their exact CLI behavior. Never discover the
    // source's visible .git in place of the explicitly requested database.
    let (explicit, args) = match args {
        ["--git-dir", dir, "--work-tree", _, rest @ ..] if Path::new(dir).is_absolute() => {
            (Some(*dir), rest)
        }
        ["--git-dir", dir, rest @ ..] if Path::new(dir).is_absolute() => (Some(*dir), rest),
        _ => (None, args),
    };
    let supported = matches!(
        args,
        ["rev-parse", "HEAD"]
            | ["rev-parse", "--verify", "HEAD"]
            | ["status", "--porcelain"]
            | ["diff", "--name-only", "--diff-filter=U"]
            | ["merge-base", "--is-ancestor", _, _]
    ) || matches!(args, ["rev-parse", spec] if spec.starts_with("refs/pi-n/"))
        || matches!(args, ["rev-parse", "--verify", spec]
            if explicit.is_some() && spec.starts_with("refs/pi-n/"));
    if !supported {
        return None;
    }
    let private = explicit.map(PathBuf::from).or_else(|| private_git_dir(cwd));
    if private.is_some() {
        // libgit2 does not implement Git's replacement/graft semantics. Only
        // direct HEAD/ref reads are equivalent here, not ancestry or revision
        // expressions. A slot's empty conflict index is also safe to inspect;
        // arbitrary explicit repositories keep CLI's worktree/index checks.
        let direct_ref = match args {
            ["rev-parse", spec] | ["rev-parse", "--verify", spec] => {
                *spec == "HEAD" || git2::Reference::is_valid_name(spec)
            }
            _ => false,
        };
        let slot_conflicts =
            explicit.is_none() && args == ["diff", "--name-only", "--diff-filter=U"];
        if !direct_ref && !slot_conflicts {
            return None;
        }
    }
    let repo = match &private {
        Some(metadata) => git2::Repository::open_ext(
            metadata,
            // --git-dir must identify this database, never a nested .git or
            // an ancestor checkout discovered from a malformed metadata path.
            git2::RepositoryOpenFlags::NO_SEARCH | git2::RepositoryOpenFlags::NO_DOTGIT,
            &[] as &[&std::ffi::OsStr],
        ),
        None => git2::Repository::open(cwd),
    }
    .ok()?;
    // Git status/diff invoked from a subdirectory are scoped to that path;
    // libgit2 reports repository-wide results unless a pathspec is supplied.
    if matches!(
        args,
        ["status", "--porcelain"] | ["diff", "--name-only", "--diff-filter=U"]
    ) && private.is_none()
        && !repo
            .workdir()
            .and_then(|dir| dir.canonicalize().ok())
            .is_some_and(|workdir| crate::path_identity::same_path(&workdir, cwd))
    {
        return None;
    }
    if args[0] == "rev-parse" {
        let (verify, spec) = match args {
            ["rev-parse", "HEAD"] | ["rev-parse", "--verify", "HEAD"] => (true, "HEAD"),
            ["rev-parse", spec] | ["rev-parse", "--verify", spec]
                if spec.starts_with("refs/pi-n/") =>
            {
                (true, *spec)
            }
            _ => (false, ""),
        };
        if verify {
            let result = repo
                .revparse_single(spec)
                .map(|object| object.id().to_string())
                .map_err(|e| e.to_string());
            // Preserve CLI diagnostics and unsupported repository states.
            if private.is_some() && result.is_err() {
                return None;
            }
            return Some(result);
        }
    }
    if let ["merge-base", "--is-ancestor", ancestor, descendant] = args {
        let result = (|| -> Result<String, String> {
            let ancestor = repo
                .revparse_single(ancestor)
                .map_err(|e| e.to_string())?
                .id();
            let descendant = repo
                .revparse_single(descendant)
                .map_err(|e| e.to_string())?
                .id();
            let contained = ancestor == descendant
                || repo
                    .graph_descendant_of(descendant, ancestor)
                    .map_err(|e| e.to_string())?;
            if contained {
                Ok(String::new())
            } else {
                Err("Not an ancestor".into())
            }
        })();
        return Some(result);
    }
    if args == ["status", "--porcelain"] {
        let result = (|| -> Result<String, String> {
            let mut options = git2::StatusOptions::new();
            options.include_untracked(true);
            let statuses = repo
                .statuses(Some(&mut options))
                .map_err(|e| e.to_string())?;
            let mut lines = Vec::new();
            for entry in statuses.iter() {
                let status = entry.status();
                // Preserve Git's exact output for rename/copy/conflict and
                // other uncommon cases rather than approximating them.
                if status.intersects(
                    git2::Status::CONFLICTED
                        | git2::Status::INDEX_RENAMED
                        | git2::Status::WT_RENAMED
                        | git2::Status::INDEX_TYPECHANGE
                        | git2::Status::WT_TYPECHANGE,
                ) {
                    return Err("unsupported porcelain status".into());
                }
                let index = if status.contains(git2::Status::INDEX_NEW) {
                    'A'
                } else if status.contains(git2::Status::INDEX_DELETED) {
                    'D'
                } else if status.contains(git2::Status::INDEX_MODIFIED) {
                    'M'
                } else {
                    ' '
                };
                let worktree = if status.contains(git2::Status::WT_DELETED) {
                    'D'
                } else if status.contains(git2::Status::WT_MODIFIED) {
                    'M'
                } else {
                    ' '
                };
                let path = entry.path().map_err(|_| "Invalid Git path")?;
                if path
                    .chars()
                    .any(|ch| ch.is_control() || ch == '"' || ch == '\\')
                {
                    return Err("Git must quote this path".into());
                }
                if status.contains(git2::Status::WT_NEW) {
                    // Untracked Finder/AppleDouble files are not project output.
                    if is_host_metadata(path) {
                        continue;
                    }
                    lines.push(format!("?? {path}"));
                } else if index != ' ' || worktree != ' ' {
                    lines.push(format!("{index}{worktree} {path}"));
                }
            }
            Ok(lines.join("\n"))
        })();
        if result.is_ok() {
            return Some(result);
        }
        // Use CLI on unsupported states or libgit2 errors.
    }
    if args == ["diff", "--name-only", "--diff-filter=U"] {
        let result = (|| -> Result<String, String> {
            let index = repo.index().map_err(|e| e.to_string())?;
            let mut paths = Vec::new();
            for conflict in index.conflicts().map_err(|e| e.to_string())? {
                let conflict = conflict.map_err(|e| e.to_string())?;
                if let Some(entry) = conflict.our.or(conflict.their).or(conflict.ancestor) {
                    paths.push(String::from_utf8_lossy(&entry.path).into_owned());
                }
            }
            Ok(paths.join("\n"))
        })();
        // Nonempty conflicts need Git's path quoting and ordering. The common
        // empty case is index-only, even with an independent visible .git.
        if private.is_some() && !matches!(&result, Ok(paths) if paths.is_empty()) {
            return None;
        }
        return Some(result);
    }
    None
}

#[cfg(windows)]
fn git_cli_path(value: &str) -> String {
    // Git for Windows cannot open Win32 extended-length paths supplied as
    // --git-dir/--work-tree, even though Rust's canonicalize() returns them.
    if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        value.strip_prefix(r"\\?\").unwrap_or(value).to_string()
    }
}

#[cfg(all(test, windows))]
#[test]
fn git_cli_path_handles_windows_extended_paths() {
    assert_eq!(
        git_cli_path(r"\\?\D:\project\shadow.git"),
        r"D:\project\shadow.git"
    );
    assert_eq!(
        git_cli_path(r"\\?\UNC\server\share\repo"),
        r"\\server\share\repo"
    );
}

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

fn git_failure_cause(output: &std::process::Output) -> Option<&'static str> {
    #[cfg(windows)]
    if output.status.code().map(|code| code as u32) == Some(0xC000_013A) {
        return Some("Git was interrupted by a console control event (Ctrl+C/Ctrl+Break) or another process termination request");
    }
    #[cfg(unix)]
    if output.status.signal() == Some(libc::SIGINT) {
        return Some("Git was interrupted by SIGINT (Ctrl+C)");
    }
    None
}

fn git_command_failure(cwd: &Path, args: &[&str], output: &std::process::Output) -> String {
    let status = output.status.to_string();
    #[cfg(windows)]
    let status = match output.status.code() {
        Some(code) => format!("{status}, Windows status 0x{:08X}", code as u32),
        None => status,
    };
    // A terminated/crashed Git process can leave only warnings on stderr.
    // Always retain its exit status and both streams, not just the warnings.
    let mut message = format!("git {args:?} failed in {} ({status})", cwd.display());
    if let Some(cause) = git_failure_cause(output) {
        message.push_str(&format!("\n{cause}."));
    }
    for (label, bytes) in [("stderr", &output.stderr), ("stdout", &output.stdout)] {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim();
        if !text.is_empty() {
            message.push_str(&format!("\n{label}:\n{text}"));
        }
    }
    message
}

/// Host Git is a background utility, never an interactive console program.
/// Keep it out of the backend's console so Ctrl+C/Ctrl+Break aimed at the
/// service cannot abort a snapshot commit that is still writing Git metadata.
fn configure_host_git(command: &mut Command) {
    command.stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                                             // Internal evidence/pack paths can exceed MAX_PATH even for a short
                                             // project. This is a host-plumbing option, never a project config edit.
        command.args(["-c", "core.longpaths=true"]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

pub fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let _lease = SlotGitGuard::acquire(cwd)?;
    if private_git_dir(cwd).is_some()
        && cwd.join(".git").exists()
        && !crate::workspace_view::is_bound(cwd)
    {
        return Err("Graph node created unexpected Git metadata".into());
    }
    if let Some(result) = git_read(cwd, args) {
        return result;
    }
    let bytes = git_bytes(cwd, args, None, None)?;
    if args.contains(&"-z") {
        String::from_utf8(bytes).map_err(|_| "Non-UTF-8 Git paths are unsupported".into())
    } else {
        Ok(String::from_utf8_lossy(&bytes).trim().into())
    }
}

/// Merge in a materialized Graph workspace, not in the user's repository.
pub(crate) fn merge_graph_head(cwd: &Path, head: &str) -> Result<String, String> {
    // On Git for Windows, cached and parallel stat checks can disagree about
    // a clean worktree. Merge's internal `stash create` then exits 1 even
    // though its refreshed index found nothing to save (`fatal: stash failed`).
    // Use one consistent stat path for this merge and its Git subprocesses.
    let mut args = Vec::new();
    #[cfg(windows)]
    args.extend(["-c", "core.fscache=false", "-c", "core.preloadIndex=false"]);
    args.extend(["merge", "--no-edit", "--no-ff", head]);
    git(cwd, &args)
}

pub(crate) fn project_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let bytes = project_git_bytes(cwd, args, None)?;
    let text = String::from_utf8(bytes).map_err(|_| "Non-UTF-8 project Git output")?;
    Ok(if args.contains(&"-z") || args.contains(&"--null") {
        text
    } else {
        text.trim_end_matches(['\r', '\n']).into()
    })
}

pub(crate) fn project_git_bytes(
    cwd: &Path,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    run_git_bytes(cwd, args, None, input, true)
}

pub(crate) fn git_bytes(
    cwd: &Path,
    args: &[&str],
    index: Option<&Path>,
    input: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    run_git_bytes(cwd, args, index, input, false)
}

/// Git reports patch-check diagnostics with exit 2; all other failures remain
/// infrastructure errors, rather than instructions for an agent to bypass Git.
fn run_patch_check(cwd: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let (output, code) = run_git_bytes_allowing(cwd, args, None, None, false, &[2])?;
    if code == Some(2) {
        let diagnostic = String::from_utf8_lossy(&output).trim().to_string();
        if diagnostic.is_empty() {
            return Err("Git patch check failed without diagnostics".into());
        }
        // A per-path .gitattributes whitespace rule overrides core.whitespace.
        // Ignore its style diagnostics, never conflict markers or unknown errors.
        let mut lines = diagnostic.lines().peekable();
        while let Some(line) = lines.next() {
            let issue = line.rsplit_once(": ").map(|(_, issue)| issue);
            if issue == Some("new blank line at EOF.") {
                continue;
            }
            let style_only = issue.and_then(|issue| issue.strip_suffix('.')).is_some_and(|issue| {
                issue.split(", ").all(|kind| matches!(kind,
                    "trailing whitespace" | "space before tab in indent" | "indent with spaces" | "tab in indent"))
            });
            if !style_only || lines.next_if(|detail| detail.starts_with('+')).is_none() {
                return Ok(Some(diagnostic));
            }
        }
        Ok(None)
    } else {
        Ok(None)
    }
}

// Disable whitespace heuristics so `--check` validates conflict markers without
// falsely rejecting Markdown two-space line breaks, EOF blank lines, or CRLF.
const CONFLICT_MARKER_ONLY_WHITESPACE: &str =
    "core.whitespace=-blank-at-eol,-blank-at-eof,-space-before-tab,-indent-with-non-tab,-tab-in-indent,-cr-at-eol";

pub(crate) fn check_staged_patch(cwd: &Path, paths: &[String]) -> Result<Option<String>, String> {
    let mut args = vec![
        "-c",
        CONFLICT_MARKER_ONLY_WHITESPACE,
        "--literal-pathspecs",
        "diff",
        "--cached",
        "--check",
        "--no-ext-diff",
        "--no-textconv",
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    run_patch_check(cwd, &args)
}

pub(crate) fn check_staged_patch_against(
    cwd: &Path,
    base: &str,
    paths: &[String],
) -> Result<Option<String>, String> {
    let mut args = vec![
        "-c",
        CONFLICT_MARKER_ONLY_WHITESPACE,
        "--literal-pathspecs",
        "diff",
        "--cached",
        "--check",
        "--no-ext-diff",
        "--no-textconv",
        base,
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    run_patch_check(cwd, &args)
}

pub(crate) fn check_committed_patch(
    cwd: &Path,
    base: &str,
    head: &str,
    paths: &[String],
) -> Result<Option<String>, String> {
    let mut args = vec![
        "-c",
        CONFLICT_MARKER_ONLY_WHITESPACE,
        "--literal-pathspecs",
        "diff",
        "--check",
        "--no-ext-diff",
        "--no-textconv",
        base,
        head,
        "--",
    ];
    args.extend(paths.iter().map(String::as_str));
    run_patch_check(cwd, &args)
}

#[cfg(test)]
thread_local! {
    pub(crate) static GIT_PROCESSES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn run_git_bytes(
    cwd: &Path,
    args: &[&str],
    index: Option<&Path>,
    input: Option<&[u8]>,
    project_view: bool,
) -> Result<Vec<u8>, String> {
    run_git_bytes_allowing(cwd, args, index, input, project_view, &[]).map(|(bytes, _)| bytes)
}

fn run_git_bytes_allowing(
    cwd: &Path,
    args: &[&str],
    index: Option<&Path>,
    input: Option<&[u8]>,
    project_view: bool,
    allowed_failures: &[i32],
) -> Result<(Vec<u8>, Option<i32>), String> {
    let _lease = SlotGitGuard::acquire(cwd)?;
    let metadata = if project_view {
        None
    } else {
        private_git_dir(cwd)
    };
    let mut command_args = Vec::new();
    let explicit_git_dir = args
        .first()
        .is_some_and(|arg| *arg == "--git-dir" || arg.starts_with("--git-dir="));
    if !explicit_git_dir {
        if let Some(metadata) = &metadata {
            if cwd.join(".git").exists() && !crate::workspace_view::is_bound(cwd) {
                return Err("Graph node created unexpected Git metadata".into());
            }
            command_args.extend([
                "--git-dir",
                metadata.to_str().ok_or("Invalid private Git path")?,
                "--work-tree",
                cwd.to_str().ok_or("Invalid workspace path")?,
            ]);
        }
    }
    command_args.extend_from_slice(args);
    let args = command_args.as_slice();
    use std::io::Write;
    use std::process::Stdio;
    #[cfg(windows)]
    let cli_args: Vec<String> = args
        .iter()
        .enumerate()
        .map(|(i, arg)| {
            if i > 0 && matches!(args[i - 1], "--git-dir" | "--work-tree") {
                git_cli_path(arg)
            } else {
                (*arg).to_string()
            }
        })
        .collect();
    #[cfg(not(windows))]
    let cli_args = args;
    let hooks_path = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let hooks_config = format!("core.hooksPath={hooks_path}");
    let mut command = Command::new(crate::native::trusted_git()?);
    configure_host_git(&mut command);
    crate::native::clear_git_environment(&mut command);
    if let Some(owner) = project_view
        .then(|| crate::workspace_view::owner(cwd))
        .flatten()
    {
        let state = crate::workspace_state::process_root(owner)?;
        command
            .env("HOME", crate::native::host_path(&state.join(".agent-home")))
            .env(
                "USERPROFILE",
                crate::native::host_path(&state.join(".agent-home")),
            )
            .env(
                "XDG_CONFIG_HOME",
                crate::native::host_path(&state.join(".agent-home/.config")),
            )
            .env(
                "GIT_CONFIG_GLOBAL",
                crate::native::host_path(&state.join(".git-config/global")),
            )
            .env(
                "GIT_CEILING_DIRECTORIES",
                crate::native::host_path(owner.parent().ok_or("Missing project parent")?),
            );
    }
    #[cfg(windows)]
    if !project_view {
        command.args(["-c", "core.longpaths=true"]);
    }
    #[cfg(target_os = "macos")]
    if !project_view {
        command.args(["-c", "core.precomposeunicode=false"]);
    }
    if !project_view {
        if args.contains(&"--check") {
            // run_patch_check classifies Git's diagnostic headers and excerpts.
            command.env("LC_ALL", "C").args(["-c", "color.diff=false"]);
        }
        command.args([
            "-c",
            hooks_config.as_str(),
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=Pi^n",
            "-c",
            "user.email=runtime@pi-n.local",
            // Completion must not wait for an opportunistic repack. Importing
            // a node ref otherwise triggers fetch's automatic maintenance and
            // can hold the node in Running for minutes on a large repository.
            // Maintenance remains an explicit operation, never a side effect.
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ]);
    }
    command
        .args(cli_args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", crate::native::host_path(index));
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Cannot run git {args:?} in {}: {error}", cwd.display()))?;
    #[cfg(test)]
    GIT_PROCESSES.with(|count| {
        if let Some(value) = count.get() {
            count.set(Some(value + 1));
        }
    });
    let (output, input_result) = std::thread::scope(|scope| {
        let writer = input.map(|bytes| {
            let mut stdin = child.stdin.take().expect("piped Git stdin");
            scope.spawn(move || stdin.write_all(bytes))
        });
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        let input_result = if let Some(writer) = writer {
            writer.join().map_err(|_| "Git input writer panicked")?
        } else {
            Ok(())
        };
        Ok::<_, String>((output, input_result))
    })?;
    if !output.status.success()
        && !output
            .status
            .code()
            .is_some_and(|code| allowed_failures.contains(&code))
    {
        return Err(git_command_failure(cwd, args, &output));
    }
    input_result.map_err(|e| format!("Cannot write Git input: {e}"))?;
    Ok((output.stdout, output.status.code()))
}

/// Confirm a recorded source snapshot is still part of the shadow repository's
/// history. Live working-tree edits are deliberately ignored here: node
/// composition reads recorded snapshots, and publication commits pending user
/// edits as its base, so user work never blocks progress.
pub fn check_shadow_base(repository: &Path, expected_head: &str) -> Result<(), String> {
    if shadow_repo_if_exists(repository)?.is_none() {
        // Not materialized yet: the Run has not dispatched its first node.
        return if expected_head.is_empty() {
            Ok(())
        } else {
            Err(STALE_SHADOW_ERROR.to_string())
        };
    }
    let head = repository_git(repository, &["rev-parse", "HEAD"])?;
    if head == expected_head {
        return Ok(());
    }
    repository_git(
        repository,
        &["merge-base", "--is-ancestor", expected_head, "HEAD"],
    )
    .map(|_| ())
    .map_err(|_| {
        "Shadow repository no longer descends from the approved source snapshot; start a new run"
            .to_string()
    })
}

/// Run Git against either a normal checkout or the existing external shadow
/// repository. Publication must never create/rebaseline a shadow repository.
pub fn repository_git(repository: &Path, args: &[&str]) -> Result<String, String> {
    if private_git_dir(repository).is_some() {
        return git(repository, args);
    }
    let repository = repository.canonicalize().map_err(|e| e.to_string())?;
    let shadow = match shadow_repo_if_exists(&repository) {
        Ok(Some(shadow)) => shadow,
        Ok(None) if is_standard_git(&repository) => return git(&repository, args),
        Ok(None) => return Err(MISSING_SHADOW_ERROR.into()),
        Err(error) => return Err(error),
    };
    let mut command = vec![
        "--git-dir",
        shadow.to_str().ok_or("Invalid shadow path")?,
        "--work-tree",
        repository.to_str().ok_or("Invalid repository path")?,
    ];
    command.extend_from_slice(args);
    git(&repository, &command)
}

/// Inspect the index belonging to the physical working tree, not a source
/// Graph snapshot that may predate newly staged user files. Private node slots
/// still resolve through host Git, and plain folders use their shadow index.
pub(crate) fn working_tree_git(repository: &Path, args: &[&str]) -> Result<String, String> {
    if is_standard_git(repository) {
        git(repository, args)
    } else {
        repository_git(repository, args)
    }
}

/// Admission for a new Compile (graph) Run with isolated parallel node workspaces.
/// Direct (serial) Runs, shared-source Compile Runs (`!isolate_parallel_nodes`),
/// and existing Runs use `validate_binding` so directory size never blocks them
/// or interrupts scheduling, snapshotting, native tools, or publication.
pub fn validate_admission(repository: &Path) -> Result<(), String> {
    validate_admission_with_size_check(repository, cached_check_workspace_size)
}

pub(crate) fn validate_admission_with_size_check(
    repository: &Path,
    check_size: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    validate_binding(repository)?;
    check_size(repository)
}

/// Read-only validation of the original binding. Never search, rebind, create a
/// shadow repository, or resolve a missing path relative to the backend cwd.
/// Size is deliberately excluded: it is not a live execution failure.
pub fn validate_binding(repository: &Path) -> Result<(), String> {
    if !repository.is_absolute() || !repository.is_dir() {
        return Err(format!(
            "项目绑定已失效：{}。原目录不存在、不可访问或不是绝对目录；请重新选择目录建立新绑定。",
            repository.display()
        ));
    }
    fs::read_dir(repository).map_err(|error| {
        format!(
            "项目绑定不可访问：{}：{error}。请重新选择目录建立新绑定。",
            repository.display()
        )
    })?;
    if let Some(reason) = prohibited_workspace_reason(repository) {
        return Err(reason);
    }
    Ok(())
}

pub fn verify(repository: &Path) -> Result<String, String> {
    validate_binding(repository)?;
    if is_standard_git(repository) {
        let root = git(repository, &["rev-parse", "--show-toplevel"])?;
        canonical_workspace_path(repository)?;
        canonical_workspace_path(Path::new(&root))?;
        if !crate::path_identity::same_path(repository, Path::new(&root)) {
            return Err("Choose the Git repository root".into());
        }

        git(repository, &["rev-parse", "--verify", "HEAD"]).map_err(|error| {
            if error.contains("Needed a single revision") || error.contains("unknown revision") {
                "绑定的 Git 仓库还没有任何提交（HEAD 不存在）；请先完成一次提交再运行。".to_string()
            } else {
                error
            }
        })
    } else {
        if !repository.is_dir() {
            return Err(format!(
                "Directory does not exist: {}",
                repository.display()
            ));
        }
        let canonical = canonical_workspace_path(repository)?;
        materialize_shadow_repo(&canonical, &[])
            .map_err(|error| format!("工作区快照缺少可解析的 HEAD：{error}"))
    }
}

pub fn prepare(
    repository: &Path,
    path: &Path,
    base: &str,
    parents: &[String],
) -> Result<String, String> {
    prepare_with_merger(repository, path, base, parents, || {
        Err("Workspace composition blocked; resolve and commit the merge manually".into())
    })
}

/// Materialize a private composition workspace (git base checkout and pinned
/// refs) without preparing its visible project view yet. Publication composes
/// several heads first and prepares/seals the composed view once, so preparing
/// the same tree twice would duplicate the whole evidence pass. The Merger's
/// conflict entry point prepares the view itself before any agent sees it.
pub(crate) fn prepare_composition(
    repository: &Path,
    path: &Path,
    base: &str,
    parents: &[String],
) -> Result<String, String> {
    prepare_with_merger_expected_for_run_scoped(
        repository,
        path,
        base,
        parents,
        base,
        None,
        &[],
        false,
        || Err("Workspace composition blocked; resolve and commit the merge manually".into()),
    )
}

pub fn prepare_with_merger(
    repository: &Path,
    path: &Path,
    base: &str,
    parents: &[String],
    resolve: impl FnMut() -> Result<(), String>,
) -> Result<String, String> {
    prepare_with_merger_expected(repository, path, base, parents, base, resolve)
}

pub(crate) fn git_file_url(path: &Path) -> Result<String, String> {
    let value = path.to_str().ok_or("Invalid Git repository path")?;
    #[cfg(windows)]
    {
        // canonicalize() returns \\?\C:\... on Windows. Git for Windows does
        // not understand that device prefix in a file URL (file:////?/C:/...).
        // Convert only at the Git URL boundary, leaving OS paths untouched.
        if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
            return Ok(format!("file://{}", unc.replace('\\', "/")));
        }
        let local = value.strip_prefix(r"\\?\").unwrap_or(value);
        if local.as_bytes().get(1) == Some(&b':') && local.as_bytes()[0].is_ascii_alphabetic() {
            return Ok(format!("file:///{}", local.replace('\\', "/")));
        }
        if let Some(unc) = local.strip_prefix(r"\\") {
            return Ok(format!("file://{}", unc.replace('\\', "/")));
        }
        Err(format!("Unsupported Windows Git repository path: {value}"))
    }
    #[cfg(not(windows))]
    Ok(format!("file://{value}"))
}

#[cfg(all(test, windows))]
#[test]
fn git_file_url_handles_windows_extended_paths() {
    assert_eq!(
        git_file_url(Path::new(r"\\?\C:\Users\Test User\source")).unwrap(),
        "file:///C:/Users/Test User/source"
    );
    assert_eq!(
        git_file_url(Path::new(r"\\?\UNC\server\share\repo")).unwrap(),
        "file://server/share/repo"
    );
}

/// Materializing a private workspace is dominated by writing the project files.
/// Git's own parallel checkout writes them on several workers, which is roughly
/// 40% faster on a few thousand files. Unknown configuration keys are ignored by
/// older Git versions, so this stays a pure speed-up.
fn checkout_parallelism() -> (String, &'static str) {
    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(8);
    (
        format!("checkout.workers={workers}"),
        "checkout.thresholdForParallelism=0",
    )
}

/// Allow a previously published graph to rerun from its original base, but
/// only if the user directory still matches the exact published snapshot.
pub fn prepare_with_merger_expected(
    repository: &Path,
    path: &Path,
    base: &str,
    parents: &[String],
    expected_source_head: &str,
    resolve: impl FnMut() -> Result<(), String>,
) -> Result<String, String> {
    prepare_with_merger_expected_for_run(
        repository,
        path,
        base,
        parents,
        expected_source_head,
        None,
        resolve,
    )
}

pub(crate) fn prepare_with_merger_expected_for_run(
    repository: &Path,
    path: &Path,
    base: &str,
    parents: &[String],
    expected_source_head: &str,
    run_id: Option<&str>,
    resolve: impl FnMut() -> Result<(), String>,
) -> Result<String, String> {
    prepare_with_merger_expected_for_run_scoped(
        repository,
        path,
        base,
        parents,
        expected_source_head,
        run_id,
        &[],
        true,
        resolve,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_with_merger_expected_for_run_scoped(
    repository: &Path,
    path: &Path,
    base: &str,
    parents: &[String],
    expected_source_head: &str,
    run_id: Option<&str>,
    exclusions: &[String],
    prepare_view: bool,
    mut resolve: impl FnMut() -> Result<(), String>,
) -> Result<String, String> {
    let run_id = run_id.or_else(|| {
        path.parent()?
            .file_name()?
            .to_str()
            .filter(|id| uuid::Uuid::parse_str(id).is_ok())
    });
    if let Some(id) = run_id {
        uuid::Uuid::parse_str(id).map_err(|_| "Invalid Run ID for parent snapshot")?;
    }
    if run_id.is_none()
        && parents.iter().any(|parent| {
            !matches!(parent.len(), 40 | 64) || !parent.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return Err("Named parent snapshots require a Run identity".into());
    }
    let canonical_repo = canonical_workspace_path(repository)?;
    // Public prepare callers may supply a user HEAD rather than a previously
    // captured internal input. Bind the live source exactly as it is now,
    // including uncommitted, untracked and ignored entries: the source folder
    // is the truth and its Git status is not our concern. Never re-read the
    // live source when a recorded view already exists (retry/fork/recovery);
    // a frozen base is opt-in through `snapshot_repository`, which production
    // takes once during planning.
    let captured_base = if !crate::workspace_view::has_record(&canonical_repo, base)
        && project_git(&canonical_repo, &["rev-parse", "HEAD"])
            .ok()
            .as_deref()
            == Some(base)
    {
        Some(snapshot_repository(&canonical_repo)?)
    } else {
        None
    };
    let base = captured_base.as_deref().unwrap_or(base);
    // A new destination is allowed to be absent; existing paths (including
    // dangling symlinks) must resolve successfully before comparing identity.
    let destination_exists = path.try_exists().map_err(|error| error.to_string())?;
    let canonical_path = if destination_exists || path.is_symlink() {
        Some(canonical_workspace_path(path)?)
    } else {
        None
    };
    if canonical_path
        .as_ref()
        .is_some_and(|path| crate::path_identity::same_path(path, &canonical_repo))
    {
        if is_standard_git(repository) {
            return git(repository, &["rev-parse", "HEAD"]);
        } else {
            let shadow = shadow_repo_if_exists(&canonical_repo)?
                .ok_or_else(|| missing_shadow_error(&canonical_repo))?;
            let git_dir_str = shadow.to_str().ok_or("Invalid shadow path")?;
            return git(
                &canonical_repo,
                &["--git-dir", git_dir_str, "rev-parse", "HEAD"],
            );
        }
    }

    // Node composition only depends on the recorded source snapshot. Live
    // edits in the user directory must not block preparation or handoff;
    // final publication revalidates the working tree before writing back.
    if !is_standard_git(&canonical_repo) {
        check_shadow_base(&canonical_repo, expected_source_head)?;
    }

    // A deleted workspace leaves its hidden Git metadata beside the Run root.
    // Never revive that stale index/HEAD for a newly materialized slot.
    if !destination_exists && !path.is_symlink() {
        remove_private_git(path)?;
    } else if private_slot_layout(path) && !has_private_git(path) {
        // An interrupted allocation or `git init` can leave incomplete hidden
        // Git metadata (for example only `workspace-layout-v4` or an unborn
        // repository) beside an existing slot directory. Preserve the v4 layout
        // guard, then clear the incomplete metadata before re-initializing.
        if let Some(metadata) = private_git_dir(path) {
            if metadata.join("HEAD").exists() && !metadata.join("workspace-layout-v4").is_file() {
                return Err(
                    "Unsupported slot metadata; create a new Run (existing workspace retained)"
                        .into(),
                );
            }
            remove_private_git(path)?;
        }
    }
    fs::create_dir_all(path).map_err(|error| error.to_string())?;
    canonical_workspace_path(path)?;

    // Determine the source Git location (either standard repository or shadow repo).
    // Acquire `shadow_use_lock` before `host_ref_lock` to preserve the strict lock order.
    let shadow_lock = shadow_use_lock(&shadow_repo_dir(&canonical_repo)?)?;
    let _shadow_guard = shadow_lock.read().map_err(|error| error.to_string())?;
    let lock = host_ref_lock(&canonical_repo)?;
    let guard = lock.lock().map_err(|error| error.to_string())?;
    let source_git_path = if is_standard_git(&canonical_repo) {
        ensure_graph_metadata(&canonical_repo)?
    } else {
        shadow_repo_if_exists(&canonical_repo)?
            .ok_or_else(|| missing_shadow_error(&canonical_repo))?
    };
    let pin = format!("refs/pi-n/heads/{base}");
    repository_git(&canonical_repo, &["update-ref", &pin, base])?;
    drop(guard);
    drop(_shadow_guard);
    // Resolve refs in the host repository first, then borrow its object store.
    // An alternate is read-only: node commits and refs remain local until
    // snapshot_node explicitly imports them back into the host repository.
    let source_args = if crate::path_identity::same_path(&source_git_path, &canonical_repo) {
        Vec::new()
    } else {
        vec![
            "--git-dir",
            source_git_path.to_str().ok_or("Invalid shadow path")?,
        ]
    };
    // Graph metadata is never an agent .git, including during composition.
    allocate_private_git(path)?;
    if private_slot_layout(path) {
        if prepare_view {
            crate::workspace_view::clear_ready(path)?;
        }
        if let Some(metadata) = private_git_dir(path) {
            let _lease = SlotGitGuard::acquire(path)?;
            for lock_name in ["index.lock", "HEAD.lock", "config.lock"] {
                let lock_file = metadata.join(lock_name);
                if lock_file.exists() {
                    let _ = fs::remove_file(lock_file);
                }
            }
        }
    }
    let source_git = |args: &[&str]| -> Result<String, String> {
        let mut command = source_args.clone();
        command.extend_from_slice(args);
        git(&canonical_repo, &command)
    };
    let objects = source_git(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "objects",
    ])?;
    let objects = PathBuf::from(objects)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let base_head = source_git(&["rev-parse", &format!("refs/pi-n/heads/{base}")])?;
    // Alternates must use the same object ID format as their source.
    let object_format = source_git(&["rev-parse", "--show-object-format=storage"])
        .unwrap_or_else(|_| "sha1".into());
    match object_format.as_str() {
        "sha1" => {
            git(path, &["init", "-q"])?;
        }
        "sha256" => {
            git(path, &["init", "-q", "--object-format=sha256"])?;
        }
        _ => return Err(format!("Unsupported Git object format: {object_format}")),
    }
    // Internal trees contain physical project bytes, not clean-filter output.
    // This applies only to graph Git; the visible project keeps its own rules.
    let graph_metadata = private_git_dir(path).unwrap_or_else(|| path.join(".git"));
    raw_checkout_attributes(&graph_metadata)?;
    // Native agent Bash/Git must also handle the deeper AppData checkouts.
    #[cfg(windows)]
    git(path, &["config", "core.longpaths", "true"])?;
    #[cfg(target_os = "macos")]
    git(path, &["config", "core.precomposeunicode", "false"])?;
    // A source with its own alternates or promisor packs may need additional
    // object databases (or lazy network fetches). Exposing those paths to an
    // agent would bypass the sandbox's narrowly scoped object-store grant.
    // Fall back to an independent fetch for these uncommon repositories.
    let chained_objects = objects.join("info/alternates").is_file()
        || fs::read_dir(objects.join("pack"))
            .map(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    entry
                        .path()
                        .extension()
                        .is_some_and(|ext| ext == "promisor")
                })
            })
            .unwrap_or(false);
    let source_url = if chained_objects {
        Some(git_file_url(&source_git_path)?)
    } else {
        None
    };
    if let Some(url) = source_url.as_deref() {
        git(
            path,
            &[
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                url,
                &format!("+refs/pi-n/heads/{base}:refs/pi-n/base"),
            ],
        )?;
    } else {
        #[cfg(windows)]
        let objects_for_git = {
            let value = objects.to_str().ok_or("Invalid Git object path")?;
            if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
                format!(r"\\{unc}")
            } else {
                value.strip_prefix(r"\\?\").unwrap_or(value).to_string()
            }
        };
        #[cfg(not(windows))]
        let objects_for_git = objects
            .to_str()
            .ok_or("Invalid Git object path")?
            .to_string();
        fs::write(
            private_git_dir(path)
                .unwrap_or_else(|| path.join(".git"))
                .join("objects/info/alternates"),
            format!("{objects_for_git}\n"),
        )
        .map_err(|e| e.to_string())?;
        // No fetch or pack copying: pin just the needed refs in this isolated repo.
        git(path, &["update-ref", "refs/pi-n/base", &base_head])?;
    }
    let (workers, threshold) = checkout_parallelism();
    let resolve_parent = |parent: &String| -> Result<String, String> {
        // Commit IDs use immutable pins; named parents require a Run scope.
        let is_head =
            matches!(parent.len(), 40 | 64) && parent.bytes().all(|b| b.is_ascii_hexdigit());
        // Node names are arbitrary labels; refs key on their deterministic id.
        let parent_id = if is_head {
            parent.clone()
        } else {
            crate::compiler::node_id(parent)
        };
        let parent_ref = if is_head {
            format!("refs/pi-n/heads/{parent_id}")
        } else if let Some(id) = run_id {
            format!("refs/pi-n/runs/{id}/nodes/{parent_id}")
        } else {
            return Err("Named parent snapshots require a Run identity".into());
        };
        if let Some(url) = source_url.as_deref() {
            let head_refspec = format!("+{parent_ref}:refs/pi-n/parents/{parent_id}");
            git(
                path,
                &[
                    "fetch",
                    "-q",
                    "--no-tags",
                    "--no-write-fetch-head",
                    url,
                    &head_refspec,
                ],
            )?;
        } else {
            let head = source_git(&["rev-parse", &parent_ref])?;
            git(
                path,
                &[
                    "update-ref",
                    &format!("refs/pi-n/parents/{parent_id}"),
                    &head,
                ],
            )?;
        }
        git(
            path,
            &["rev-parse", &format!("refs/pi-n/parents/{parent_id}")],
        )
    };
    let mut resolved_heads = Vec::new();
    let direct_parent = if parents.len() == 1 {
        match resolve_parent(&parents[0]) {
            Ok(parent_head) => {
                let direct = git(
                    path,
                    &["merge-base", "--is-ancestor", &base_head, &parent_head],
                )
                .is_ok()
                .then(|| parent_head.clone());
                resolved_heads.push(parent_head);
                let checkout_target = direct.as_deref().unwrap_or("refs/pi-n/base");
                git(
                    path,
                    &[
                        "-c",
                        &workers,
                        "-c",
                        threshold,
                        "checkout",
                        "-q",
                        "-f",
                        "-B",
                        "pi-n-node",
                        checkout_target,
                    ],
                )?;
                direct
            }
            Err(error) => {
                let _ = git(
                    path,
                    &[
                        "-c",
                        &workers,
                        "-c",
                        threshold,
                        "checkout",
                        "-q",
                        "-f",
                        "-B",
                        "pi-n-node",
                        "refs/pi-n/base",
                    ],
                );
                return Err(error);
            }
        }
    } else {
        git(
            path,
            &[
                "-c",
                &workers,
                "-c",
                threshold,
                "checkout",
                "-q",
                "-f",
                "-B",
                "pi-n-node",
                "refs/pi-n/base",
            ],
        )?;
        for parent in parents {
            resolved_heads.push(resolve_parent(parent)?);
        }
        None
    };
    let mut resolved_merger_heads = Vec::new();
    for incoming in independent_heads(path, &resolved_heads)? {
        if git(path, &["merge-base", "--is-ancestor", &incoming, "HEAD"]).is_ok() {
            continue;
        }
        if let Err(error) = merge_graph_head(path, &incoming) {
            let pending = git(path, &["rev-parse", "--verify", "MERGE_HEAD"]).ok();
            if pending.as_deref() != Some(incoming.as_str())
                || git(path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty()
            {
                return Err(format!(
                    "Workspace composition blocked at {}: {error}",
                    path.display()
                ));
            }
            if let Err(merger_error) = resolve() {
                return Err(format!("Workspace composition blocked at {}. The conflicted worktree is preserved; retry the node to re-attempt composition.\nMerger: {merger_error}", path.display()));
            }
            if git(path, &["rev-parse", "--verify", "MERGE_HEAD"]).is_ok()
                || !git(path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty()
                || git(path, &["merge-base", "--is-ancestor", &incoming, "HEAD"]).is_err()
                // Managed environment scopes stay untracked by design; only
                // tracked changes mean the Merger left the merge unfinished.
                || !git(path, &["status", "--porcelain", "--untracked-files=no"])?.is_empty()
            {
                return Err(format!("Workspace composition blocked at {}. Merger did not finish a clean merge preserving the incoming parent; the worktree is preserved and retrying the node re-attempts composition.", path.display()));
            }
            if let Ok(merged) = git(path, &["rev-parse", "HEAD"]) {
                if crate::workspace_view::has_record(&canonical_repo, &merged) {
                    resolved_merger_heads.push(merged);
                }
            }
        }
    }
    let head = git(path, &["rev-parse", "HEAD"])?;
    if private_slot_layout(path) && !prepare_view {
        return Ok(head);
    }
    if private_slot_layout(path) {
        let fresh_direct_parent = direct_parent.as_deref().filter(|parent_head| {
            !destination_exists
                && base == base_head
                && crate::workspace_view::has_record(&canonical_repo, parent_head)
        });
        let observed = if let Some(parent_head) = fresh_direct_parent {
            crate::workspace_view::prepare(
                &canonical_repo,
                path,
                parent_head,
                &[],
                exclusions,
                true,
            )
        } else {
            let mut views: Vec<String> = resolved_heads
                .into_iter()
                .filter(|parent| crate::workspace_view::has_record(&canonical_repo, parent))
                .collect();
            for merged in resolved_merger_heads {
                if !views.contains(&merged) {
                    views.push(merged);
                }
            }
            for candidate in [&base_head, &head] {
                if crate::workspace_view::has_record(&canonical_repo, candidate)
                    && !views.contains(candidate)
                {
                    views.push(candidate.clone());
                }
            }
            let mut views = independent_heads(path, &views)?;
            let view_base = if views.len() == 1 && views[0] == base_head {
                views.clear();
                base_head.clone()
            } else if views.len() > 1 {
                crate::workspace_view::composition_base(&canonical_repo, &base_head, &views)
                    .unwrap_or_else(|_| base_head.clone())
            } else {
                base_head.clone()
            };
            crate::workspace_view::prepare(
                &canonical_repo,
                path,
                &view_base,
                &views,
                exclusions,
                !destination_exists && parents.is_empty() && base == base_head,
            )
        }
        .map_err(|error| format!("Cannot prepare Graph project view: {error}"))?;
        return crate::workspace_view::seal_prepared_scoped(
            path,
            &canonical_repo,
            exclusions,
            observed,
        )
        .map_err(|error| format!("Cannot seal prepared Graph project view: {error}"));
    }
    Ok(head)
}

/// Keep only commits not contained in another input, preserving input order.
/// Callers supply resolved commit IDs, not movable refs. Use actual Git history
/// rather than graph reachability: an agent may have rewritten its history.
pub(crate) fn independent_heads(
    repository: &Path,
    heads: &[String],
) -> Result<Vec<String>, String> {
    if heads.len() < 2 {
        return Ok(heads.to_vec());
    }
    let mut args = vec!["merge-base", "--independent"];
    args.extend(heads.iter().map(String::as_str));
    let output = repository_git(repository, &args)?;
    let mut remaining: std::collections::BTreeSet<_> = output.lines().collect();
    let result = heads
        .iter()
        .filter(|head| remaining.remove(head.as_str()))
        .cloned()
        .collect();
    if !remaining.is_empty() {
        return Err("Dependency inputs must be resolved full commit IDs".into());
    }
    Ok(result)
}

/// A graph node must retain its prepared commit so dependency paths carry
/// their upstream filesystem history.
pub fn verify_prepared_ancestor(path: &Path, prepared_head: &str) -> Result<(), String> {
    git(path, &["merge-base", "--is-ancestor", prepared_head, "HEAD"])
        .map(|_| ())
        .map_err(|_| "Node rewrote or discarded its prepared Git history; downstream dependencies cannot safely inherit its result".into())
}

/// Recover only the gate of a verified, idle host snapshot. Keep the slot
/// leased through inspection, evidence publication and the local gate update.
pub(crate) fn recover_snapshot_readiness(
    path: &Path,
    repository: &Path,
    expected: &str,
    exclusions: &[String],
) -> Result<(), String> {
    let _lease = SlotGitGuard::acquire(path)?;
    crate::workspace_view::recover_snapshot_readiness(path, repository, expected, exclusions)
}

/// Snapshot an isolated node and import its commit into the host repository.
/// Repository identity stays in the host Runtime rather than the agent checkout.
pub fn snapshot_node(path: &Path, repository: &Path, node_name: &str) -> Result<String, String> {
    let run = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .ok_or("Node snapshots require a Run identity")?;
    snapshot_node_for_run(path, repository, node_name, Some(run))
}

pub fn snapshot_node_for_run(
    path: &Path,
    repository: &Path,
    node_name: &str,
    run_id: Option<&str>,
) -> Result<String, String> {
    snapshot_node_scoped(path, repository, node_name, run_id, &[])
}

pub(crate) fn snapshot_node_scoped(
    path: &Path,
    repository: &Path,
    node_name: &str,
    run_id: Option<&str>,
    exclusions: &[String],
) -> Result<String, String> {
    let node_id = crate::compiler::node_id(node_name);
    let target_ref = if let Some(id) = run_id {
        uuid::Uuid::parse_str(id).map_err(|_| "Invalid Run ID for node snapshot")?;
        format!("refs/pi-n/runs/{id}/nodes/{node_id}")
    } else {
        return Err("Node snapshots require a Run identity".into());
    };
    snapshot_slot_to_ref_scoped(path, repository, &target_ref, exclusions)
}

/// Merger helpers are executions, not graph nodes. Pin their output without
/// overwriting a literal task such as `merge:join` or `merger`.
pub(crate) fn snapshot_merger_scoped(
    path: &Path, repository: &Path, run_id: Option<&str>, execution_id: &str, exclusions: &[String],
) -> Result<String, String> {
    let run = uuid::Uuid::parse_str(run_id.ok_or("Merger snapshots require a Run identity")?)
        .map_err(|_| "Invalid Run ID for Merger snapshot")?;
    if execution_id.trim().is_empty() {
        return Err("Invalid Merger execution ID".into());
    }
    let execution = uuid::Uuid::parse_str(execution_id)
        .map(|id| id.to_string())
        .unwrap_or_else(|_| crate::compiler::node_id(execution_id));
    snapshot_slot_to_ref_scoped(path, repository, &format!("refs/pi-n/runs/{run}/mergers/{execution}"), exclusions)
}

/// Retain Planner writes from a superseded execution without advancing the
/// active node's ref. The run-owned ref is removed by ordinary Run cleanup.
pub(crate) fn snapshot_detached_planner_scoped(
    path: &Path,
    repository: &Path,
    run_id: &str,
    execution_id: &str,
    exclusions: &[String],
) -> Result<String, String> {
    uuid::Uuid::parse_str(run_id).map_err(|_| "Invalid Run ID for Planner snapshot")?;
    uuid::Uuid::parse_str(execution_id).map_err(|_| "Invalid execution ID for Planner snapshot")?;
    let target_ref = format!("refs/pi-n/runs/{run_id}/planner-detached/{execution_id}");
    snapshot_slot_to_ref_scoped(path, repository, &target_ref, exclusions)
}

fn snapshot_slot_to_ref_scoped(
    path: &Path,
    repository: &Path,
    target_ref: &str,
    exclusions: &[String],
) -> Result<String, String> {
    let canonical_repo = repository
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let canonical_path = path.canonicalize().map_err(|error| error.to_string())?;
    if scope_contains(&canonical_path, &canonical_repo)
        || scope_contains(&canonical_repo, &canonical_path)
    {
        return Err("Node snapshot requires a non-overlapping isolated workspace".into());
    }
    // Scanning/staging/committing only changes this private slot. Do not hold
    // the repository's ref lock while doing that work (or waiting for this
    // slot): independent nodes must be able to finish their own snapshots.
    // Keep the slot lease through import and view capture so its local ref,
    // bytes and metadata cannot be rebound halfway through the handoff.
    // Lock order is node slot -> host refs; host-ref owners must not enter a
    // node slot. Preparation releases the host lock before acquiring its slot.
    let _lease = SlotGitGuard::acquire(&canonical_path)?;
    if !git(&canonical_path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty() {
        return Err("Unresolved merge conflicts remain".into());
    }
    let staged = crate::workspace_view::stage_node_snapshot_with_record(
        &canonical_path,
        &canonical_repo,
        exclusions,
    )?;
    let current = git(&canonical_path, &["rev-parse", "HEAD"])?;
    let changed_view = !staged.record_matches(&canonical_repo, &current)?;
    let view_identity = staged.identity;
    let staged_reuse = staged.reuse;
    // A head that already exists without a view record (an explicit human or
    // agent commit) is captured below instead of being given a redundant
    // snapshot commit. This keeps `runtime.resolved` importing the user's
    // commit as the node result. Only a head whose recorded view disagrees
    // needs a new binding commit.
    let rebind_view = changed_view && crate::workspace_view::has_record(&canonical_repo, &current);
    if rebind_view || !git(&canonical_path, &["diff", "--cached", "--name-only"])?.is_empty() {
        let message = view_identity
            .as_ref()
            .map(|id| format!("snapshot\n\nworkspace-view:{id}"))
            .unwrap_or_else(|| SNAPSHOT_COMMIT_MESSAGE.into());
        git(
            &canonical_path,
            &["commit", "--allow-empty", "-m", &message],
        )?;
    }
    let head = git(&canonical_path, &["rev-parse", "HEAD"])?;
    git(
        &canonical_path,
        &["update-ref", "refs/heads/pi-n-node", &head],
    )?;

    let path_url = git_file_url(
        private_git_dir(&canonical_path)
            .as_deref()
            .unwrap_or(&canonical_path),
    )?;
    let head_ref = format!("refs/pi-n/heads/{head}");
    let head_refspec = format!("+refs/heads/pi-n-node:{head_ref}");
    let node_refspec = format!("+refs/heads/pi-n-node:{target_ref}");
    // Only host-object/ref writes need to serialize with other imports and GC.
    // The prepared inputs are already pinned; local staging above writes to
    // the slot's own object database, never the shared alternate.
    // Acquire `shadow_use_lock` before `host_ref_lock` to preserve strict lock order.
    let shadow_lock = shadow_use_lock(&shadow_repo_dir(&canonical_repo)?)?;
    let _shadow_guard = shadow_lock.read().map_err(|error| error.to_string())?;
    let lock = host_ref_lock(&canonical_repo)?;
    let guard = lock.lock().map_err(|error| error.to_string())?;
    let shadow = if is_standard_git(&canonical_repo) {
        Some(ensure_graph_metadata(&canonical_repo)?)
    } else {
        shadow_repo_if_exists(&canonical_repo)?
    };
    let source_args = shadow
        .as_ref()
        .map(|shadow| {
            vec![
                "--git-dir".to_string(),
                shadow.to_string_lossy().into_owned(),
                "--work-tree".to_string(),
                canonical_repo.to_string_lossy().into_owned(),
            ]
        })
        .unwrap_or_default();
    // Serialize host ref writes for this repository, not node execution or
    // writes to other repositories. Git's packed-refs lock can outlive a
    // short retry window even when each worker writes a different node ref.
    // External Git processes may still contend, so retain bounded retries.
    for attempt in 0..4 {
        let mut check = source_args.iter().map(String::as_str).collect::<Vec<_>>();
        check.extend(["rev-parse", &head_ref]);
        let pinned = git(&canonical_repo, &check).ok().as_deref() == Some(head.as_str());
        let mut args = source_args.iter().map(String::as_str).collect::<Vec<_>>();
        args.extend([
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            // Ref import is part of node completion; never run maintenance here.
            "--no-auto-gc",
            &path_url,
        ]);
        if !pinned {
            args.push(&head_refspec);
        }
        args.push(&node_refspec);
        match git(&canonical_repo, &args) {
            Ok(_) => {
                // The imported head is pinned before releasing GC protection.
                // View capture publishes its own immutable record atomically;
                // its full scan/copy must not serialize unrelated node imports.
                // Completion still waits for capture to succeed.
                drop(guard);
                crate::workspace_view::capture_node_scoped_with_reuse(
                    &canonical_path,
                    &canonical_repo,
                    &head,
                    exclusions,
                    view_identity.as_deref(),
                    staged_reuse.as_ref(),
                )?;
                return Ok(head);
            }
            Err(error) if attempt == 3 => return Err(error),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    unreachable!()
}

/// Pin an immutable source input for composition with a retained node result.
/// This changes only Pi^n-owned refs, never the source working files.
pub fn pin_repository_head(repository: &Path, head: &str) -> Result<(), String> {
    let repository = canonical_workspace_path(repository)?;
    let shadow_lock = shadow_use_lock(&shadow_repo_dir(&repository)?)?;
    let _shadow_guard = shadow_lock.read().map_err(|error| error.to_string())?;
    let lock = host_ref_lock(&repository)?;
    let _guard = lock.lock().map_err(|error| error.to_string())?;
    repository_git(
        &repository,
        &["update-ref", &format!("refs/pi-n/heads/{head}"), head],
    )?;
    Ok(())
}

/// Snapshot the user-owned source workspace (Planner or Serial). Graph workspaces
/// must use `snapshot_node` to import their commits into Pi^n-owned host refs.
/// This never stages, commits or moves the user's branch/index, including for an
/// unborn repository.
pub fn snapshot_repository(path: &Path) -> Result<String, String> {
    snapshot_repository_scoped(path, &[])
}

pub(crate) fn scope_contains(path: &Path, scope: &Path) -> bool {
    if path.starts_with(scope) {
        return true;
    }
    let key = |value: &Path| {
        if value.is_absolute() {
            crate::path_identity::path_key(value)
        } else {
            crate::path_identity::lexical_key(value)
        }
    };
    Path::new(&key(path)).starts_with(Path::new(&key(scope)))
}

/// Compare relative paths using the case behavior of their owning filesystem.
/// Callers with only serialized relative names use `scope_contains` and retain
/// exact POSIX spelling rather than guessing that every macOS volume folds case.
pub(crate) fn scope_contains_at(root: &Path, path: &Path, scope: &Path) -> bool {
    if path.is_absolute() || scope.is_absolute() {
        return scope_contains(path, scope);
    }
    if path.starts_with(scope) {
        return true;
    }
    if !cfg!(target_os = "macos") {
        return Path::new(&crate::path_identity::lexical_key(path))
            .starts_with(Path::new(&crate::path_identity::lexical_key(scope)));
    }
    #[cfg(target_os = "macos")]
    {
        let insensitive = crate::path_identity::case_insensitive_volume(root);
        let normalize = |value: &Path| -> PathBuf {
            let mut out = PathBuf::new();
            for component in value.components() {
                match component {
                    std::path::Component::CurDir => {}
                    std::path::Component::Normal(part) => {
                        out.push(crate::path_identity::macos_fold_component(
                            &part.to_string_lossy(),
                            insensitive,
                        ));
                    }
                    other => out.push(other.as_os_str()),
                }
            }
            out
        };
        return normalize(path).starts_with(normalize(scope));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = root;
        false
    }
}

pub(crate) fn validate_scope_layout_at(
    root: &Path,
    scopes: &[PathBuf],
    caches: &[PathBuf],
) -> Result<(), String> {
    for (index, scope) in scopes.iter().enumerate() {
        if scopes[..index].iter().any(|other| {
            scope_contains_at(root, scope, other) || scope_contains_at(root, other, scope)
        }) {
            return Err(format!(
                "Overlapping environment scopes on this filesystem: {}",
                scope.display()
            ));
        }
    }
    for (index, cache) in caches.iter().enumerate() {
        if caches[..index].iter().any(|other| {
            scope_contains_at(root, cache, other) || scope_contains_at(root, other, cache)
        }) {
            return Err(format!(
                "Overlapping environment caches on this filesystem: {}",
                cache.display()
            ));
        }
        for scope in scopes {
            let inside = scope_contains_at(root, cache, scope);
            let contains = scope_contains_at(root, scope, cache);
            if (inside || contains) && !(inside && !contains) {
                return Err(format!(
                    "Environment cache must be strictly nested inside a managed scope on this filesystem: {}",
                    cache.display()
                ));
            }
        }
    }
    Ok(())
}

/// Rebuildable tool caches, not installed dependencies or runnable output.
/// A directory name does not prove that a manifest/registry can reproduce its
/// bytes. node_modules, .next, .nuxt, dist/build/out/target/zig-out and
/// standalone bytecode therefore follow the ordinary project Git channel,
/// including ignored files, while strictly internal cache subtrees (such as
/// `node_modules/.cache`, `node_modules/.vite*`, `.next/cache`, `.nuxt/cache`,
/// `.angular/cache`, `.vitepress/cache`, `.vuepress/.cache`, `.nx/cache`) are
/// excluded. Tracked cache files still override this exclusion policy.
pub(crate) const GENERATED_ARTIFACT_DIRS: &[&str] = &[
    // Python
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".hypothesis",
    ".pytype",
    ".pyre",
    ".ipynb_checkpoints",
    ".webassets-cache",
    ".dmypy.json",
    // JavaScript / TypeScript / Frontend
    ".turbo",
    ".parcel-cache",
    ".vite",
    ".vitest",
    ".eslintcache",
    ".stylelintcache",
    ".prettiercache",
    ".sass-cache",
    ".rpt2_cache",
    ".rts2_cache_cjs",
    ".rts2_cache_es",
    ".rts2_cache_umd",
    ".fusebox",
    ".grunt",
    ".nyc_output",
    ".nx-cache",
    // JVM (Gradle / Kotlin / Scala)
    ".gradle",
    ".gradletasknamecache",
    ".kotlin",
    ".metals",
    ".bloop",
    // Zig (outputs live in `zig-out/`, which stays collected)
    ".zig-cache",
    "zig-cache",
    // PHP
    ".phpunit.result.cache",
    ".phpunit.cache",
    ".php-cs-fixer.cache",
    ".deptrac.cache",
    ".twig-cs-fixer.cache",
    // Ruby / Jekyll
    ".jekyll-cache",
    ".jekyll-metadata",
    // C / C++ / Swift
    ".ccls-cache",
    ".ccache",
    ".index-build",
    // C# / .NET / Visual Studio
    ".vs",
    "_ReSharper.Caches",
    "ipch",
];
/// Strictly internal tool cache directories scoped under a parent directory
/// whose other contents remain ordinary project files.
pub(crate) const GENERATED_ARTIFACT_SCOPED_DIRS: &[(&str, &str)] = &[
    ("node_modules", ".cache"),
    ("node_modules", ".vite"),
    (".next", "cache"),
    (".nuxt", "cache"),
    (".angular", "cache"),
    (".vitepress", "cache"),
    (".vuepress", ".cache"),
    (".vuepress", ".temp"),
    (".nx", "cache"),
    (".nx", "workspace-data"),
    (".cache", "clangd"),
];
/// Scoped directory-name prefixes for tools that isolate multiple cache
/// directories under `node_modules` (for example Vite's `node_modules/.vite-*`).
const GENERATED_ARTIFACT_SCOPED_PREFIXES: &[(&str, &str)] = &[("node_modules", ".vite-")];
/// Strictly internal compiler/build cache entries nested anywhere beneath a
/// Cargo `target` directory (including target triples like
/// `target/aarch64-apple-darwin/debug/...`). Runnable top-level binaries and
/// `doc/` remain ordinary project files; intermediate crate outputs (`deps/`,
/// `build/`), scratch directories (`tmp/`), lock/info files and `CACHEDIR.TAG`
/// are rebuildable Cargo caches.
const CARGO_TARGET_CACHE_ENTRIES: &[&str] = &[
    ".fingerprint",
    "incremental",
    "deps",
    "build",
    "tmp",
    "CACHEDIR.TAG",
    ".rustc_info.json",
    ".cargo-lock",
    ".cargo-build-lock",
    ".cargo-artifact-lock",
];
/// Compiler intermediate metadata/object suffixes nested beneath a Cargo
/// `target` directory (for example `target/debug/app.d` or
/// `target/debug/examples/libfoo-*.rmeta`).
const CARGO_TARGET_CACHE_SUFFIXES: &[&str] = &[".d", ".rmeta", ".rlib", ".rcgu.o"];
/// Incremental compiler state. Standalone .pyc/.pyo can be the only executable
/// module distribution; only bytecode beneath __pycache__ is a disposable cache.
pub(crate) const GENERATED_ARTIFACT_SUFFIXES: &[&str] = &[".tsbuildinfo"];

/// True when any path component names a Cargo `target` directory
/// (case-insensitive). Used to gate `.gitignore` consultation to `target/`
/// subtrees without touching ordinary project directories.
pub(crate) fn is_under_target_dir(relative: &Path) -> bool {
    relative.components().any(|part| {
        matches!(
            part,
            std::path::Component::Normal(raw) if raw.to_string_lossy().eq_ignore_ascii_case("target")
        )
    })
}

/// If `relative` lies at or beneath a `target` directory component, return
/// `(target_prefix_portable, has_descendant)`.
fn target_dir_prefix(relative: &Path) -> Option<(String, bool)> {
    let mut prefix = Vec::new();
    let mut found = false;
    let mut has_descendant = false;
    for part in relative.components() {
        let std::path::Component::Normal(raw) = part else {
            continue;
        };
        if found {
            has_descendant = true;
            break;
        }
        let name = raw.to_string_lossy();
        prefix.push(name.into_owned());
        if prefix
            .last()
            .is_some_and(|segment| segment.eq_ignore_ascii_case("target"))
        {
            found = true;
        }
    }
    found.then(|| (prefix.join("/"), has_descendant))
}

/// True when a path names a rebuildable cache, not a dependency/runtime artifact.
pub(crate) fn is_generated_artifact(relative: &Path) -> bool {
    let mut prev_normal: Option<std::borrow::Cow<'_, str>> = None;
    let mut under_target = false;
    for part in relative.components() {
        let std::path::Component::Normal(raw) = part else {
            prev_normal = None;
            continue;
        };
        let name = raw.to_string_lossy();
        let first = name.as_bytes().first().copied().unwrap_or_default();
        if matches!(first, b'.' | b'_' | b'z' | b'Z' | b'i' | b'I')
            && GENERATED_ARTIFACT_DIRS
                .iter()
                .any(|dir| name.eq_ignore_ascii_case(dir))
        {
            return true;
        }
        if under_target
            && matches!(
                first,
                b'.' | b'i' | b'I' | b'd' | b'D' | b'b' | b'B' | b't' | b'T' | b'c' | b'C'
            )
            && CARGO_TARGET_CACHE_ENTRIES
                .iter()
                .any(|entry| name.eq_ignore_ascii_case(entry))
        {
            return true;
        }
        if let Some(prev) = prev_normal.as_deref() {
            let prev_first = prev.as_bytes().first().copied().unwrap_or_default();
            if matches!(prev_first, b'.' | b'n' | b'N')
                && (GENERATED_ARTIFACT_SCOPED_DIRS
                    .iter()
                    .any(|(parent, child)| {
                        prev.eq_ignore_ascii_case(parent) && name.eq_ignore_ascii_case(child)
                    })
                    || GENERATED_ARTIFACT_SCOPED_PREFIXES
                        .iter()
                        .any(|(parent, prefix)| {
                            prev.eq_ignore_ascii_case(parent)
                                && name
                                    .get(..prefix.len())
                                    .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
                        }))
            {
                return true;
            }
        }
        if !under_target && matches!(first, b't' | b'T') && name.eq_ignore_ascii_case("target") {
            under_target = true;
        }
        prev_normal = Some(name);
    }
    relative.file_name().is_some_and(|name| {
        let name = name.to_string_lossy();
        let matches_suffix = |suffix: &str| {
            name.get(name.len().saturating_sub(suffix.len())..)
                .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
        };
        GENERATED_ARTIFACT_SUFFIXES
            .iter()
            .copied()
            .any(matches_suffix)
            || (under_target
                && CARGO_TARGET_CACHE_SUFFIXES
                    .iter()
                    .copied()
                    .any(matches_suffix))
    })
}

/// Return the subset of `paths` that match the project's own Git ignore rules
/// (`.gitignore`, `.git/info/exclude`, global excludes) without filtering out
/// tracked files yet so callers that also check tracked generated artifacts
/// only invoke `git ls-files` once. Plain folders (without `.git`) or
/// unreadable repositories return an empty set so display filtering never
/// fails closed.
pub(crate) fn project_ignored_paths_raw(
    cwd: &Path,
    paths: &[&str],
) -> std::collections::HashSet<String> {
    if paths.is_empty() || fs::symlink_metadata(cwd.join(".git")).is_err() {
        return Default::default();
    }
    let mut stdin = Vec::new();
    for path in paths {
        if path.is_empty() || path.contains('\0') {
            continue;
        }
        let candidate = Path::new(path);
        if candidate.is_absolute()
            || candidate.components().any(|part| {
                !matches!(part, std::path::Component::Normal(_)) || part.as_os_str() == ".git"
            })
        {
            continue;
        }
        stdin.extend_from_slice(path.as_bytes());
        stdin.push(0);
    }
    if stdin.is_empty() {
        return Default::default();
    }
    let Ok((output, _)) = run_git_bytes_allowing(
        cwd,
        &["check-ignore", "--stdin", "-z", "--no-index"],
        None,
        Some(&stdin),
        true,
        &[1],
    ) else {
        return Default::default();
    };
    output
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .map(str::to_owned)
        .collect()
}

/// The project's own Git-tracked paths (never the force-collected graph index).
/// A plain folder has no project Git, so its tracked set is empty.
pub(crate) fn project_tracked_paths(root: &Path) -> std::collections::BTreeSet<String> {
    if fs::symlink_metadata(root.join(".git")).is_err() {
        return Default::default();
    }
    project_git(root, &["ls-files", "-z", "--cached"])
        .ok()
        .map(|raw| {
            raw.split('\0')
                .filter(|name| !name.is_empty())
                .map(|name| name.replace('\\', "/"))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn tracked_path_matches(
    root: Option<&Path>,
    tracked: &std::collections::BTreeSet<String>,
    relative: &str,
) -> bool {
    if tracked.contains(relative) {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        let insensitive = root.is_some_and(crate::path_identity::case_insensitive_volume);
        if !insensitive && relative.is_ascii() {
            return false;
        }
        let target = Path::new(relative);
        return tracked.iter().any(|candidate| {
            if candidate.is_ascii() && relative.is_ascii() {
                insensitive && candidate.eq_ignore_ascii_case(relative)
            } else {
                crate::path_identity::macos_equivalent_path(
                    Path::new(candidate),
                    target,
                    insensitive,
                )
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = root;
        false
    }
}

fn resolved_existing_path(path: &Path) -> Option<PathBuf> {
    let canonical = path.canonicalize().ok()?;
    #[cfg(target_os = "macos")]
    {
        Some(crate::path_identity::actual_path(&canonical).unwrap_or(canonical))
    }
    #[cfg(not(target_os = "macos"))]
    Some(canonical)
}

#[cfg(target_os = "macos")]
pub(crate) fn resolve_disk_relative(root: &Path, relative: &Path) -> Option<String> {
    let insensitive = crate::path_identity::case_insensitive_volume(root);
    let mut dir = root.to_path_buf();
    let mut resolved = PathBuf::new();
    for component in relative.components() {
        let std::path::Component::Normal(part) = component else {
            return None;
        };
        if !resolved.as_os_str().is_empty() {
            let metadata = fs::symlink_metadata(&dir).ok()?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return None;
            }
        }
        let wanted = part.to_string_lossy();
        let wanted_folded = crate::path_identity::macos_fold_component(&wanted, insensitive);
        let mut matched: Option<std::ffi::OsString> = None;
        for item in fs::read_dir(&dir).ok()?.flatten() {
            let name = item.file_name();
            if name == part {
                matched = Some(name);
                break;
            }
            if matched.is_none()
                && crate::path_identity::macos_fold_component(
                    &name.to_string_lossy(),
                    insensitive,
                ) == wanted_folded
            {
                matched = Some(name);
            }
        }
        let actual_name = matched?;
        dir.push(&actual_name);
        resolved.push(actual_name);
    }
    resolved.to_str().map(str::to_owned)
}

/// One collection-boundary decision shared by every snapshot/scan/copy path.
/// Managed environment/cache scopes are always excluded. A generated artifact
/// is excluded only when the project's own Git does not track it, so committed
/// dependencies, build output or bytecode stay authored project content.
#[cfg(test)]
pub(crate) fn collection_excluded(
    relative: &Path,
    tracked: &std::collections::BTreeSet<String>,
    exclusions: &[String],
) -> bool {
    collection_excluded_inner(None, relative, tracked, exclusions)
}

pub(crate) struct TrackedPathIndex<'a> {
    root: &'a Path,
    has_project_git: bool,
    exact: &'a std::collections::BTreeSet<String>,
    #[cfg(target_os = "macos")]
    case_insensitive: bool,
    #[cfg(target_os = "macos")]
    folded: std::cell::OnceCell<std::collections::HashSet<String>>,
    generated_dirs: std::cell::OnceCell<std::collections::HashSet<String>>,
    #[cfg(target_os = "macos")]
    folded_generated_dirs: std::cell::OnceCell<std::collections::HashSet<String>>,
    ignored_target_cache: std::cell::RefCell<std::collections::HashMap<String, bool>>,
    nested_git_prefix_cache: std::cell::RefCell<std::collections::HashMap<String, bool>>,
    disk_ignored_targets: std::cell::OnceCell<std::collections::HashSet<String>>,
}

impl<'a> TrackedPathIndex<'a> {
    pub(crate) fn new(root: &'a Path, exact: &'a std::collections::BTreeSet<String>) -> Self {
        Self {
            root,
            has_project_git: fs::symlink_metadata(root.join(".git")).is_ok(),
            exact,
            #[cfg(target_os = "macos")]
            case_insensitive: crate::path_identity::case_insensitive_volume(root),
            #[cfg(target_os = "macos")]
            folded: std::cell::OnceCell::new(),
            generated_dirs: std::cell::OnceCell::new(),
            #[cfg(target_os = "macos")]
            folded_generated_dirs: std::cell::OnceCell::new(),
            ignored_target_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            nested_git_prefix_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
            disk_ignored_targets: std::cell::OnceCell::new(),
        }
    }

    fn has_nested_git_ancestor(&self, target_prefix: &str) -> bool {
        if let Some(&cached) = self.nested_git_prefix_cache.borrow().get(target_prefix) {
            return cached;
        }
        let mut nested = false;
        let mut cursor = 0;
        while let Some(slash) = target_prefix[cursor..].find('/') {
            let ancestor = &target_prefix[..cursor + slash];
            // A proper directory prefix present in `git ls-files --cached` is
            // a submodule gitlink; an untracked nested repo has its own `.git`.
            if self.matches(ancestor)
                || fs::symlink_metadata(self.root.join(ancestor).join(".git")).is_ok()
            {
                nested = true;
                break;
            }
            cursor += slash + 1;
        }
        self.nested_git_prefix_cache
            .borrow_mut()
            .insert(target_prefix.to_string(), nested);
        nested
    }

    fn check_project_ignored(&self, query: &str) -> bool {
        if let Some(&cached) = self.ignored_target_cache.borrow().get(query) {
            return cached;
        }
        let ignored = project_ignored_paths_raw(self.root, &[query]).contains(query);
        self.ignored_target_cache
            .borrow_mut()
            .insert(query.to_string(), ignored);
        ignored
    }

    fn disk_ignored_target_matches(&self, portable: &str) -> bool {
        let entries = self.disk_ignored_targets.get_or_init(|| {
            ignored_target_entries(self.root)
                .into_iter()
                .map(|entry| {
                    #[cfg(target_os = "macos")]
                    if self.case_insensitive || !entry.is_ascii() {
                        return crate::path_identity::fold_relative_path(
                            &entry,
                            self.case_insensitive,
                        );
                    }
                    entry
                })
                .collect()
        });
        if entries.is_empty() {
            return false;
        }
        #[cfg(target_os = "macos")]
        let normalized = if self.case_insensitive || !portable.is_ascii() {
            std::borrow::Cow::Owned(crate::path_identity::fold_relative_path(
                portable,
                self.case_insensitive,
            ))
        } else {
            std::borrow::Cow::Borrowed(portable)
        };
        #[cfg(not(target_os = "macos"))]
        let normalized = std::borrow::Cow::Borrowed(portable);
        let mut candidate: &str = normalized.as_ref();
        loop {
            if entries.contains(candidate) {
                return true;
            }
            let Some((parent, _)) = candidate.rsplit_once('/') else {
                return false;
            };
            candidate = parent;
        }
    }

    /// True when `relative` lives under a `target/` directory that matches the
    /// project's own Git ignore rules (`.gitignore`, `.git/info/exclude`, etc.).
    /// Fast-returns `false` for all paths outside `target/` and plain folders
    /// without `.git`. Callers check `self.matches(...)` separately so
    /// project-tracked files always remain collected.
    pub(crate) fn is_ignored_target(&self, relative: &Path, is_dir_hint: Option<bool>) -> bool {
        if !self.has_project_git {
            return false;
        }
        let Some((target_prefix, has_descendant)) = target_dir_prefix(relative) else {
            return false;
        };
        // Parent `.gitignore` rules never apply inside a submodule or nested
        // Git repository (`git check-ignore --no-index` does not stop at
        // nested `.git` boundaries).
        if self.has_nested_git_ancestor(&target_prefix) {
            return false;
        }
        if has_descendant {
            let portable = relative
                .components()
                .filter_map(|part| match part {
                    std::path::Component::Normal(raw) => Some(raw.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            // Check enclosing directories progressively from `target/` down to
            // the immediate parent, caching each directory once so rules like
            // `target/` or `target/debug/` short-circuit every descendant with
            // zero per-file subprocesses.
            let mut cursor = target_prefix.len();
            loop {
                let dir_query = format!("{}/", &portable[..cursor]);
                if self.check_project_ignored(&dir_query) {
                    return true;
                }
                let rest = &portable[cursor..];
                let Some(next_rel) = rest.strip_prefix('/') else {
                    break;
                };
                let Some(slash) = next_rel.find('/') else {
                    break;
                };
                cursor += 1 + slash;
            }
            let disk_meta = fs::symlink_metadata(self.root.join(relative)).ok();
            let is_dir = is_dir_hint.unwrap_or_else(|| {
                disk_meta
                    .as_ref()
                    .is_some_and(|meta| meta.is_dir() && !crate::workspace_symlinks::is_link(meta))
            });
            // For untracked non-directory files present on disk when no
            // enclosing directory is ignored (for example a non-ignored
            // `target/doc/` tree), consult one cached `git ls-files --others
            // --ignored --exclude-standard --directory` index instead of
            // spawning one `git check-ignore` subprocess per file.
            if !is_dir && disk_meta.is_some() && !self.matches(&portable) {
                return self.disk_ignored_target_matches(&portable);
            }
            let query = if is_dir {
                format!("{portable}/")
            } else {
                portable
            };
            return self.check_project_ignored(&query);
        }
        let is_dir = is_dir_hint.unwrap_or_else(|| {
            fs::symlink_metadata(self.root.join(relative))
                .is_ok_and(|meta| meta.is_dir() && !crate::workspace_symlinks::is_link(&meta))
        });
        let query = if is_dir {
            format!("{target_prefix}/")
        } else {
            target_prefix
        };
        self.check_project_ignored(&query)
    }

    pub(crate) fn matches(&self, relative: &str) -> bool {
        if self.exact.contains(relative) {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            if !self.case_insensitive && relative.is_ascii() {
                return false;
            }
            let folded = self.folded.get_or_init(|| {
                self.exact
                    .iter()
                    .map(|entry| {
                        crate::path_identity::fold_relative_path(entry, self.case_insensitive)
                    })
                    .collect()
            });
            return folded.contains(&crate::path_identity::fold_relative_path(
                relative,
                self.case_insensitive,
            ));
        }
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// True when at least one project-tracked file lives inside `relative`
    /// under an excluded generated-artifact or reserved Pi^n runtime
    /// directory (e.g. `__pycache__/tracked.pyc` or `.pi-n/tracked.txt`),
    /// so directory traversal must descend into it instead of pruning the
    /// entire directory.
    pub(crate) fn has_tracked_generated_descendant(&self, relative: &str) -> bool {
        let dirs = self.generated_dirs.get_or_init(|| {
            let mut set = std::collections::HashSet::new();
            for entry in self.exact {
                let path = Path::new(entry);
                if is_generated_artifact(path)
                    || is_reserved_pi_n_runtime_path(path)
                    || is_under_target_dir(path)
                {
                    let mut parent = path.parent();
                    while let Some(dir) = parent.filter(|p| !p.as_os_str().is_empty()) {
                        set.insert(dir.to_string_lossy().replace('\\', "/"));
                        parent = dir.parent();
                    }
                }
            }
            set
        });
        if dirs.is_empty() {
            return false;
        }
        if dirs.contains(relative) {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            if !self.case_insensitive && relative.is_ascii() {
                return false;
            }
            let folded = self.folded_generated_dirs.get_or_init(|| {
                dirs.iter()
                    .map(|dir| crate::path_identity::fold_relative_path(dir, self.case_insensitive))
                    .collect()
            });
            return folded.contains(&crate::path_identity::fold_relative_path(
                relative,
                self.case_insensitive,
            ));
        }
        #[cfg(not(target_os = "macos"))]
        false
    }
}

/// Pi^n-owned runtime directories and in-flight publish temp files that may
/// coexist inside a checkout (for example a dev backend writing `.pi-n/events.sqlite*`
/// while a packaged desktop app runs against the same repository). Ordinary
/// project files such as `.pi-n-project.json` or `.pi-n-project/config`
/// remain collected.
pub(crate) fn is_reserved_pi_n_runtime_path(relative: &Path) -> bool {
    if relative
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(".pi-n-publish-"))
        .and_then(|name| name.strip_suffix(".tmp"))
        .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return true;
    }
    relative.components().any(|component| match component {
        std::path::Component::Normal(raw) => {
            let name = raw.to_string_lossy();
            name.eq_ignore_ascii_case(".pi-n")
                || name.eq_ignore_ascii_case(".pi-n-worktrees")
                || name.eq_ignore_ascii_case(".pi-n-workspaces")
                || name.eq_ignore_ascii_case(".pi-n-state")
        }
        _ => false,
    })
}

pub(crate) fn is_host_metadata_path(relative: &Path) -> bool {
    cfg!(target_os = "macos")
        && relative.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.eq_ignore_ascii_case(".DS_Store") || name.starts_with("._")
        })
}

pub(crate) fn collection_excluded_with_index(
    root: &Path,
    relative: &Path,
    tracked: &TrackedPathIndex<'_>,
    exclusions: &[String],
) -> bool {
    collection_excluded_with_index_hint(root, relative, tracked, exclusions, None)
}

pub(crate) fn collection_excluded_with_index_hint(
    root: &Path,
    relative: &Path,
    tracked: &TrackedPathIndex<'_>,
    exclusions: &[String],
    is_dir_hint: Option<bool>,
) -> bool {
    if exclusions
        .iter()
        .any(|scope| scope_contains_at(root, relative, Path::new(scope)))
    {
        return true;
    }
    // Most entries are ordinary project files. Check cheap name/path predicates
    // before allocating a normalized path and querying the tracked set.
    let reserved = is_reserved_pi_n_runtime_path(relative);
    let host_meta = is_host_metadata_path(relative);
    let generated = !reserved
        && !host_meta
        && (is_generated_artifact(relative) || tracked.is_ignored_target(relative, is_dir_hint));
    if !reserved && !host_meta && !generated {
        return false;
    }
    let portable = relative.to_string_lossy().replace('\\', "/");
    if tracked.matches(&portable) {
        return false;
    }
    if host_meta {
        return true;
    }
    !tracked.has_tracked_generated_descendant(&portable)
}

#[cfg(test)]
fn tracked_has_descendant(
    root: Option<&Path>,
    tracked: &std::collections::BTreeSet<String>,
    relative: &str,
) -> bool {
    let prefix = format!("{}/", relative.trim_end_matches('/'));
    if tracked
        .range(prefix.clone()..)
        .next()
        .is_some_and(|candidate| candidate.starts_with(&prefix))
    {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        let insensitive = root.is_some_and(crate::path_identity::case_insensitive_volume);
        if !insensitive && relative.is_ascii() {
            return false;
        }
        let target_folded = format!(
            "{}/",
            crate::path_identity::fold_relative_path(relative.trim_end_matches('/'), insensitive)
        );
        return tracked.iter().any(|candidate| {
            crate::path_identity::fold_relative_path(candidate, insensitive)
                .starts_with(&target_folded)
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = root;
        false
    }
}

#[cfg(test)]
fn collection_excluded_inner(
    root: Option<&Path>,
    relative: &Path,
    tracked: &std::collections::BTreeSet<String>,
    exclusions: &[String],
) -> bool {
    // Other Runs may capture the source while an adjacent copy or another
    // Pi^n instance's `.pi-n/` runtime store is live. As with generated
    // artifacts, an explicitly tracked project file wins over the reserved-name
    // convention.
    if exclusions.iter().any(|scope| {
        root.map_or_else(
            || scope_contains(relative, Path::new(scope)),
            |root| scope_contains_at(root, relative, Path::new(scope)),
        )
    }) {
        return true;
    }
    let reserved = is_reserved_pi_n_runtime_path(relative);
    let host_meta = is_host_metadata_path(relative);
    let generated = !reserved && !host_meta && is_generated_artifact(relative);
    if !reserved && !host_meta && !generated {
        return false;
    }
    let portable = relative.to_string_lossy().replace('\\', "/");
    if tracked_path_matches(root, tracked, &portable) {
        return false;
    }
    if host_meta {
        return true;
    }
    !tracked_has_descendant(root, tracked, &portable)
}

/// Git pathspecs that exclude generated artifacts from a forced `git add` or
/// from a live untracked-file listing.
pub(crate) fn generated_artifact_pathspecs() -> Vec<String> {
    let mut specs = Vec::new();
    for dir in GENERATED_ARTIFACT_DIRS {
        specs.push(format!(":(exclude,glob,icase)**/{dir}"));
        specs.push(format!(":(exclude,glob,icase)**/{dir}/**"));
    }
    for (parent, child) in GENERATED_ARTIFACT_SCOPED_DIRS {
        specs.push(format!(":(exclude,glob,icase)**/{parent}/{child}"));
        specs.push(format!(":(exclude,glob,icase)**/{parent}/{child}/**"));
    }
    for (parent, prefix) in GENERATED_ARTIFACT_SCOPED_PREFIXES {
        specs.push(format!(":(exclude,glob,icase)**/{parent}/{prefix}*"));
        specs.push(format!(":(exclude,glob,icase)**/{parent}/{prefix}*/**"));
    }
    for entry in CARGO_TARGET_CACHE_ENTRIES {
        specs.push(format!(":(exclude,glob,icase)**/target/**/{entry}"));
        specs.push(format!(":(exclude,glob,icase)**/target/**/{entry}/**"));
    }
    for suffix in CARGO_TARGET_CACHE_SUFFIXES {
        specs.push(format!(":(exclude,glob,icase)**/target/**/*{suffix}"));
    }
    for suffix in GENERATED_ARTIFACT_SUFFIXES {
        specs.push(format!(":(exclude,glob,icase)**/*{suffix}"));
    }
    specs
}

/// Return untracked paths/directories under `target/` that match the project's
/// `.gitignore` rules, using a single `--directory`-collapsed `git ls-files`
/// query so Cargo build outputs are excluded from forced `git add` and status
/// scans without traversing into large `node_modules/` or `target/` trees.
pub(crate) fn ignored_target_entries(path: &Path) -> Vec<String> {
    if fs::symlink_metadata(path.join(".git")).is_err() {
        return Vec::new();
    }
    let Ok(bytes) = project_git_bytes(
        path,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
        None,
    ) else {
        return Vec::new();
    };
    bytes
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| std::str::from_utf8(entry).ok())
        .map(|entry| entry.trim_end_matches('/'))
        .filter(|entry| !entry.is_empty() && is_under_target_dir(Path::new(entry)))
        .map(str::to_owned)
        .collect()
}

pub(crate) fn ignored_target_pathspecs(path: &Path) -> Vec<String> {
    ignored_target_entries(path)
        .into_iter()
        .map(|entry| format!(":(exclude,literal){entry}"))
        .collect()
}

pub(crate) fn scoped_args_at(path: &Path, base: &[&str], exclusions: &[String]) -> Vec<String> {
    let mut args: Vec<String> = base.iter().map(|s| s.to_string()).collect();
    if !exclusions.is_empty() {
        args.extend(["--".into(), ".".into()]);
        for scope in exclusions {
            push_exclude_scope_specs(path, scope, &mut args);
        }
    }
    args
}

pub(crate) fn repository_status(path: &Path, exclusions: &[String]) -> Result<String, String> {
    // Graph source status compares the working tree against the host snapshot;
    // node workspaces resolve to their own Git view. The user's staged state is
    // preserved separately and is intentionally not part of Graph collection.
    let args = scoped_args_at(path, &["status", "--porcelain", "-z"], exclusions);
    let raw = repository_git(path, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
    if crate::workspace_view::is_bound(path) {
        // Rebuildable caches are not collected, so do not enumerate them as
        // ignored files. Installed dependencies remain real project changes.
        let mut ignored_args = vec![
            "ls-files".to_string(),
            "--others".to_string(),
            "--ignored".to_string(),
            "--exclude-standard".to_string(),
            "-z".to_string(),
            "--".to_string(),
            ".".to_string(),
        ];
        ignored_args.extend(generated_artifact_pathspecs());
        ignored_args.extend(ignored_target_pathspecs(path));
        let ignored_args = ignored_args.iter().map(String::as_str).collect::<Vec<_>>();
        let ignored = git(path, &ignored_args)?;
        let tracked = project_tracked_paths(path);
        let tracked_index = TrackedPathIndex::new(path, &tracked);
        let mut status = raw;
        for name in ignored.split('\0').filter(|s| !s.is_empty()) {
            if status_path_excluded(name, Some(path), None, exclusions, &tracked)
                || (tracked_index.is_ignored_target(Path::new(name), None)
                    && !tracked_index.matches(&name.replace('\\', "/")))
            {
                continue;
            }
            status.push_str(&format!("!! {name}\0"));
        }
        return Ok(status);
    }
    let mut status = filtered_status(raw, path, exclusions);
    if !cfg!(target_os = "macos") {
        let mut args = scoped_args_at(
            path,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ],
            exclusions,
        );
        // Generated artifacts are not collected, so do not enumerate them.
        if exclusions.is_empty() {
            args.extend(["--".to_string(), ".".to_string()]);
        }
        args.extend(generated_artifact_pathspecs());
        args.extend(ignored_target_pathspecs(path));
        let ignored = repository_git(path, &args.iter().map(String::as_str).collect::<Vec<_>>())?;
        let ignored = ignored_host_metadata(&ignored, path, exclusions);
        if !ignored.is_empty() {
            if !status.is_empty() {
                status.push('\n');
            }
            status.push_str(&ignored);
        }
    }
    Ok(status)
}

/// Re-stage generated artifacts that the project's own Git tracks, which the
/// generated-artifact `git add` pathspecs would otherwise drop. Deletions are
/// recorded explicitly so a removed tracked artifact is not resurrected.
fn restore_tracked_generated(
    path: &Path,
    tracked: &std::collections::BTreeSet<String>,
    exclusions: &[String],
    local: bool,
) -> Result<(), String> {
    let generated: Vec<&String> = tracked
        .iter()
        .filter(|name| {
            // A tracked artifact inside a managed scope stays excluded: the
            // managed scope is runtime-owned even when the user committed it.
            (is_generated_artifact(Path::new(name)) || is_under_target_dir(Path::new(name)))
                && !exclusions
                    .iter()
                    .any(|scope| scope_contains_at(path, Path::new(name), Path::new(scope)))
        })
        .collect();
    if generated.is_empty() {
        return Ok(());
    }
    let mut present: Vec<String> = Vec::new();
    let mut missing: Vec<&str> = Vec::new();
    for name in generated {
        #[cfg(target_os = "macos")]
        {
            if let Some(disk_name) = resolve_disk_relative(path, Path::new(name.as_str())) {
                present.push(disk_name);
            } else {
                missing.push(name.as_str());
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if fs::symlink_metadata(path.join(name)).is_ok() {
                present.push(name.to_string());
            } else {
                missing.push(name.as_str());
            }
        }
    }
    let run = |args: Vec<String>| -> Result<(), String> {
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        if local {
            git(path, &args)
        } else {
            repository_git(path, &args)
        }
        .map(|_| ())
    };
    if !present.is_empty() {
        let mut args = vec!["add".to_string(), "-f".to_string(), "--".to_string()];
        args.extend(present);
        run(args)?;
    }
    if !missing.is_empty() {
        let mut args = vec![
            "update-index".to_string(),
            "--force-remove".to_string(),
            "--".to_string(),
        ];
        args.extend(missing.iter().map(|name| (*name).to_string()));
        run(args)?;
    }
    Ok(())
}

fn status_path_excluded(
    name: &str,
    root: Option<&Path>,
    data: Option<&Path>,
    exclusions: &[String],
    tracked: &std::collections::BTreeSet<String>,
) -> bool {
    if crate::path_identity::is_runtime_metadata_path(Path::new(name)) {
        return true;
    }
    if exclusions.iter().any(|scope| {
        root.map_or_else(
            || scope_contains(Path::new(name), Path::new(scope)),
            |root| scope_contains_at(root, Path::new(name), Path::new(scope)),
        )
    }) {
        return true;
    }
    if is_generated_artifact(Path::new(name))
        && !tracked_path_matches(root, tracked, &name.replace('\\', "/"))
    {
        return true;
    }
    root.zip(data).is_some_and(|(root, data)| {
        data.strip_prefix(root).ok().is_some_and(|relative| {
            let relative = relative.to_string_lossy().replace('\\', "/");
            !relative.is_empty() && scope_contains_at(root, Path::new(name), Path::new(&relative))
        })
    })
}

fn filtered_status(raw: String, root: &Path, exclusions: &[String]) -> String {
    filtered_status_for(raw, root, exclusions, cfg!(target_os = "macos"))
}

fn filtered_status_for(raw: String, root: &Path, exclusions: &[String], macos: bool) -> String {
    if raw.is_empty() {
        return raw;
    }
    let tracked = project_tracked_paths(root);
    let tracked_index = TrackedPathIndex::new(root, &tracked);
    let root = resolved_existing_path(root);
    let data = resolved_existing_path(&data_root());
    let mut lines = Vec::new();
    let mut fields = raw.split('\0');
    while let Some(entry) = fields.next() {
        if entry.len() < 4 {
            continue;
        }
        let code = &entry[..2];
        let path = &entry[3..];
        // Generated artifacts and untracked gitignored Cargo `target/` outputs
        // are not collected, so an untracked one is not a collection-relevant
        // change and must not fail a cleanliness check.
        if (code == "??" || code == "!!")
            && (is_generated_artifact(Path::new(path))
                || tracked_index.is_ignored_target(Path::new(path), None))
        {
            continue;
        }
        let renamed = code.contains('R') || code.contains('C');
        // macOS treats Finder bookkeeping as host metadata. Elsewhere it is an
        // ordinary project file, but tracked edits remain visible on every host.
        if is_host_metadata_name(path) {
            if macos && (code == "??" || code == "!!") {
                continue;
            }
            if code == "!!"
                && status_path_excluded(
                    path,
                    root.as_deref(),
                    data.as_deref(),
                    exclusions,
                    &tracked,
                )
            {
                continue;
            }
        } else if code == "!!" {
            continue;
        }
        let mut line = format!("{code} {path}");
        if renamed {
            if let Some(original) = fields.next() {
                line.push_str(&format!(" -> {original}"));
            }
        }
        lines.push(line);
    }
    lines.join("\n")
}

fn ignored_host_metadata(raw: &str, root: &Path, exclusions: &[String]) -> String {
    let tracked = project_tracked_paths(root);
    let root = resolved_existing_path(root);
    let data = resolved_existing_path(&data_root());
    raw.split('\0')
        .filter(|path| {
            !path.is_empty()
                && is_host_metadata_name(path)
                && !status_path_excluded(
                    path,
                    root.as_deref(),
                    data.as_deref(),
                    exclusions,
                    &tracked,
                )
        })
        .map(|path| format!("!! {path}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Host bookkeeping that macOS filters from dirty reports; other hosts still
/// force-collect it as ordinary project data.
fn is_host_metadata_name(relative: &str) -> bool {
    let relative = relative.trim_end_matches('/');
    let name = relative.rsplit('/').next().unwrap_or(relative);
    name.eq_ignore_ascii_case(".DS_Store") || name.starts_with("._")
}

/// macOS host bookkeeping is not project output. Windows keeps its existing
/// collection strategy because its metadata files are not part of this policy.
/// Tracked metadata remains in the snapshot: the caller re-adds exact paths.
pub(crate) fn is_host_metadata(relative: &str) -> bool {
    cfg!(target_os = "macos") && is_host_metadata_name(relative)
}

fn host_metadata_exclusions() -> Vec<String> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    [
        ":(exclude,glob,icase).DS_Store",
        ":(exclude,glob,icase)**/.DS_Store",
        ":(exclude,glob)._*",
        ":(exclude,glob)**/._*",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[cfg(target_os = "macos")]
fn capture_tracked_host_metadata(
    path: &Path,
    exclusions: &[String],
    local: bool,
) -> Result<Vec<String>, String> {
    // The exclusion below also hides metadata the user explicitly tracked.
    // Capture paths already in the index before clearing/refreshing it, never
    // newly discovered files, while keeping managed scopes excluded.
    let run = |args: &[&str]| {
        if local {
            git(path, args)
        } else {
            repository_git(path, args)
        }
    };
    let tracked = run(&[
        "ls-files",
        "-z",
        "--",
        ":(glob,icase).DS_Store",
        ":(glob,icase)**/.DS_Store",
        ":(glob)._*",
        ":(glob)**/._*",
    ])?;
    let mut seen: std::collections::BTreeSet<String> = tracked
        .split('\0')
        .filter(|name| {
            !name.is_empty()
                && !crate::path_identity::is_runtime_metadata_path(Path::new(name))
                && !exclusions
                    .iter()
                    .any(|scope| scope_contains_at(path, Path::new(name), Path::new(scope)))
        })
        .map(str::to_owned)
        .collect();
    if !local && is_standard_git(path) {
        for name in project_tracked_paths(path) {
            if is_host_metadata(&name)
                && !crate::path_identity::is_runtime_metadata_path(Path::new(&name))
                && !exclusions
                    .iter()
                    .any(|scope| scope_contains_at(path, Path::new(&name), Path::new(scope)))
                && !tracked_path_matches(Some(path), &seen, &name)
            {
                seen.insert(name);
            }
        }
    }
    Ok(seen.into_iter().collect())
}

#[cfg(target_os = "macos")]
fn stage_tracked_host_metadata_list(
    path: &Path,
    tracked: &[String],
    local: bool,
) -> Result<(), String> {
    let run = |args: &[&str]| {
        if local {
            git(path, args)
        } else {
            repository_git(path, args)
        }
    };
    let present: Vec<String> = tracked
        .iter()
        .filter_map(|name| resolve_disk_relative(path, Path::new(name)))
        .collect();
    for chunk in present.chunks(100) {
        let mut args = vec!["add", "-f", "--"];
        args.extend(chunk.iter().map(String::as_str));
        run(&args)?;
    }
    Ok(())
}

/// Internal snapshot label. All Graph commits stay private; delivery never
/// creates a commit in the user's repository.
pub(crate) const SNAPSHOT_COMMIT_MESSAGE: &str = "snapshot";

pub(crate) fn raw_checkout_attributes(metadata: &Path) -> Result<(), String> {
    fs::create_dir_all(metadata.join("info")).map_err(|e| e.to_string())?;
    fs::write(
        metadata.join("info/attributes"),
        b"* -text -filter -ident -working-tree-encoding\n",
    )
    .map_err(|e| e.to_string())
}

/// Stage into the physical workspace's own Git index (or its hidden metadata),
/// never into a source shadow database keyed by that path.
pub(crate) fn stage_scoped_local(path: &Path, exclusions: &[String]) -> Result<(), String> {
    stage_scoped_impl(path, exclusions, true)
}

/// Remove managed environment/cache scopes from the index without touching the
/// working tree. A Merger that staged one itself must not leak it into the merge
/// commit, while the live files stay available to the environment.
pub(crate) fn unstage_scoped(path: &Path, exclusions: &[String]) -> Result<(), String> {
    if exclusions.is_empty() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let matched = matched_tracked_scoped(path, exclusions)?;
        for chunk in matched.chunks(100) {
            let mut args = vec![
                "rm".to_string(),
                "--cached".to_string(),
                "--ignore-unmatch".to_string(),
                "-q".to_string(),
                "--".to_string(),
            ];
            args.extend(chunk.iter().map(|entry| format!(":(literal){entry}")));
            let args = args.iter().map(String::as_str).collect::<Vec<_>>();
            git(path, &args)?;
        }
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut args = vec![
            "rm".to_string(),
            "-r".to_string(),
            "--cached".to_string(),
            "--ignore-unmatch".to_string(),
            "-q".to_string(),
            "--".to_string(),
        ];
        args.extend(scope_pathspecs(exclusions));
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        git(path, &args)?;
        Ok(())
    }
}

/// Whether the index currently tracks a managed environment/cache scope.
pub(crate) fn has_tracked_scoped(path: &Path, exclusions: &[String]) -> Result<bool, String> {
    if exclusions.is_empty() {
        return Ok(false);
    }
    #[cfg(target_os = "macos")]
    {
        return Ok(!matched_tracked_scoped(path, exclusions)?.is_empty());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut args = vec!["ls-files".to_string(), "-z".to_string(), "--".to_string()];
        args.extend(scope_pathspecs(exclusions));
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        Ok(!git(path, &args)?.trim_matches('\0').is_empty())
    }
}

#[cfg(target_os = "macos")]
fn matched_tracked_scoped(path: &Path, exclusions: &[String]) -> Result<Vec<String>, String> {
    let raw = git(path, &["ls-files", "-z"])?;
    Ok(raw
        .split('\0')
        .filter(|entry| {
            !entry.is_empty()
                && exclusions
                    .iter()
                    .any(|scope| scope_contains_at(path, Path::new(entry), Path::new(scope)))
        })
        .map(str::to_owned)
        .collect())
}

#[cfg(not(target_os = "macos"))]
fn scope_pathspecs(exclusions: &[String]) -> Vec<String> {
    exclusions
        .iter()
        .map(|scope| {
            let scope = scope.replace('\\', "/");
            if cfg!(windows) {
                format!(":(literal,icase){scope}")
            } else {
                format!(":(literal){scope}")
            }
        })
        .collect()
}

fn push_exclude_scope_specs(path: &Path, scope: &str, pathspecs: &mut Vec<String>) {
    let scope = scope.replace('\\', "/");
    let scope = scope.trim_end_matches('/');
    if scope.is_empty() {
        return;
    }
    let mut variants = Vec::new();
    let mut push_variant = |candidate: String| {
        if !variants.contains(&candidate) {
            variants.push(candidate);
        }
    };
    push_variant(scope.to_string());
    #[cfg(target_os = "macos")]
    {
        let insensitive = crate::path_identity::case_insensitive_volume(path);
        if !scope.is_ascii() {
            push_variant(crate::path_identity::macos_nfd(scope));
            push_variant(crate::path_identity::macos_nfc(scope));
        }
        if let Some(disk_rel) = resolve_disk_relative(path, Path::new(scope)) {
            push_variant(disk_rel.replace('\\', "/"));
        }
        for variant in variants {
            if insensitive {
                pathspecs.push(format!(":(exclude,literal,icase){variant}"));
            } else {
                pathspecs.push(format!(":(exclude,literal){variant}"));
            }
        }
        return;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        for variant in variants {
            if cfg!(windows) {
                pathspecs.push(format!(":(exclude,literal,icase){variant}"));
            } else {
                pathspecs.push(format!(":(exclude,literal){variant}"));
            }
        }
    }
}

fn stage_scoped_impl(path: &Path, exclusions: &[String], local: bool) -> Result<(), String> {
    if crate::workspace_view::is_bound(path) {
        crate::workspace_view::stage_project_scoped(
            path,
            &private_git_dir(path).ok_or("Missing graph Git")?,
            exclusions,
        )?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    let tracked_host_metadata = capture_tracked_host_metadata(path, exclusions, local)?;
    // Runtime deliberately overrides Git's ignore rules for project files:
    // every ordinary project file becomes part of the node/source Git snapshot.
    // Only Pi^n internals, Runtime data, managed environment scopes and
    // untracked macOS host metadata stay outside the code snapshot.
    let mut pathspecs = vec![
        ":(exclude,glob).pi-n*".to_string(),
        ":(exclude,glob).pi-n*/**".to_string(),
        ":(exclude,glob)**/.pi-n*".to_string(),
        ":(exclude,glob)**/.pi-n*/**".to_string(),
    ];
    pathspecs.extend(host_metadata_exclusions());
    if let (Some(root), Some(data)) = (
        resolved_existing_path(path),
        resolved_existing_path(&data_root()),
    ) {
        if let Ok(relative) = data.strip_prefix(&root) {
            if !relative.as_os_str().is_empty() {
                let relative = relative.to_string_lossy().replace('\\', "/");
                push_exclude_scope_specs(path, &relative, &mut pathspecs);
                pathspecs.push(format!(":(exclude,glob){relative}/**"));
            }
        }
    }
    for scope in exclusions {
        push_exclude_scope_specs(path, scope, &mut pathspecs);
    }
    // Generated dependency/bytecode artifacts and untracked `.gitignore`-matched
    // Cargo `target/` outputs are not collected unless the project's own Git
    // tracks them (re-added after the add below).
    let tracked = project_tracked_paths(path);
    pathspecs.extend(generated_artifact_pathspecs());
    let ignored_targets = ignored_target_entries(path);
    pathspecs.extend(
        ignored_targets
            .iter()
            .map(|entry| format!(":(exclude,literal){entry}")),
    );
    let mut args = vec![
        "add".to_string(),
        "-f".to_string(),
        "-A".to_string(),
        "--".to_string(),
        ".".to_string(),
    ];
    args.extend(pathspecs);
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    if local {
        #[cfg(target_os = "macos")]
        git(path, &["read-tree", "--empty"])?;
        git(path, &args)?;
        if !exclusions.is_empty() {
            // Even when an agent staged a managed scope itself, a node snapshot
            // must not carry it. Keep the live files and stage only their removal.
            unstage_scoped(path, exclusions)?;
        }
        if !ignored_targets.is_empty() {
            unstage_scoped(path, &ignored_targets)?;
        }
    } else {
        #[cfg(target_os = "macos")]
        repository_git(path, &["read-tree", "--empty"])?;
        repository_git(path, &args)?;
    }
    restore_tracked_generated(path, &tracked, exclusions, local)?;
    #[cfg(target_os = "macos")]
    stage_tracked_host_metadata_list(path, &tracked_host_metadata, local)?;
    Ok(())
}

pub(crate) fn copy_ordinary_files(
    source: &Path,
    destination: &Path,
    exclusions: &[String],
    runtime_data: &Path,
) -> Result<(), String> {
    let source = resolved_existing_path(source)
        .ok_or_else(|| format!("Cannot resolve source directory: {}", source.display()))?;
    let destination = resolved_existing_path(destination)
        .ok_or_else(|| format!("Cannot resolve destination directory: {}", destination.display()))?;
    let source_tracked = tracked_paths(&source)?;
    let destination_tracked = tracked_paths(&destination)?;
    let project_tracked = project_tracked_paths(&source);
    let project_tracked_index = TrackedPathIndex::new(&source, &project_tracked);
    let runtime_data = resolved_existing_path(runtime_data);
    // Pre-index destination tracked paths and their ancestors so the filter
    // checks overlap in O(depth) instead of O(N_files * N_tracked).
    #[cfg(target_os = "macos")]
    let dest_insensitive = crate::path_identity::case_insensitive_volume(&destination);
    let normalize_dest = |value: &Path| -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            let mut out = PathBuf::new();
            for component in value.components() {
                match component {
                    std::path::Component::CurDir => {}
                    std::path::Component::Normal(part) => {
                        out.push(crate::path_identity::macos_fold_component(
                            &part.to_string_lossy(),
                            dest_insensitive,
                        ));
                    }
                    other => out.push(other.as_os_str()),
                }
            }
            out
        }
        #[cfg(not(target_os = "macos"))]
        {
            PathBuf::from(crate::path_identity::lexical_key(value))
        }
    };
    let mut dest_tracked_exact = std::collections::HashSet::with_capacity(destination_tracked.len());
    let mut dest_tracked_ancestors = std::collections::HashSet::with_capacity(destination_tracked.len());
    for tracked in &destination_tracked {
        let norm = normalize_dest(Path::new(tracked));
        let mut cursor: Option<&Path> = Some(norm.as_path());
        while let Some(prefix) = cursor.filter(|p| !p.as_os_str().is_empty()) {
            if !dest_tracked_ancestors.insert(prefix.to_path_buf()) {
                break;
            }
            cursor = prefix.parent();
        }
        dest_tracked_exact.insert(norm);
    }
    crate::native_copy::copy_tree(&source, &destination, |relative| {
        let Some(name) = relative.to_str().map(|name| {
            if cfg!(windows) {
                name.replace('\\', "/")
            } else {
                name.to_owned()
            }
        }) else {
            return false;
        };
        let norm_name = normalize_dest(Path::new(&name));
        let overlaps_dest_tracked = dest_tracked_ancestors.contains(&norm_name)
            || norm_name
                .ancestors()
                .skip(1)
                .any(|ancestor| !ancestor.as_os_str().is_empty() && dest_tracked_exact.contains(ancestor));
        crate::path_identity::is_runtime_metadata_path(relative)
            || tracked_path_matches(Some(&source), &source_tracked, &name)
            || ((is_generated_artifact(relative)
                || project_tracked_index.is_ignored_target(relative, None))
                && !project_tracked_index.matches(&name))
            || is_host_metadata(&name)
            || overlaps_dest_tracked
            || exclusions
                .iter()
                .any(|scope| scope_contains_at(&source, relative, Path::new(scope)))
            || runtime_data.as_ref().is_some_and(|data| {
                data != &source
                    && data
                        .strip_prefix(&source)
                        .ok()
                        .is_some_and(|data_rel| scope_contains_at(&source, relative, data_rel))
            })
    })
}

fn tracked_paths(repository: &Path) -> Result<std::collections::BTreeSet<String>, String> {
    Ok(repository_git(repository, &["ls-files", "-z", "--cached"])?
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(|name| {
            if cfg!(windows) {
                name.replace('\\', "/")
            } else {
                name.to_owned()
            }
        })
        .collect())
}

/// A private Planner/node slot owns its own Git database (visible or hidden).
/// Never route it through the source shadow used for source capture.
fn snapshot_private_workspace_scoped(path: &Path, exclusions: &[String]) -> Result<String, String> {
    if !git(path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty() {
        return Err("Unresolved merge conflicts remain".into());
    }
    stage_scoped_local(path, exclusions)?;
    if !git(path, &["diff", "--cached", "--name-only"])?.is_empty() {
        git(path, &["commit", "-m", SNAPSHOT_COMMIT_MESSAGE])?;
    }
    git(path, &["rev-parse", "HEAD"])
}

/// Exclusions never alter source .gitignore or unstage unrelated user changes.
pub(crate) fn snapshot_repository_scoped(
    path: &Path,
    exclusions: &[String],
) -> Result<String, String> {
    snapshot_source_scoped(path, exclusions, true)
}

/// Inspect the live worktree without creating a snapshot commit, ref or
/// project-view evidence. Publication only needs this to compare the source
/// against a retained input, so it must not pay for the durable record that a
/// real snapshot requires. The result is a tree object; `rev-parse <result>^{tree}`
/// and `read-tree` accept it exactly like a snapshot commit.
pub(crate) fn live_tree_scoped(path: &Path, exclusions: &[String]) -> Result<String, String> {
    snapshot_source_scoped(path, exclusions, false)
}

fn snapshot_source_scoped(
    path: &Path,
    exclusions: &[String],
    evidence: bool,
) -> Result<String, String> {
    if private_slot_layout(path) {
        if !evidence {
            if !git(path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty() {
                return Err("Unresolved merge conflicts remain".into());
            }
            stage_scoped_local(path, exclusions)?;
            return git(path, &["write-tree"]);
        }
        return snapshot_private_workspace_scoped(path, exclusions);
    }
    if is_standard_git(path) {
        if !git(path, &["diff", "--name-only", "--diff-filter=U"])?.is_empty()
            || git(path, &["rev-parse", "--verify", "MERGE_HEAD"]).is_ok()
        {
            return Err("Unresolved or unrelated source merge remains".into());
        }
        let shadow_path = shadow_repo_dir(path)?;
        let shadow_lock = shadow_use_lock(&shadow_path)?;
        let _shadow_guard = shadow_lock.read().map_err(|e| e.to_string())?;
        let index_lock = host_index_lock(path)?;
        let _index_guard = index_lock.lock().map_err(|e| e.to_string())?;
        // A source view embeds the project's own Git state, so only a durable
        // snapshot inspects it; a live tree check compares collected content.
        let source_inspection = if evidence {
            Some(crate::workspace_view::inspect_source_scoped_with_stats(
                path, exclusions,
            )?)
        } else {
            None
        };
        let identity = source_inspection
            .as_ref()
            .map(|inspected| crate::workspace_view::view_identity(&inspected.view))
            .transpose()?;
        let head = git(path, &["rev-parse", "HEAD"]).ok();
        let shadow = {
            let lock = host_ref_lock(path)?;
            let _guard = lock.lock().map_err(|e| e.to_string())?;
            ensure_shadow_metadata(path)?
        };
        let shadow_text = shadow.to_str().ok_or("Invalid internal repository path")?;
        if let Some(head) = head.as_deref() {
            if repository_git(path, &["cat-file", "-e", &format!("{head}^{{commit}}")]).is_err() {
                let url = git_file_url(private_git_dir(path).as_deref().unwrap_or(path))?;
                git(
                    path,
                    &[
                        "--git-dir",
                        shadow_text,
                        "fetch",
                        "-q",
                        "--no-tags",
                        "--no-write-fetch-head",
                        "--no-auto-gc",
                        &url,
                        head,
                    ],
                )?;
            }
        }
        if !evidence {
            return crate::workspace_view::live_tree_scoped(
                path,
                &shadow,
                exclusions,
                head.as_deref(),
            );
        }
        if let Some(head) = head.as_deref() {
            // Read/write only the private index. The user's index and branch are
            // untouched, even when their staged content differs from the worktree.
            repository_git(path, &["read-tree", head])?;
        } else {
            // An unborn repository has no user commit to copy. Build a root
            // snapshot from the current files without creating one in the user
            // repository.
            repository_git(path, &["read-tree", "--empty"])?;
        }
        let tree = if let Some(inspected) = source_inspection.as_ref() {
            crate::workspace_view::stage_project_with_view(path, &shadow, &inspected.view)?
        } else {
            crate::workspace_view::stage_project_scoped(path, &shadow, exclusions)?
        };
        let original = match head.as_deref() {
            Some(head) => Some(repository_git(
                path,
                &["rev-parse", &format!("{head}^{{tree}}")],
            )?),
            None => None,
        };
        let lock = host_ref_lock(path)?;
        let _guard = lock.lock().map_err(|e| e.to_string())?;
        let published = repository_git(
            path,
            &["rev-parse", "--verify", "refs/pi-n/published/source"],
        )
        .ok();
        let composed = repository_git(
            path,
            &["rev-parse", "--verify", "refs/pi-n/published/composed"],
        )
        .ok();
        let bridge = head
            .as_deref()
            .zip(published.as_deref())
            .zip(composed.as_deref())
            .and_then(|((head, published), composed)| {
                repository_git(path, &["merge-base", "--is-ancestor", published, head])
                    .is_ok()
                    .then_some(composed)
            });
        let input_ref = format!(
            "refs/pi-n/inputs/{}-{}-{}-{}",
            head.as_deref().unwrap_or("unborn"),
            tree,
            bridge.unwrap_or("source"),
            identity
                .as_deref()
                .ok_or("Missing current source-view identity")?
        );
        let message = format!(
            "snapshot\n\nworkspace-view:{}",
            identity
                .as_ref()
                .ok_or("Missing current source-view identity")?
        );
        // Source snapshots follow the observed source history. Reusing an older
        // matching tree after the user reverted an edit would otherwise make the
        // fork's dirty baseline an incoming change and restore the reverted file.
        // Walk first-parent history if an older process left shadow HEAD on an
        // unrecorded commit, so source-view ancestry is never silently severed.
        let previous = head.as_deref().and_then(|head| {
            repository_git(path, &["rev-list", "--first-parent", "-n", "32", "HEAD"])
                .ok()
                .and_then(|history| {
                    history
                        .lines()
                        .find(|candidate| {
                            *candidate != head
                                && crate::workspace_view::has_record(path, candidate)
                                && repository_git(path, &["merge-base", head, candidate]).is_ok()
                                && repository_git(
                                    path,
                                    &["merge-base", "--is-ancestor", candidate, head],
                                )
                                .is_err()
                        })
                        .map(str::to_owned)
                })
        });
        let existing = repository_git(path, &["rev-parse", "--verify", &input_ref])
            .ok()
            .filter(|existing| {
                crate::workspace_view::has_record(path, existing)
                    && previous.as_deref().is_none_or(|previous| {
                        repository_git(path, &["merge-base", "--is-ancestor", previous, existing])
                            .is_ok()
                    })
            });
        let (snapshot, newly_created) = if let Some(existing) = existing {
            (existing, false)
        } else {
            let changed_view = match (head.as_deref(), source_inspection.as_ref()) {
                (Some(head), Some(inspected)) if original.as_deref() == Some(tree.as_str()) => {
                    crate::workspace_view::source_record_changed(path, head, &inspected.view)?
                }
                _ => false,
            };
            let snapshot = match head.as_deref() {
                Some(head)
                    if bridge.is_none()
                        && previous.is_none()
                        && original.as_deref() == Some(tree.as_str())
                        && !changed_view =>
                {
                    head.to_string()
                }
                _ => {
                    // Include both the current user commit and the preceding
                    // observed source view when they diverged (for example the
                    // user committed while nodes were running). A published
                    // result is a third possible parent, never user history.
                    let parents: Vec<String> = head
                        .as_deref()
                        .into_iter()
                        .chain(previous.as_deref())
                        .chain(bridge)
                        .map(str::to_owned)
                        .collect();
                    let parents = independent_heads(path, &parents)?;
                    let mut args = vec!["commit-tree", tree.as_str()];
                    for parent in &parents {
                        args.extend(["-p", parent.as_str()]);
                    }
                    args.extend(["-m", message.as_str()]);
                    repository_git(path, &args)?
                }
            };
            (snapshot, true)
        };
        // Persist the project-view record BEFORE advancing shadow `HEAD` or
        // caching refs: if the source changes mid-capture and fails, shadow
        // `HEAD` must stay on the previous recorded snapshot so subsequent
        // retries preserve the common ancestor needed for publication.
        if !crate::workspace_view::has_record(path, &snapshot) {
            if let (Some(identity), Some(inspected)) = (identity.as_deref(), source_inspection) {
                crate::workspace_view::capture_source_with_inspection(
                    path, &snapshot, identity, exclusions, inspected,
                )?;
            } else if let Some(identity) = identity {
                crate::workspace_view::capture_source(path, &snapshot, &identity)?;
            } else {
                // A scoped snapshot (managed environment/cache scopes excluded)
                // still needs reconstructable evidence for its base.
                crate::workspace_view::capture_source_scoped(path, &snapshot, exclusions)?;
            }
        }
        if newly_created {
            repository_git(path, &["update-ref", &input_ref, &snapshot])?;
        }
        repository_git(path, &["update-ref", "HEAD", &snapshot])?;
        repository_git(
            path,
            &[
                "update-ref",
                &format!("refs/pi-n/heads/{snapshot}"),
                &snapshot,
            ],
        )?;
        Ok(snapshot)
    } else {
        let canonical = path.canonicalize().map_err(|error| error.to_string())?;
        let shadow_path = shadow_repo_dir(&canonical)?;
        let shadow_lock = shadow_use_lock(&shadow_path)?;
        let _shadow_guard = shadow_lock.read().map_err(|e| e.to_string())?;
        let index_lock = host_index_lock(&canonical)?;
        let _index_guard = index_lock.lock().map_err(|e| e.to_string())?;
        let shadow = {
            let lock = host_ref_lock(&canonical)?;
            let _guard = lock.lock().map_err(|e| e.to_string())?;
            ensure_shadow_metadata(&canonical)?
        };
        let git_dir_str = shadow.to_str().ok_or("Invalid shadow path")?;
        let work_tree_str = canonical.to_str().ok_or("Invalid target path")?;
        let source_inspection = if evidence {
            Some(crate::workspace_view::inspect_source_scoped_with_stats(
                &canonical, exclusions,
            )?)
        } else {
            None
        };
        let identity = source_inspection
            .as_ref()
            .map(|inspected| crate::workspace_view::view_identity(&inspected.view))
            .transpose()?;
        if !evidence {
            return crate::workspace_view::live_tree_scoped(&canonical, &shadow, exclusions, None);
        }
        if let Some(inspected) = source_inspection.as_ref() {
            crate::workspace_view::stage_project_with_view(&canonical, &shadow, &inspected.view)?;
        } else {
            crate::workspace_view::stage_project_scoped(&canonical, &shadow, exclusions)?;
        }
        let lock = host_ref_lock(&canonical)?;
        let _guard = lock.lock().map_err(|e| e.to_string())?;
        let prior_head = git(
            &canonical,
            &["--git-dir", git_dir_str, "rev-parse", "-q", "--verify", "HEAD"],
        )
        .ok();
        let unborn = prior_head.is_none();
        let status = if unborn {
            String::new()
        } else {
            git(
                &canonical,
                &[
                    "--git-dir",
                    git_dir_str,
                    "--work-tree",
                    work_tree_str,
                    "diff",
                    "--cached",
                    "--name-only",
                ],
            )?
        };
        let changed_view = if status.trim().is_empty() && !unborn {
            let head = prior_head
                .as_deref()
                .ok_or("Missing previous plain snapshot HEAD")?;
            crate::workspace_view::source_record_changed(
                &canonical,
                head,
                &source_inspection
                    .as_ref()
                    .ok_or("Missing source view")?
                    .view,
            )?
        } else {
            false
        };
        let mut head_moved = false;
        if !status.trim().is_empty() || unborn || changed_view {
            let mut commit = vec![
                "--git-dir",
                git_dir_str,
                "--work-tree",
                work_tree_str,
                "commit",
                "-q",
            ];
            if status.trim().is_empty() {
                commit.push("--allow-empty");
            }
            commit.extend(["-m", SNAPSHOT_COMMIT_MESSAGE]);
            git(&canonical, &commit)?;
            head_moved = true;
        }
        let head = match bridge_plain_snapshot(&canonical) {
            Ok(head) => head,
            Err(error) => {
                if head_moved {
                    rollback_shadow_head(&canonical, prior_head.as_deref());
                }
                return Err(error);
            }
        };
        head_moved |= prior_head.as_deref() != Some(head.as_str());
        if !crate::workspace_view::has_record(&canonical, &head) {
            let capture_result = if let (Some(identity), Some(inspected)) =
                (identity.as_deref(), source_inspection)
            {
                crate::workspace_view::capture_source_with_inspection(
                    &canonical, &head, identity, exclusions, inspected,
                )
            } else if let Some(identity) = &identity {
                crate::workspace_view::capture_source(&canonical, &head, identity)
            } else {
                crate::workspace_view::capture_source_scoped(&canonical, &head, exclusions)
            };
            if let Err(error) = capture_result {
                if head_moved {
                    rollback_shadow_head(&canonical, prior_head.as_deref());
                }
                return Err(error);
            }
        }
        Ok(head)
    }
}

/// Snapshot only isolated Graph workspaces. Executions in the source directory
/// (Serial and source-direct follow-ups) never stage, commit or create Git metadata.
pub fn snapshot_execution(
    path: &Path,
    repository: &Path,
    node_name: &str,
) -> Result<String, String> {
    snapshot_execution_for_run(path, repository, node_name, None)
}

pub fn snapshot_execution_for_run(
    path: &Path,
    repository: &Path,
    node_name: &str,
    run_id: Option<&str>,
) -> Result<String, String> {
    let canonical_repo = repository
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let canonical_path = path.canonicalize().map_err(|error| error.to_string())?;
    if crate::path_identity::same_path(&canonical_path, &canonical_repo) {
        Ok(String::new())
    } else {
        snapshot_node_for_run(&canonical_path, &canonical_repo, node_name, run_id)
    }
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod workspace_tests;

#[cfg(all(test, windows))]
#[path = "git_console_tests.rs"]
mod git_console_tests;

#[cfg(test)]
mod status_filter_tests {
    use super::*;

    #[test]
    fn ignored_host_metadata_is_platform_specific_and_scoped() {
        let raw = concat!(
            "!! ._late\0",
            "!! nested/.DS_Store\0",
            "!! node_modules/build.o\0",
            "!! managed/._cache\0",
            "?? ._new\0",
            " M .DS_Store\0",
        )
        .to_string();
        let root = Path::new("/nonexistent-pi-n-status-root");
        let exclusions = vec!["managed".to_string()];

        let macos = filtered_status_for(raw.clone(), root, &exclusions, true);
        assert!(!macos.contains("._late"), "{macos}");
        assert!(!macos.contains("nested/.DS_Store"), "{macos}");
        assert!(!macos.contains("._new"), "{macos}");
        assert!(macos.contains(" M .DS_Store"), "{macos}");

        let other = filtered_status_for(raw, root, &exclusions, false);
        assert!(other.contains("!! ._late"), "{other}");
        assert!(other.contains("!! nested/.DS_Store"), "{other}");
        // This legacy status helper reports ignored host metadata only; private
        // project views enumerate ordinary ignored files in repository_status.
        assert!(!other.contains("node_modules"), "{other}");
        assert!(!other.contains("managed/._cache"), "{other}");
        assert!(other.contains("?? ._new"), "{other}");
        assert!(other.contains(" M .DS_Store"), "{other}");

        let ignored = ignored_host_metadata(
            "._late\0nested/.DS_Store\0node_modules/build.o\0managed/._cache\0",
            root,
            &exclusions,
        );
        assert!(ignored.contains("!! ._late"), "{ignored}");
        assert!(ignored.contains("!! nested/.DS_Store"), "{ignored}");
        assert!(!ignored.contains("node_modules"), "{ignored}");
        assert!(!ignored.contains("managed/._cache"), "{ignored}");
    }

    #[test]
    fn ignored_host_metadata_is_collected_from_git_ls_files() {
        let temp = tempfile::tempdir().unwrap();
        let repository = temp.path().join("repo");
        fs::create_dir(&repository).unwrap();
        git(&repository, &["init", "-q"]).unwrap();
        fs::write(repository.join(".gitignore"), ".DS_Store\n._*\n").unwrap();
        fs::create_dir(repository.join("nested")).unwrap();
        fs::write(repository.join("._late"), "late").unwrap();
        fs::write(repository.join("nested/.DS_Store"), "nested").unwrap();
        fs::write(repository.join("nested/keep.txt"), "keep").unwrap();
        let raw = repository_git(
            &repository,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ],
        )
        .unwrap();
        let result = ignored_host_metadata(&raw, &repository, &[]);
        assert!(result.contains("!! ._late"), "{result}");
        assert!(result.contains("!! nested/.DS_Store"), "{result}");
        assert!(!result.contains("nested/keep.txt"), "{result}");
    }
}
