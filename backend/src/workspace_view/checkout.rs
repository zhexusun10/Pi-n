//! Optional large-file reuse for private Graph checkouts. The pinned Git tree
//! remains authoritative. Hints and reflink seeds live and die with a view;
//! neither is required to reconstruct it. Never consult a live source on retry.
use super::{record_path, Entry, View};
use crate::{native_copy, path_safety::real_child_path, workspace};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(crate) const MIN_BYTES: u64 = 8 * 1024 * 1024;
// This is a disposable optimization, not a limit on the project or its files.
const MAX_HINT_BYTES: u64 = 8 * 1024 * 1024;
const HINTS: &str = "large-files.json";
const SEEDS: &str = "cow";

pub(super) fn save_hints(root: &Path, pending: &Path, view: &View, names: &[String]) {
    if names.is_empty() {
        return;
    }
    let files: BTreeMap<_, _> = names
        .iter()
        .filter_map(|name| match view.entries.get(name)? {
            Entry::File { blob, .. } => Some((name, blob)),
            _ => None,
        })
        .collect();
    let Ok(bytes) = serde_json::to_vec(&files) else {
        return;
    };
    if bytes.len() as u64 > MAX_HINT_BYTES || fs::write(pending.join(HINTS), bytes).is_err() {
        return;
    }
    let seeds = pending.join(SEEDS);
    if fs::create_dir(&seeds).is_err() {
        return;
    }
    let mut copies = native_copy::SeedCopies::new();
    for (name, blob) in files {
        let destination = seeds.join(blob);
        if destination.exists() {
            continue; // identical project files share a seed, never a writable inode
        }
        let Ok(Some(file)) = real_child_path(root, &root.join(name), true) else {
            continue;
        };
        let _ = copies.copy(&file, &destination);
    }
    let _ = fs::remove_dir(seeds); // only if empty
}

fn read_hints(path: &Path) -> Option<BTreeMap<String, String>> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_HINT_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_HINT_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_HINT_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn hints(
    source: &Path,
    head: &str,
    need_seeds: bool,
) -> Option<(PathBuf, BTreeMap<String, String>)> {
    let record = record_path(source, head).ok()?;
    let shadow = record.parent()?.parent()?;
    let hints = real_child_path(shadow, &record.join(HINTS), true).ok()??;
    let seeds = record.join(SEEDS);
    if need_seeds {
        real_child_path(shadow, &seeds, false).ok()??;
    }
    Some((seeds, read_hints(&hints)?))
}

/// Query Git for just the hinted blob lengths. A corrupt (possibly huge
/// sparse) cache entry must not be cloned or hashed before this check. Do
/// not pay `ls-tree -l`'s object lookup cost for every small project file.
fn hinted_sizes<'a>(
    repo: &Path,
    listing: &'a str,
    files: &BTreeMap<String, String>,
) -> Result<BTreeMap<&'a str, u64>, String> {
    let mut sizes = BTreeMap::new();
    for item in listing.split('\0') {
        let Some((header, name)) = item.split_once('\t') else {
            continue;
        };
        if !files.contains_key(name) {
            continue;
        }
        let Some(("100644" | "100755", oid)) = header.split_once(" blob ") else {
            continue;
        };
        sizes.insert(oid, 0);
    }
    if sizes.is_empty() {
        return Ok(sizes);
    }
    let mut request = Vec::new();
    for oid in sizes.keys() {
        request.extend_from_slice(oid.as_bytes());
        request.push(b'\n');
    }
    let response = workspace::git_bytes(
        repo,
        &["cat-file", "--batch-check=%(objectsize)"],
        None,
        Some(&request),
    )?;
    let invalid = "Invalid checkout seed size response";
    let mut lines = std::str::from_utf8(&response).map_err(|_| invalid)?.lines();
    for size in sizes.values_mut() {
        *size = lines.next().ok_or(invalid)?.parse().map_err(|_| invalid)?;
    }
    if lines.next().is_some() {
        return Err(invalid.into());
    }
    Ok(sizes)
}

