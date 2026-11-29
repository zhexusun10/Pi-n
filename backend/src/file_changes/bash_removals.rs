//! Bounded pre-tool inventory for the literal scopes of a single `rm` call.
use super::{
    bash_candidates, file_diff, resolve_bash_path, resolve_bash_workspace_path,
    MAX_OPERATION_SNAPSHOT_PATHS,
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const MAX_DIRECTORY_ENTRIES: usize = 256;

#[derive(Default)]
pub(super) struct RemovalPaths {
    pub files: BTreeSet<String>,
    pub covered_dirs: Vec<String>,
    visited: usize,
}

/// Bash can still have custom expansion options and functions. These paths
/// supplement the named samples without upgrading the call's coverage.
pub(super) fn discover(root: &Path, command: &str, root_text: &str) -> RemovalPaths {
    let mut paths = RemovalPaths::default();
    let (stages, _) = bash_candidates::scan_line(command);
    let [stage] = stages.as_slice() else {
        return paths;
    };
    let Some((program, args)) = stage.words.split_first() else {
        return paths;
    };
    if program != "rm" {
        return paths;
    }
    let recursive = args.iter().take_while(|arg| *arg != "--").any(|arg| {
        arg == "--recursive"
            || arg
                .strip_prefix('-')
                .is_some_and(|flags| !flags.starts_with('-') && flags.contains(['r', 'R']))
    });
    let relative = |path| resolve_bash_path(path, Some(root), root_text, root_text);
    for (index, operand) in bash_candidates::indexed_operands(args) {
        if paths.at_limit() {
            break;
        }
        if stage.plain_globs.binary_search(&(index + 1)).is_ok() {
            let (parent, pattern) = operand
                .rfind('/')
                .map_or((".", operand), |slash| operand.split_at(slash + 1));
            let Some((prefix, suffix)) = pattern.split_once('*') else {
                continue;
            };
            if prefix.starts_with('-')
                || suffix.contains('*')
                || pattern.contains(['?', '[', ']', '{', '}', '~'])
            {
                continue;
            }
            let parent = if matches!(parent, "." | "./") {
                PathBuf::new()
            } else if let Some(parent) = resolve_bash_workspace_path(parent, Some(root), root_text, root_text) {
                PathBuf::from(parent)
            } else {
                continue;
            };
            paths.walk(root, parent, false, Some((prefix, suffix)));
        } else if recursive {
            if let Some(path) = relative(operand) {
                if paths.walk(root, PathBuf::from(&path), true, None) {
                    paths.covered_dirs.push(path);
                }
            }
        }
    }
    paths
}

impl RemovalPaths {
    fn at_limit(&self) -> bool {
        self.visited >= MAX_DIRECTORY_ENTRIES || self.files.len() >= MAX_OPERATION_SNAPSHOT_PATHS
    }

    fn walk(
        &mut self,
        root: &Path,
        base: PathBuf,
        recursive: bool,
        pattern: Option<(&str, &str)>,
    ) -> bool {
        let mut pending = vec![base];
        let mut complete = true;
        while let Some(dir) = pending.pop() {
            let absolute = if dir.as_os_str().is_empty() {
                root.to_path_buf()
            } else if let Ok(Some(path)) =
                crate::path_safety::real_child_path(root, &root.join(&dir), false)
            {
                path
            } else {
                complete = false;
                continue;
            };
            let Ok(entries) = fs::read_dir(absolute) else {
                complete = false;
                continue;
            };
            for entry in entries {
                if self.at_limit() {
                    return false;
                }
                self.visited += 1;
                let Ok(entry) = entry else {
                    complete = false;
                    continue;
                };
                let name = entry.file_name();
                if crate::path_identity::is_runtime_metadata_name(&name) {
                    continue;
                }
                let Some(text) = name.to_str() else {
                    complete = false;
                    continue;
                };
                if text.eq_ignore_ascii_case(".DS_Store") || text.starts_with("._") {
                    continue;
                }
                if let Some((prefix, suffix)) = pattern {
                    if text.starts_with('.') && !prefix.starts_with('.') {
                        continue;
                    }
                    let matches = text
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.ends_with(suffix));
                    if !matches {
                        continue;
                    }
                }
                let child = dir.join(&name);
                match entry.metadata() {
                    Ok(meta) if crate::workspace_symlinks::is_link(&meta) => complete = false,
                    Ok(meta) if meta.is_dir() && recursive => pending.push(child),
                    Ok(meta) if meta.is_file() => {
                        if let Ok(path) = file_diff::validate_relative_diff_path(
                            child.to_str().unwrap_or_default(),
                        ) {
                            self.files.insert(path);
                        } else {
                            complete = false;
                        }
                    }
                    _ => complete = false,
                }
            }
        }
        complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_inventory_stays_within_real_directories_and_honors_hidden_globs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let outside = temp.path().join("outside");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("external.log"), "outside").unwrap();
        fs::write(root.join("sub/visible.log"), "inside").unwrap();
        fs::write(root.join("sub/.hidden.log"), "hidden").unwrap();
        let link = root.join("sub/linked");
        crate::path_safety::directory_link(&outside, &link);
        let root_text = root.to_str().unwrap();
        let glob = discover(&root, "rm -- sub/*", root_text);
        let recursive = discover(&root, "rm -r sub", root_text);
        crate::path_safety::remove_directory_link(&link);
        assert_eq!(glob.files, BTreeSet::from(["sub/visible.log".to_owned()]));
        assert_eq!(
            recursive.files,
            BTreeSet::from(["sub/.hidden.log".to_owned(), "sub/visible.log".to_owned(),])
        );
        assert!(recursive.covered_dirs.is_empty());
    }
}
