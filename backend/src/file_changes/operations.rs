//! File observations taken while Pi is waiting at a tool boundary. The same
//! record supplies the summary counts and the transcript's immutable patch.
use super::{
    build_tool_change_items, file_diff, git_blob_oid_hex, materialize_operation_item,
    operation_snapshot_item, FileChangeItem, OperationFileSnapshot, MAX_OPERATION_SNAPSHOT_BYTES,
    MAX_OPERATION_SNAPSHOT_FILE_BYTES, MAX_OPERATION_SNAPSHOT_PATHS,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Read,
    path::Path,
};

pub(crate) const FIELD: &str = "piNFileEvidence";
pub(crate) const INCOMPLETE: &str = "piNFileCoverageIncomplete";
pub(super) const SOURCE: &str = "operation";
const MAX_PENDING_TOOLS: usize = 8;
const MAX_PATCH_BYTES_PER_TOOL: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    pub item: FileChangeItem,
    pub patch: Option<file_diff::ParsedFileDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<NetChange>,
}

/// The first tool ID ties a replacement to the same continuous sequence on replay.
#[derive(Serialize, Deserialize)]
pub(super) struct NetChange {
    pub first: String,
    pub item: Option<FileChangeItem>,
    pub patch: Option<file_diff::ParsedFileDiff>,
}

struct Origin {
    first: String,
    before: OperationFileSnapshot,
    last_oid: Option<String>,
}

fn bounded_patch(
    patch: file_diff::ParsedFileDiff,
    remaining: &mut usize,
) -> Option<file_diff::ParsedFileDiff> {
    let len = serde_json::to_vec(&patch).ok()?.len();
    *remaining = remaining.checked_sub(len)?;
    Some(patch)
}

/// A missing path had no usable observation. A null value means that the
/// path has no independent change, including a source paired with its move target.
pub(super) type Observations = BTreeMap<String, Option<Change>>;

type Paths = BTreeMap<String, (FileChangeItem, Option<OperationFileSnapshot>)>;
// Only changed files retain bytes until tool_execution_end. Both halves of
// each sample use the per-tool byte budget; accepting it never rereads the file.
type Sample = (FileChangeItem, OperationFileSnapshot, OperationFileSnapshot);
type SampledPaths = BTreeMap<String, Option<Sample>>;

#[derive(Default)]
struct PendingEvidence {
    paths: Paths,
    renames: Vec<(String, String)>,
    incomplete: bool,
}

#[derive(Default)]
pub(crate) struct ToolEvidence {
    pending: HashMap<String, PendingEvidence>,
    finished: HashMap<String, SampledPaths>,
    complete: std::collections::HashSet<String>,
    origins: HashMap<String, Origin>,
    origin_bytes: usize,
}

fn probe(root: &Path, path: &str, budget: &mut usize) -> Option<OperationFileSnapshot> {
    file_diff::validate_relative_diff_path(path).ok()?;
    // Reject symlinked descendants and special files before opening anything.
    let Some(target) = crate::path_safety::real_child_path(root, &root.join(path), true).ok()?
    else {
        return Some(OperationFileSnapshot {
            exists: false,
            file_len: None,
            fingerprint: None,
            bytes: Some(Vec::new()),
        });
    };
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(target).ok()?;
    let meta = file.metadata().ok()?;
    let limit = MAX_OPERATION_SNAPSHOT_FILE_BYTES.min(*budget as u64);
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    *budget -= bytes.len();
    Some(OperationFileSnapshot {
        exists: true,
        file_len: Some(bytes.len() as u64),
        fingerprint: Some(git_blob_oid_hex(&bytes)),
        bytes: Some(bytes),
    })
}