/// A capacity hint is not evidence of filesystem support. When a full batch
/// would not fit, test the actual copy path, including both hops for an input
/// that has not yet been snapshotted. Temporary names are never agent slots.
fn trial(
    input: &Path,
    dir: &Path,
    copies: &mut native_copy::SeedCopies,
) -> Option<tempfile::NamedTempFile<u64>> {
    tempfile::Builder::new()
        .prefix(".pi-n-clone-probe-")
        .make_in(dir, |path| {
            copies
                .copy(input, path)
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::Unsupported))
        })
        .ok()
}

pub(crate) fn checkout_savings(
    source: &Path,
    worktrees: &Path,
    head: &str,
    live: &[(PathBuf, u64)],
) -> u64 {
    let existing = |path: &Path| {
        path.ancestors()
            .find(|p| p.is_dir())
            .and_then(|dir| dir.canonicalize().ok())
    };
    let Some(work) = existing(worktrees) else {
        return 0;
    };
    let Ok(shadow) = workspace::shadow_repo_dir(source) else {
        return 0;
    };
    let Some(store) = existing(&shadow) else {
        return 0;
    };
    // Do not write a probe inside the project even for a misconfigured root.
    let Ok(root) = source.canonicalize() else {
        return 0;
    };
    if workspace::scope_contains(&work, &root) || workspace::scope_contains(&store, &root) {
        return 0;
    }
    let mut capture = native_copy::SeedCopies::new();
    let mut restore = native_copy::SeedCopies::new();
    let mut savings = 0u64;
    if head.is_empty() {
        for (file, len) in live {
            let Ok(Some(file)) = real_child_path(source, file, true) else {
                continue;
            };
            let Some(seed) = trial(&file, &store, &mut capture) else {
                continue;
            };
            if let Some(copy) = trial(seed.path(), &work, &mut restore) {
                if fs::metadata(copy.path()).is_ok_and(|meta| meta.len() == *len) {
                    savings = savings.saturating_add(len.saturating_sub(*copy.as_file()));
                }
            }
        }
        return savings;
    }
    // Only count paths and lengths from the pinned tree. A stale, missing or
    // corrupt sidecar must not manufacture a discount, even after restart.
    let Some((seeds, files)) = hints(source, head, true) else {
        return 0;
    };
    let Ok(listing) = workspace::git(&shadow, &["ls-tree", "-r", "-z", head]) else {
        return 0;
    };
    let Ok(sizes) = hinted_sizes(&shadow, &listing, &files) else {
        return 0;
    };
    for item in listing.split('\0') {
        let Some((header, name)) = item.split_once('\t') else {
            continue;
        };
        let Some(blob) = files.get(name) else {
            continue;
        };
        let Some(("100644" | "100755", oid)) = header.split_once(" blob ") else {
            continue;
        };
        let Some(&len) = sizes.get(oid) else { continue };
        if len < MIN_BYTES
            || blob.len() != 40
            || !blob.bytes().all(|b| b.is_ascii_hexdigit())
            || (oid.len() == 40 && oid != blob)
        {
            continue;
        }
        let Ok(Some(seed)) = real_child_path(&seeds, &seeds.join(blob), true) else {
            continue;
        };
        if !fs::metadata(&seed).is_ok_and(|m| m.len() == len) {
            continue;
        }
        if let Some(copy) = trial(&seed, &work, &mut restore) {
            // The budget is already tight. A same-size damaged seed would
            // otherwise admit work that cannot fall back to the full blob.
            // Hash the disposable output, not a potentially changing source.
            let matches = if oid.len() == 40 {
                git2::Oid::hash_file(git2::ObjectType::Blob, copy.path())
                    .is_ok_and(|actual| actual.to_string() == oid)
            } else {
                let file = crate::native::host_path(copy.path());
                file.to_str().is_some_and(|file| {
                    workspace::git(&shadow, &["hash-object", "--no-filters", "--", file])
                        .is_ok_and(|actual| actual == oid)
                })
            };
            if matches {
                savings = savings.saturating_add(len.saturating_sub(*copy.as_file()));
            }
        }
    }
    savings
}

#[derive(Default)]
pub(crate) struct Primed {
    pub(crate) indexed: bool,
    created: Vec<(PathBuf, u128)>,
}

