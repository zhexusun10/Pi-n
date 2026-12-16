//! Preflight a private checkout, not the source directory or the whole Run.
use super::{git, git_bytes};
use std::{collections::BTreeMap, io, path::Path, sync::Mutex};

/// One physical free-space floor per volume, shared with dispatch admission.
pub(crate) const DISK_HEADROOM: u64 = 512 * 1024 * 1024;

// Tree IDs are immutable. Reuse the byte counts from staging across sibling
// nodes, but never cache the available space on their destination volume.
static TREE_BYTES: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

pub(crate) fn record_checkout_bytes(tree: &str, bytes: u64) {
    let mut sizes = TREE_BYTES.lock().unwrap_or_else(|e| e.into_inner());
    if sizes.len() >= 128 {
        sizes.clear();
    }
    sizes.insert(tree.to_owned(), bytes);
}

pub(crate) fn checkout_bytes(path: &Path, target: &str) -> Result<u64, String> {
    let tree = git(
        path,
        &["rev-parse", "--verify", &format!("{target}^{{tree}}")],
    )?;
    if let Some(bytes) = TREE_BYTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&tree)
    {
        return Ok(*bytes);
    }
    // After a restart, or for a Git-composed or SHA-256 tree, ask Git for
    // logical blob sizes. Count duplicate contents once per checked-out path.
    let bytes = tree_bytes_from_git(path, &tree)?;
    record_checkout_bytes(&tree, bytes);
    Ok(bytes)
}

fn tree_bytes_from_git(path: &Path, tree: &str) -> Result<u64, String> {
    // Keep a single raw buffer even for large trees; filenames are opaque.
    let listing = git_bytes(path, &["ls-tree", "-r", "-l", "-z", tree], None, None)?;
    let mut bytes = 0u64;
    for entry in listing.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        // Gitlinks have no checked-out blob and show '-' for the size.
        let header = entry.split(|b| *b == b'\t').next().unwrap_or_default();
        let size = std::str::from_utf8(header)
            .map_err(|_| "Invalid Git tree header")?
            .split_ascii_whitespace()
            .nth(3)
            .ok_or("Missing Git object size")?;
        if size != "-" {
            bytes = bytes.saturating_add(size.parse().map_err(|_| "Invalid Git object size")?);
        }
    }
    Ok(bytes)
}

/// A reused slot can still need new files (e.g. a larger direct parent),
/// or have lost files since checkout. Only do this extra work when a full
/// checkout would not fit. Do not assume replaced files free their blocks.
pub(crate) fn rewrite_bytes(path: &Path, target: &str) -> Result<u64, String> {
    let changes = git_bytes(
        path,
        &[
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "--no-color",
            target,
            "--",
        ],
        None,
        None,
    )?;
    // --no-renames makes each record exactly header NUL path NUL. The
    // target is the *old* side: entries added only in the slot cost nothing.
    let mut objects = Vec::new();
    for header in changes
        .split(|b| *b == 0)
        .step_by(2)
        .filter(|h| !h.is_empty())
    {
        let mut fields = header.split(|b| *b == b' ');
        if matches!(fields.next(), Some(b":000000" | b":160000")) {
            continue;
        }
        let oid = fields.nth(1).ok_or("Missing checkout blob ID")?;
        if !matches!(oid.len(), 40 | 64) || !oid.iter().all(u8::is_ascii_hexdigit) {
            return Err("Invalid checkout blob ID".into());
        }
        objects.extend_from_slice(oid);
        objects.push(b'\n');
    }
    if objects.is_empty() {
        return Ok(0);
    }
    let sizes = git_bytes(
        path,
        &["cat-file", "--batch-check=%(objectsize)"],
        None,
        Some(&objects),
    )?;
    std::str::from_utf8(&sizes)
        .map_err(|_| "Invalid Git object sizes")?
        .lines()
        .try_fold(0u64, |bytes, size| {
            Ok(bytes.saturating_add(size.parse().map_err(|_| "Invalid Git object size")?))
        })
}