impl ToolEvidence {
    pub(crate) fn begin(&mut self, root: &Path, id: &str, tool: &str, args: &Value) {
        if self.pending.len() + self.finished.len() >= MAX_PENDING_TOOLS
            || self.pending.contains_key(id)
            || self.finished.contains_key(id)
        {
            return;
        }
        let worktree = root.to_string_lossy();
        let items = build_tool_change_items(
            tool,
            args,
            &Default::default(),
            &worktree,
            &worktree,
            "",
            "",
        );
        // Only literal single-command forms can establish complete shell coverage.
        // Arbitrary scripts and expansions can write paths absent from their arguments.
        let command = args["command"].as_str().unwrap_or_default();
        let literal = !command.bytes().any(|byte| {
            matches!(byte, b'$' | b'`' | b';' | b'|' | b'&' | b'(' | b')' | b'\n')
        });
        let simple = matches!(
            command.split_ascii_whitespace().next(),
            Some(
                "pwd"
                    | "echo"
                    | "printf"
                    | "ls"
                    | "cat"
                    | "true"
                    | "false"
                    | "rm"
                    | "unlink"
                    | "mv"
                    | "touch"
                    | "tee"
                    | "sed"
                    | "gsed"
                    | "perl"
                    | "cp"
                    | "install"
                    | "rsync"
                    | "dd"
                    | "prettier"
                    | "eslint"
                    | "stylelint"
                    | "biome"
                    | "gofmt"
                    | "rustfmt"
                    | "black"
                    | "ruff"
                    | "isort"
            )
        );
        let mut before = PendingEvidence {
            incomplete: tool == "bash" && !(literal && simple)
                || tool != "bash" && items.is_empty(),
            ..Default::default()
        };
        // Unresolved shell operands (including directories and flags) can lack a sample.
        if tool == "bash"
            && items.is_empty()
            && matches!(
                command.split_ascii_whitespace().next(),
                Some("rm" | "unlink" | "mv" | "tee" | "touch")
            )
        {
            before.incomplete = true;
        }
        let mut budget = MAX_OPERATION_SNAPSHOT_BYTES;
        for item in items {
            if item.status == "renamed" {
                if let Some(old_path) = item
                    .old_path
                    .as_ref()
                    .filter(|old| old.as_str() != item.path)
                {
                    let mut source = item.clone();
                    source.path.clone_from(old_path);
                    source.old_path = None;
                    before
                        .renames
                        .push((source.path.clone(), item.path.clone()));
                    self.capture(root, &mut before.paths, source, &mut budget);
                    self.capture(root, &mut before.paths, item, &mut budget);
                }
            } else if operation_snapshot_item(&item) {
                self.capture(root, &mut before.paths, item, &mut budget);
            }
        }
        before.incomplete |= before.paths.len() >= MAX_OPERATION_SNAPSHOT_PATHS
            || before.paths.values().any(|(_, s)| s.is_none());
        self.pending.insert(id.to_owned(), before);
    }

    fn capture(
        &mut self,
        root: &Path,
        paths: &mut Paths,
        item: FileChangeItem,
        budget: &mut usize,
    ) {
        if paths.len() >= MAX_OPERATION_SNAPSHOT_PATHS || paths.contains_key(&item.path) {
            return;
        }
        // Concurrent tool calls touching the same path are ambiguous. Keep
        // those paths eligible for the legacy baseline check.
        let mut overlaps = false;
        for pending in self.pending.values_mut() {
            if let Some((_, snapshot)) = pending.paths.get_mut(&item.path) {
                *snapshot = None;
                overlaps = true;
            }
        }
        let snapshot = if overlaps {
            None
        } else {
            probe(root, &item.path, budget)
        };
        paths.insert(item.path.clone(), (item, snapshot));
    }

    pub(crate) fn finish(&mut self, root: &Path, id: &str) {
        let Some(before) = self.pending.remove(id) else {
            return;
        };
        let mut result = SampledPaths::new();
        let mut budget = MAX_OPERATION_SNAPSHOT_BYTES;
        let expected = before.paths.len();
        let mut samples: BTreeMap<_, _> = before
            .paths
            .into_iter()
            .filter_map(|(path, (item, before))| {
                let before = before?;
                let after = probe(root, &path, &mut budget)?;
                Some((path, (item, before, after)))
            })
            .collect();
        // Keep a move on the legacy path when either endpoint lacks a sample.
        // Removing one endpoint can invalidate another move in the same chain.
        loop {
            let before_count = samples.len();
            for (source, target) in &before.renames {
                if !samples.contains_key(source) || !samples.contains_key(target) {
                    samples.remove(source);
                    samples.remove(target);
                }
            }
            if samples.len() == before_count {
                break;
            }
        }
        if !before.incomplete && samples.len() == expected {
            self.complete.insert(id.to_owned());
        }
        let mut rename_sources = BTreeMap::new();
        for (source, target) in before.renames {
            let (Some((_, source_before, source_after)), Some((_, target_before, target_after))) =
                (samples.get(&source), samples.get(&target))
            else {
                continue;
            };
            if !source_before.exists
                || source_after.exists
                || target_before.exists
                || !target_after.exists
            {
                continue;
            }
            let (_, source_before, _) = samples.remove(&source).expect("sampled move source");
            samples.get_mut(&target).expect("sampled move target").1 = source_before;
            result.insert(source.clone(), None);
            rename_sources.insert(target, source);
        }
        for (path, (mut item, before, after)) in samples {
            item.old_path = rename_sources.remove(&path);
            let changed = item.old_path.is_some()
                || before.exists != after.exists
                || before.bytes != after.bytes;
            result.insert(path, changed.then_some((item, before, after)));
        }
        if !result.is_empty() {
            self.finished.insert(id.to_owned(), result);
        }
    }

