//! On-demand file sizes for Settings. No paths come from the browser.
use crate::{
    api_contract::StorageUsage, native_runtime_storage, workspace, workspace_metadata,
    workspace_symlinks,
};
use std::{
    collections::HashSet,
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

pub(super) fn measure(data: &Path) -> StorageUsage {
    totals(
        data,
        &workspace::workspaces_parent(data).join(".pi-n-worktrees"),
        &workspace::native_runtime_parent(),
    )
}

fn totals(data: &Path, workspaces: &Path, engines: &Path) -> StorageUsage {
    let mut scan = Scan {
        seen: HashSet::new(),
        partial: false,
        deadline: Instant::now() + Duration::from_secs(45),
    };
    StorageUsage {
        data_bytes: scan.tree(data, |_| Ok(true)),
        workspace_bytes: scan.tree(workspaces, |_| Ok(true)),
        // The configured parent may also contain unrelated directories.
        engine_bytes: scan.tree(engines, native_runtime_storage::is_runtime_cache_entry),
        partial: scan.partial,
    }
}

struct Scan {
    seen: HashSet<u128>,
    partial: bool,
    deadline: Instant,
}

impl Scan {
    fn read<T>(&mut self, result: io::Result<T>) -> Option<T> {
        result
            .inspect_err(|error| {
                // Caches may not exist yet, and cleanup can remove entries mid-scan.
                self.partial |= error.kind() != io::ErrorKind::NotFound;
            })
            .ok()
    }

    // Roots can overlap. Remember directories and hard links, not every file.
    fn first_visit(&mut self, path: &Path, meta: &fs::Metadata) -> bool {
        match workspace_metadata::file_identity(path, meta) {
            Ok((id, links)) => (meta.is_file() && links == 1) || self.seen.insert(id),
            Err(_) => {
                self.partial = true;
                false
            }
        }
    }

    fn tree(&mut self, root: &Path, include: fn(&fs::DirEntry) -> io::Result<bool>) -> u64 {
        let mut bytes = 0u64;
        let mut stack = vec![root.to_owned()];
        while let Some(dir) = stack.pop() {
            let Some(meta) = self.read(fs::symlink_metadata(&dir)) else {
                continue;
            };
            if workspace_symlinks::is_link(&meta)
                || !meta.is_dir()
                || !self.first_visit(&dir, &meta)
            {
                continue;
            }
            let Some(entries) = self.read(fs::read_dir(&dir)) else {
                continue;
            };
            for entry in entries {
                if Instant::now() >= self.deadline {
                    self.partial = true;
                    return bytes;
                }
                let Some(entry) = self.read(entry) else {
                    continue;
                };
                let Some(meta) = self.read(entry.metadata()) else {
                    continue;
                };
                if workspace_symlinks::is_link(&meta)
                    || (dir == root && !self.read(include(&entry)).unwrap_or(false))
                {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(entry.path());
                } else if meta.is_file() && self.first_visit(&entry.path(), &meta) {
                    bytes = bytes.saturating_add(meta.len());
                }
            }
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_usage_counts_owned_files_once_without_following_links() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let workspaces = temp.path().join(".pi-n-worktrees");
        let engines = temp.path().join("engines");
        fs::create_dir_all(data.join("sessions")).unwrap();
        fs::write(data.join("sessions/chat"), b"hello").unwrap();
        let initial = totals(&data, &workspaces, &engines);
        assert_eq!(
            (
                initial.data_bytes,
                initial.workspace_bytes,
                initial.engine_bytes
            ),
            (5, 0, 0)
        );
        assert!(!initial.partial);

        fs::create_dir(&workspaces).unwrap();
        fs::write(workspaces.join("file"), b"123").unwrap();
        fs::hard_link(data.join("sessions/chat"), workspaces.join("copy")).unwrap();
        let engine = engines.join("pi-n-native-engine-one");
        fs::create_dir_all(&engine).unwrap();
        fs::write(engine.join(".pi-n-native-runtime.json"), b"{}").unwrap();
        fs::write(engine.join("main"), b"ab").unwrap();
        let unowned = engines.join("pi-n-native-engine-userdata");
        fs::create_dir(&unowned).unwrap();
        fs::write(unowned.join("unrelated"), b"external").unwrap();
        let link = data.join("link");
        crate::path_safety::directory_link(&engines, &link);
        let usage = totals(&data, &workspaces, &engines);
        crate::path_safety::remove_directory_link(&link);
        assert_eq!(
            (usage.data_bytes, usage.workspace_bytes, usage.engine_bytes),
            (5, 3, 4)
        );
        assert!(!usage.partial);
        assert_eq!(
            totals(&data, &data.join("sessions"), &engines).workspace_bytes,
            0
        );
    }
}