impl Primed {
    /// A space rejection before checkout must not strand sparse copies or
    /// delete any pre-existing file, even if a path has since been replaced.
    pub(crate) fn discard(self, slot: &Path) {
        for (path, id) in self.created {
            let Ok(Some(file)) = real_child_path(slot, &path, true) else {
                continue;
            };
            if identity(&file) == Some(id) && fs::remove_file(&file).is_ok() {
                for dir in path.ancestors().skip(1).take_while(|dir| *dir != slot) {
                    if fs::remove_dir(dir).is_err() {
                        break;
                    }
                }
            }
        }
    }
}

fn identity(file: &Path) -> Option<u128> {
    let meta = fs::symlink_metadata(file).ok()?;
    let (id, count) = crate::workspace_metadata::file_identity(file, &meta).ok()?;
    (count == 1).then_some(id)
}

pub(crate) fn prime_checkout(source: &Path, slot: &Path, head: &str, fresh: bool) -> Primed {
    let mut result = Primed::default();
    if let Some((seeds, files)) = hints(source, head, fresh) {
        let mut copies = native_copy::SeedCopies::new();
        // A failed optimization must not prevent a normal forced checkout.
        // Only a successful Git refresh can enable incremental space accounting.
        let ok = prime(slot, head, fresh, &seeds, &files, |from, to| {
            if copies.copy(from, to).is_none() {
                return Ok(false);
            }
            if let Some(id) = identity(to) {
                result.created.push((to.to_owned(), id));
            }
            Ok(true)
        })
        .is_ok();
        result.indexed = ok && !result.created.is_empty();
        #[cfg(test)]
        if result.indexed {
            super::storage_probe::PRIMED_ID.set(Some(result.created[0].1));
        }
    }
    result
}