    pub(crate) fn take(&mut self, id: &str) -> Option<Value> {
        self.pending.remove(id);
        let mut result = Observations::new();
        let mut patch_budget = MAX_PATCH_BYTES_PER_TOOL;
        // Advance origins only for accepted results. A failed write (or a
        // timed-out finish) must not bridge two otherwise unrelated patches.
        for (path, sample) in self.finished.remove(id)? {
            let observation = sample.and_then(|(mut item, before, after)| {
                let (old, new) = (before.bytes.as_deref()?, after.bytes.as_deref()?);
                let old_path = item.old_path.take();
                let (counts, mut rendered) = file_diff::operation_preview(old, new);
                let mut item = materialize_operation_item(item, &before, &after, Some(counts));
                item.source = Some(SOURCE.into());
                if let Some(old_path) = old_path {
                    item.status = "renamed".into();
                    rendered.old_path = Some(old_path.clone());
                    item.old_path = Some(old_path);
                }
                // Reserve space for the panel's net preview before retaining a second tool patch.
                let net = if item.old_path.is_none() {
                    self.net_change(id, &item, &before, &after, &mut patch_budget)
                } else {
                    self.forget_origin(&path);
                    if let Some(old) = &item.old_path {
                        self.forget_origin(old);
                    }
                    None
                };
                let patch = bounded_patch(rendered, &mut patch_budget);
                Some(Change { item, patch, net })
            });
            result.insert(path, observation);
        }
        serde_json::to_value(result).ok()
    }

    fn forget_origin(&mut self, path: &str) {
        if let Some(origin) = self.origins.remove(path) {
            self.origin_bytes -= origin.before.file_len.unwrap_or(0) as usize;
        }
    }

    fn net_change(
        &mut self,
        id: &str,
        item: &FileChangeItem,
        before: &OperationFileSnapshot,
        after: &OperationFileSnapshot,
        budget: &mut usize,
    ) -> Option<NetChange> {
        if let Some(origin) = self.origins.get_mut(&item.path) {
            if origin.last_oid == before.fingerprint && origin.first != id {
                origin.last_oid.clone_from(&after.fingerprint);
                let first = origin.first.clone();
                if origin.before.fingerprint == after.fingerprint {
                    return Some(NetChange {
                        first,
                        item: None,
                        patch: None,
                    });
                }
                let (counts, patch) = file_diff::operation_preview(
                    origin.before.bytes.as_deref()?,
                    after.bytes.as_deref()?,
                );
                let item =
                    materialize_operation_item(item.clone(), &origin.before, after, Some(counts));
                return Some(NetChange {
                    first,
                    item: Some(item),
                    patch: bounded_patch(patch, budget),
                });
            }
            // An intervening writer broke continuity. Its bytes cannot be attributed here.
            self.forget_origin(&item.path);
        }
        let bytes = before.file_len.unwrap_or(0) as usize;
        if self.origins.len() < MAX_OPERATION_SNAPSHOT_PATHS
            && self.origin_bytes + bytes <= MAX_OPERATION_SNAPSHOT_BYTES
        {
            self.origin_bytes += bytes;
            self.origins.insert(
                item.path.clone(),
                Origin {
                    first: id.to_owned(),
                    before: before.clone(),
                    last_oid: after.fingerprint.clone(),
                },
            );
        }
        None
    }

    pub(crate) fn take_complete(&mut self, id: &str) -> bool {
        self.complete.remove(id)
    }

    pub(crate) fn discard(&mut self, id: &str) {
        self.complete.remove(id);
        self.pending.remove(id);
        self.finished.remove(id);
    }
}

pub(super) fn read(event: &Value) -> Observations {
    event
        .get(FIELD)
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub(super) fn read_path(event: &Value, path: &str) -> Option<Option<Change>> {
    serde_json::from_value(event.get(FIELD)?.get(path)?.clone()).ok()
}

pub(super) fn attach_owners(
    mut row: FileChangeItem,
    node: &str,
    execution_id: &str,
) -> FileChangeItem {
    row.nodes = (!node.is_empty())
        .then(|| node.to_owned())
        .into_iter()
        .collect();
    row.execution_ids = (!execution_id.is_empty())
        .then(|| execution_id.to_owned())
        .into_iter()
        .collect();
    row
}