#[cfg(test)]
thread_local! {
    // Use the same simulated (volume ID, physical free bytes) at dispatch
    // and checkout. Per-thread values keep concurrent tests independent.
    pub(crate) static TEST_DISK_SPACE: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// The checkout may only spend verified savings, never a prediction made
/// before selecting a slot. A caller with a lease also passes its byte limit.
pub(crate) fn checkout_requirement(
    path: &Path,
    target: &str,
    reused: bool,
    limit: u64,
) -> Result<u64, String> {
    let bytes = checkout_bytes(path, target)?;
    if reused && bytes > limit {
        rewrite_bytes(path, target)
    } else {
        Ok(bytes)
    }
}

pub(crate) fn checkout_shortage(path: &Path, required: u64, available: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    format!(
        "独立工作区磁盘空间不足：{}。预计需要 {} MiB，可用 {} MiB。请释放该磁盘的空间后重试。",
        path.display(),
        required.div_ceil(MIB),
        available / MIB
    )
}

pub(crate) fn check(path: &Path, target: &str, reused: bool) -> Result<(), String> {
    let available = available_bytes(path).map_err(|error| {
        format!(
            "无法查询独立工作区的可用磁盘空间：{}：{error}",
            path.display()
        )
    })?;
    #[cfg(test)]
    let available = TEST_DISK_SPACE.get().map_or(available, |(_, free)| free);
    // Non-node callers (e.g. publication) do not own a scheduler lease.
    let capacity = available.saturating_sub(DISK_HEADROOM);
    let required = checkout_requirement(path, target, reused, capacity)?;
    if available < DISK_HEADROOM || capacity < required {
        return Err(checkout_shortage(
            path,
            required.saturating_add(DISK_HEADROOM),
            available,
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn available_bytes(path: &Path) -> io::Result<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut stats = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated and a successful call initializes stats.
    let stats = unsafe {
        if libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        stats.assume_init()
    };
    Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

#[cfg(windows)]
pub(crate) fn available_bytes(path: &Path) -> io::Result<u64> {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let mut dir: Vec<_> = path.canonicalize()?.as_os_str().encode_wide().collect();
    // GetDiskFreeSpaceExW requires a trailing separator for UNC paths.
    if !dir.ends_with(&[b'\\' as u16]) {
        dir.push(b'\\' as u16);
    }
    dir.push(0);
    let mut available = 0;
    // SAFETY: dir is NUL-terminated, available is writable, and the two
    // optional out parameters can be null. The first count honors quotas.
    if unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut available, null_mut(), null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(available)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace;
    use std::fs;

    fn set_capacity(bytes: u64) {
        TEST_DISK_SPACE.set(Some((0, DISK_HEADROOM + bytes)));
    }

    #[test]
    fn private_checkout_space_counts_large_trees_without_a_fixed_limit() {
        // 64 x 64 paths pointing at one 4 MiB blob. Exercise Git's cold
        // size lookup on Windows too, without allocating a 16 GiB file.
        let temp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(temp.path()).unwrap();
        let blob = repo.blob(&vec![42; 4 * 1024 * 1024]).unwrap();
        let mut group = repo.treebuilder(None).unwrap();
        for i in 0..64 {
            group.insert(format!("file {i}"), blob, 0o100644).unwrap();
        }
        let subtree = group.write().unwrap();
        let mut root = repo.treebuilder(None).unwrap();
        for i in 0..64 {
            root.insert(format!("group {i}"), subtree, 0o040000)
                .unwrap();
        }
        let tree = root.write().unwrap().to_string();
        let bytes = 16u64 << 30;
        assert_eq!(checkout_bytes(temp.path(), &tree).unwrap(), bytes);
        set_capacity(bytes - 1);
        let error = check(temp.path(), &tree, false).unwrap_err();
        assert!(error.contains("16896 MiB"), "{error}"); // 16 GiB + the volume floor
        set_capacity(bytes);
        check(temp.path(), &tree, false).unwrap();
        TEST_DISK_SPACE.set(None);
    }

    #[test]
    fn cold_sparse_checkout_charges_only_verified_bytes_and_rolls_back_on_shortage() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir_all(source.join("models")).unwrap();
        let weight = "models/large.bin";
        let size = (32 << 20) + 13;
        crate::native_copy::sparse::fixture(&source.join(weight), size);
        fs::write(source.join("ordinary"), b"123456").unwrap();
        let head = workspace::snapshot_repository(&source).unwrap();
        let run = temp
            .path()
            .join(".pi-n-worktrees")
            .join(uuid::Uuid::new_v4().to_string());
        let slot = run.join("new");
        set_capacity(5);
        let error = workspace::prepare(&source, &slot, &head, &[]).unwrap_err();
        assert!(error.contains("磁盘空间不足"), "{error}");
        assert!(!slot.join(weight).exists());
        assert!(!workspace::private_git_dir(&slot)
            .unwrap()
            .join("index")
            .exists());
        set_capacity(6);
        workspace::prepare(&source, &slot, &head, &[]).unwrap();
        let leaf = slot.join(weight);
        assert_eq!(fs::metadata(&leaf).unwrap().len(), size);
        assert_eq!(
            fs::read(&leaf).unwrap(),
            fs::read(source.join(weight)).unwrap()
        );
        assert!(crate::native_copy::sparse::cost(&leaf, &fs::metadata(&leaf).unwrap()).is_some());
        // Corrupt the cached copy without changing its length. A matching
        // filename/size is never enough to discount the pinned Git blob.
        let record = workspace::shadow_repo_dir(&source)
            .unwrap()
            .join("agent-views")
            .join(&head);
        let seed = fs::read_dir(record.join("cow"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        use std::io::Write;
        fs::OpenOptions::new()
            .write(true)
            .open(&seed)
            .unwrap()
            .write_all(b"other")
            .unwrap();
        let other = run.join("corrupt");
        let error = workspace::prepare(&source, &other, &head, &[]).unwrap_err();
        assert!(error.contains("磁盘空间不足"), "{error}");
        assert!(!other.join(weight).exists());
        assert_eq!(&fs::read(leaf).unwrap()[..5], b"begin");
        TEST_DISK_SPACE.set(None);
        workspace::prepare(&source, &other, &head, &[]).unwrap();
        assert_eq!(&fs::read(other.join(weight)).unwrap()[..5], b"begin");
    }

    #[test]
    fn private_checkout_space_rechecks_growth_before_reusing_a_slot() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("unchanged"), "a file already present").unwrap();
        let base = workspace::snapshot_repository(&source).unwrap();
        let run = temp
            .path()
            .join(".pi-n-worktrees")
            .join(uuid::Uuid::new_v4().to_string());
        let slot = run.join("reused");
        let parent = run.join("parent");
        workspace::prepare(&source, &slot, &base, &[]).unwrap();
        workspace::prepare(&source, &parent, &base, &[]).unwrap();
        fs::write(parent.join("new file"), "123456").unwrap();
        let head = workspace::snapshot_node(&parent, &source, "parent").unwrap();
        let parents = [head];
        set_capacity(5);
        let error = workspace::prepare(&source, &slot, &base, &parents).unwrap_err();
        assert!(error.contains("磁盘空间不足"), "{error}");
        assert!(!slot.join("new file").exists());
        crate::workspace_view::validate_ready(&slot, &source).unwrap();
        set_capacity(6);
        workspace::prepare(&source, &slot, &base, &parents).unwrap();
        assert_eq!(fs::read(slot.join("new file")).unwrap(), b"123456");
        TEST_DISK_SPACE.set(None);
    }

    #[test]
    fn private_checkout_space_uses_pinned_tree_and_rechecks_failed_allocations() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        for file in ["one.txt", "two with spaces.txt"] {
            fs::write(source.join(file), "abc").unwrap();
        }
        let base = workspace::snapshot_repository(&source).unwrap();
        let slot = temp
            .path()
            .join(".pi-n-worktrees")
            .join(uuid::Uuid::new_v4().to_string())
            .join("worker");
        fs::create_dir_all(&slot).unwrap();
        set_capacity(5);
        let error = workspace::prepare(&source, &slot, &base, &[]).unwrap_err();
        assert!(error.contains("磁盘空间不足"), "{error}");
        assert!(error.contains(&slot.display().to_string()));
        assert!(!slot.join("one.txt").exists());
        assert_eq!(tree_bytes_from_git(&slot, &base).unwrap(), 6);
        // Retrying an incomplete allocation must still check; changing the
        // live source must not change the recorded checkout's estimate.
        fs::write(source.join("one.txt"), "much larger than six bytes").unwrap();
        let error = workspace::prepare(&source, &slot, &base, &[]).unwrap_err();
        assert!(error.contains("磁盘空间不足"), "{error}");
        set_capacity(6);
        workspace::prepare(&source, &slot, &base, &[]).unwrap();
        assert_eq!(fs::read(slot.join("one.txt")).unwrap(), b"abc");
        // Reusing the same checkout doesn't require a second full copy,
        // but a missing file still needs its full size even with an index.
        set_capacity(0);
        workspace::prepare(&source, &slot, &base, &[]).unwrap();
        fs::remove_file(slot.join("one.txt")).unwrap();
        let error = workspace::prepare(&source, &slot, &base, &[]).unwrap_err();
        assert!(error.contains("磁盘空间不足"), "{error}");
        set_capacity(3);
        workspace::prepare(&source, &slot, &base, &[]).unwrap();
        assert_eq!(fs::read(slot.join("one.txt")).unwrap(), b"abc");
        TEST_DISK_SPACE.set(None);
    }
}