fn prime(
    slot: &Path,
    head: &str,
    fresh: bool,
    seeds: &Path,
    files: &BTreeMap<String, String>,
    mut clone_file: impl FnMut(&Path, &Path) -> Result<bool, String>,
) -> Result<(), String> {
    // Never stage an untracked leftover or replace an unmerged index entry.
    // A recycled slot may have a file where the next tree has a directory.
    let listing = if fresh {
        workspace::git(slot, &["ls-tree", "-r", "-z", head])?
    } else {
        workspace::git(slot, &["ls-files", "--stage", "-z"])?
    };
    let sizes = if fresh {
        hinted_sizes(slot, &listing, files)?
    } else {
        BTreeMap::new()
    };
    let mut paths = Vec::new();
    let mut index_info = Vec::new();
    for item in listing.split('\0') {
        let Some((header, name)) = item.split_once('\t') else {
            continue;
        };
        let Some(blob) = files.get(name) else {
            continue;
        };
        let fields = if fresh {
            header.split_once(" blob ")
        } else {
            header
                .strip_suffix(" 0")
                .and_then(|entry| entry.split_once(' '))
        };
        let Some((mode, oid)) = fields else {
            continue;
        };
        if !matches!(mode, "100644" | "100755")
            || blob.len() != 40
            || !blob.bytes().all(|b| b.is_ascii_hexdigit())
            // SHA-256 Git trees still have SHA-1 view keys. Git refresh
            // checks actual bytes against its own object format below.
            || (oid.len() == 40 && oid != blob)
            || Path::new(name).components().any(|part| match part {
                std::path::Component::Normal(part) => {
                    part.eq_ignore_ascii_case(std::ffi::OsStr::new(".git"))
                }
                _ => true,
            })
        {
            continue;
        }
        let target = slot.join(name);
        if fresh {
            let Ok(Some(seed)) = real_child_path(seeds, &seeds.join(blob), true) else {
                continue;
            };
            if !fs::metadata(&seed).is_ok_and(|m| sizes.get(oid) == Some(&m.len()))
                || !matches!(real_child_path(slot, &target, true), Ok(None))
            {
                continue;
            }
            let Some(parent) = target.parent() else {
                continue;
            };
            // A failed optional copy must not turn an empty cold slot into
            // a nonempty one after a space rejection. Preserve existing dirs.
            let missing: Vec<_> = parent
                .ancestors()
                .take_while(|dir| *dir != slot && !dir.exists())
                .collect();
            if fs::create_dir_all(parent).is_err()
                || !matches!(clone_file(&seed, &target), Ok(true))
            {
                for dir in missing {
                    let _ = fs::remove_dir(dir);
                }
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let bits = if mode == "100755" { 0o700 } else { 0o600 };
                fs::set_permissions(&target, fs::Permissions::from_mode(bits))
                    .map_err(|e| e.to_string())?;
            }
            // ls-tree's format is accepted verbatim by --index-info. Never
            // write a seed's unchecked object ID into the durable slot index.
            index_info.extend_from_slice(item.as_bytes());
            index_info.push(0);
        } else {
            // A recycled slot can contain arbitrary leftovers. Do not follow
            // redirected parents or preserve an inode with other writers.
            let Ok(Some(file)) = real_child_path(slot, &target, true) else {
                continue;
            };
            if identity(&file).is_none() {
                continue;
            }
        }
        paths.extend_from_slice(name.as_bytes());
        paths.push(0);
    }
    if !index_info.is_empty() {
        workspace::git_bytes(
            slot,
            &["update-index", "-z", "--index-info"],
            None,
            Some(&index_info),
        )?;
    }
    if !paths.is_empty() {
        // --refresh updates stat information only for clean tracked leaves.
        // A mismatch stays dirty for checkout -f to restore from Git. Treat
        // names such as :(glob)* and [0] literally, not as pathspecs.
        workspace::git_bytes(
            slot,
            &[
                "--literal-pathspecs",
                "add",
                "--refresh",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            None,
            Some(&paths),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn old_time(file: &Path) -> SystemTime {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(time)
            .unwrap();
        fs::metadata(file).unwrap().modified().unwrap()
    }

    #[test]
    fn oversized_or_truncated_hints_are_disposable() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(HINTS);
        fs::write(&path, b"{\"file\":\"blob\"}").unwrap();
        assert_eq!(read_hints(&path).unwrap()["file"], "blob");
        fs::write(&path, b"{\"file\":").unwrap();
        assert!(read_hints(&path).is_none());
        let mut bytes = vec![b' '; MAX_HINT_BYTES as usize + 1];
        bytes[..2].copy_from_slice(b"{}");
        fs::write(&path, bytes).unwrap();
        assert!(read_hints(&path).is_none());
    }

    #[test]
    fn cold_index_reuses_exact_clones_and_replaces_corrupt_seeds() {
        for format in ["sha1", "sha256"] {
            check_cold_index(format);
        }
    }

    fn check_cold_index(format: &str) {
        // Exercise the real Git transition even on CI volumes without reflinks.
        let temp = tempfile::tempdir().unwrap();
        let slot = temp.path().join("slot");
        let seeds = temp.path().join("seeds");
        fs::create_dir_all(slot.join("models")).unwrap();
        fs::create_dir(&seeds).unwrap();
        let init = workspace::git(&slot, &["init", "-q", &format!("--object-format={format}")]);
        if format == "sha256" && init.is_err() {
            return;
        }
        init.unwrap();
        let mut hints = BTreeMap::new();
        for (name, contents) in [("models/a [1] shard", "good"), ("b", "next")] {
            let file = slot.join(name);
            fs::write(&file, contents).unwrap();
            let blob = git2::Oid::hash_file(git2::ObjectType::Blob, &file)
                .unwrap()
                .to_string();
            fs::write(
                seeds.join(&blob),
                if name == "b" { "oops" } else { contents },
            )
            .unwrap();
            hints.insert(name.to_string(), blob);
        }
        fs::write(slot.join("ordinary"), "other").unwrap();
        workspace::git(&slot, &["add", "-A"]).unwrap();
        workspace::git(&slot, &["commit", "-qm", "base"]).unwrap();
        let head = workspace::git(&slot, &["rev-parse", "HEAD"]).unwrap();
        workspace::git(&slot, &["symbolic-ref", "HEAD", "refs/heads/unborn"]).unwrap();
        workspace::git(&slot, &["read-tree", "--empty"]).unwrap();
        for name in ["models/a [1] shard", "b", "ordinary"] {
            fs::remove_file(slot.join(name)).unwrap();
        }
        let cloned = std::cell::Cell::new(None);
        prime(&slot, &head, true, &seeds, &hints, |from, to| {
            fs::copy(from, to).unwrap();
            if to.ends_with("a [1] shard") {
                cloned.set(Some(old_time(to)));
            }
            Ok(true)
        })
        .unwrap();
        // Even an interruption *before* checkout must leave no missing
        // objects in the index, including for the equal-length corrupt seed.
        workspace::git(&slot, &["fsck", "--no-dangling"]).unwrap();
        workspace::git(&slot, &["checkout", "-q", "-f", "-B", "pi-n-node", &head]).unwrap();
        assert_eq!(
            fs::metadata(slot.join("models/a [1] shard"))
                .unwrap()
                .modified()
                .unwrap(),
            cloned.get().unwrap()
        );
        assert_eq!(fs::read(slot.join("b")).unwrap(), b"next");
        assert_eq!(fs::read(slot.join("ordinary")).unwrap(), b"other");
        assert!(workspace::git(&slot, &["status", "--porcelain"])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn rejected_seeds_do_not_copy_wrong_lengths_or_strand_empty_directories() {
        let temp = tempfile::tempdir().unwrap();
        let slot = temp.path().join("slot");
        let seeds = temp.path().join("seeds");
        fs::create_dir_all(slot.join("existing/models/parts")).unwrap();
        fs::create_dir(&seeds).unwrap();
        workspace::git(&slot, &["init", "-q"]).unwrap();
        let mut hints = BTreeMap::new();
        for (name, body) in [("small.bin", "one"), ("existing/models/parts/b", "two")] {
            fs::write(slot.join(name), body).unwrap();
            let id = git2::Oid::hash_object(git2::ObjectType::Blob, body.as_bytes())
                .unwrap()
                .to_string();
            fs::write(
                seeds.join(&id),
                if body == "one" { "wrong size" } else { body },
            )
            .unwrap();
            hints.insert(name.to_string(), id);
        }
        workspace::git(&slot, &["add", "-A"]).unwrap();
        workspace::git(&slot, &["commit", "-qm", "inputs"]).unwrap();
        fs::remove_file(slot.join("small.bin")).unwrap();
        fs::remove_dir_all(slot.join("existing/models")).unwrap();
        let mut attempts = 0;
        prime(&slot, "HEAD", true, &seeds, &hints, |_, target| {
            assert!(target.ends_with("parts/b"));
            attempts += 1;
            Ok(false)
        })
        .unwrap();
        assert_eq!(attempts, 1);
        assert!(slot.join("existing").is_dir());
        assert!(!slot.join("existing/models").exists());
    }

    #[test]
    fn hot_index_skips_external_aliases_and_unrecorded_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let slot = root.join("slot");
        fs::create_dir_all(slot.join("models")).unwrap();
        workspace::git(&slot, &["init", "-q"]).unwrap();
        let mut hints = BTreeMap::new();
        for name in ["weights", "models/shard", "ordinary"] {
            fs::write(slot.join(name), "data").unwrap();
            let oid = git2::Oid::hash_object(git2::ObjectType::Blob, b"data").unwrap();
            hints.insert(name.to_string(), oid.to_string());
        }
        workspace::git(&slot, &["add", "-A"]).unwrap();
        workspace::git(&slot, &["commit", "-qm", "base"]).unwrap();
        workspace::git(&slot, &["read-tree", "--empty"]).unwrap();
        workspace::git(&slot, &["read-tree", "HEAD"]).unwrap();
        fs::hard_link(slot.join("weights"), root.join("external")).unwrap();
        fs::rename(slot.join("models"), root.join("outside")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("outside"), slot.join("models")).unwrap();
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_dir(root.join("outside"), slot.join("models"));
        fs::write(slot.join("notes"), "data").unwrap();
        hints.insert("notes".into(), hints["ordinary"].clone());
        prime(&slot, "HEAD", false, root, &hints, |_, _| {
            panic!("hot slot must not copy")
        })
        .unwrap();
        let stat = |name| workspace::git(&slot, &["ls-files", "--debug", "--", name]).unwrap();
        assert!(stat("ordinary").contains("size: 4"));
        assert!(stat("weights").contains("size: 0"));
        assert!(stat("models/shard").contains("size: 0"));
        assert!(stat("notes").is_empty());
    }

    #[test]
    fn recycling_never_stages_dirty_bytes_or_a_file_directory_transition() {
        let temp = tempfile::tempdir().unwrap();
        let slot = temp.path();
        workspace::git(slot, &["init", "-q"]).unwrap();
        fs::write(slot.join("models"), "old").unwrap();
        fs::write(slot.join("dirty"), "good").unwrap();
        workspace::git(slot, &["add", "-A"]).unwrap();
        workspace::git(slot, &["commit", "-qm", "file"]).unwrap();
        let first = workspace::git(slot, &["rev-parse", "HEAD"]).unwrap();
        fs::remove_file(slot.join("models")).unwrap();
        fs::create_dir(slot.join("models")).unwrap();
        fs::write(slot.join("models/weights"), "good").unwrap();
        workspace::git(slot, &["add", "-A"]).unwrap();
        workspace::git(slot, &["commit", "-qm", "directory"]).unwrap();
        // The previous slot's index and current filesystem disagree about
        // the type of models. A forced checkout handles that transition.
        workspace::git(slot, &["read-tree", &first]).unwrap();
        fs::write(slot.join("dirty"), "oops").unwrap();
        let blob = git2::Oid::hash_object(git2::ObjectType::Blob, b"good")
            .unwrap()
            .to_string();
        let hints = BTreeMap::from([
            ("dirty".into(), blob.clone()),
            ("models/weights".into(), blob),
        ]);
        let index = workspace::git(slot, &["ls-files", "--stage"]).unwrap();
        prime(slot, "HEAD", false, slot, &hints, |_, _| unreachable!()).unwrap();
        assert_eq!(
            workspace::git(slot, &["ls-files", "--stage"]).unwrap(),
            index
        );
        workspace::git(slot, &["fsck", "--no-dangling"]).unwrap();
        workspace::git(slot, &["checkout", "-q", "-f", "-B", "pi-n-node", "HEAD"]).unwrap();
        assert_eq!(fs::read(slot.join("dirty")).unwrap(), b"good");
        assert_eq!(fs::read(slot.join("models/weights")).unwrap(), b"good");
    }

    #[test]
    fn model_weights_survive_source_drift_slot_reuse_and_parent_forks() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let run = temp
            .path()
            .join(".pi-n-worktrees")
            .join(uuid::Uuid::new_v4().to_string());
        let slot = run.join("first");
        let sibling = run.join("sibling");
        let name = "models/large weights.bin";
        let size = MIN_BYTES as usize + 13;
        fs::create_dir_all(source.join("models")).unwrap();
        fs::write(source.join(".gitignore"), "models/\n").unwrap();
        fs::write(source.join(name), vec![1; size]).unwrap();
        fs::write(source.join("small"), "original").unwrap();
        let base = workspace::snapshot_repository(&source).unwrap();
        let record = record_path(&source, &base).unwrap();
        let files: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(record.join(HINTS)).unwrap()).unwrap();
        assert_eq!(files.len(), 1);
        let seed = record.join(SEEDS).join(&files[name]);
        fs::write(source.join(name), vec![2; size]).unwrap();
        workspace::prepare(&source, &slot, &base, &[]).unwrap();
        assert_eq!(fs::read(slot.join(name)).unwrap(), vec![1; size]);
        let before = old_time(&slot.join(name));
        fs::write(slot.join("small"), "temporary").unwrap();
        workspace::prepare(&source, &slot, &base, &[]).unwrap();
        assert_eq!(
            fs::metadata(slot.join(name)).unwrap().modified().unwrap(),
            before
        );
        assert_eq!(fs::read(slot.join("small")).unwrap(), b"original");
        fs::write(slot.join(name), vec![3; size]).unwrap();
        let parent = workspace::snapshot_node(&slot, &source, "parent").unwrap();
        assert_ne!(parent, base);
        assert!(record_path(&source, &parent).unwrap().join(HINTS).is_file());
        workspace::prepare(&source, &sibling, &base, &[parent]).unwrap();
        assert_eq!(fs::read(sibling.join(name)).unwrap(), vec![3; size]);
        fs::write(sibling.join(name), "private").unwrap();
        assert_eq!(fs::read(slot.join(name)).unwrap(), vec![3; size]);
        assert_eq!(fs::read(source.join(name)).unwrap(), vec![2; size]);
        if seed.exists() {
            assert_eq!(fs::read(seed).unwrap(), vec![1; size]);
        }
        fs::write(record.join(HINTS), b"invalid").unwrap();
        workspace::prepare(&source, &run.join("fallback"), &base, &[]).unwrap();
        assert_eq!(
            fs::read(run.join("fallback").join(name)).unwrap(),
            vec![1; size]
        );
    }
}
