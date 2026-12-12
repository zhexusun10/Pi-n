//! The writer can be a different Run from both the draft binding and the wake target.
//! Resolve only registered IDs in the original project, never paths supplied by a message.
use super::*;
use crate::{native::host_path, path_safety::real_child_path, workspace_symlinks::is_link};

pub(super) fn include_authors(
    reader: &crate::store::Store,
    db: &Connection,
    root: &Path,
    project: &str,
    runs: &mut std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    let mut registered = db
        .prepare("SELECT 1 FROM hooks JOIN file_hooks USING(id) WHERE project=?1 AND id=?2")
        .map_err(|e| e.to_string())?;
    for (run, repo, prompt) in reader.hook_author_inputs()? {
        if runs.contains_key(&run) {
            continue;
        }
        // The request may itself quote a different Hook. Only inspect the
        // generated guide, including older slash drafts with no summary.
        let guide = prompt
            .rsplit_once("\n\n---\n\n")
            .map_or(prompt.as_str(), |(_, tail)| tail);
        if !guide.contains("PI_N_LOCAL_DATA") {
            continue;
        }
        let Some(path) = guide.lines().find_map(|line| {
            line.strip_prefix("hook.json：")
                .or_else(|| line.strip_prefix("hook.json: "))
        }) else {
            continue;
        };
        let path = Path::new(path.trim());
        let Some(id) = path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
        else {
            continue;
        };
        if !registered
            .exists(params![project, id])
            .map_err(|e| e.to_string())?
            || path != host_path(&hook_directory(root, project, id)?.join("hook.json"))
            || crate::path_identity::path_key(Path::new(&repo)) != project
        {
            continue;
        }
        runs.insert(run, "Ambient Hook".into());
    }
    Ok(())
}

pub(in crate::server) fn list(body: &Value, service: &Arc<Service>) -> Result<Value, String> {
    let repository: String = argument(body, "repository")?;
    let ids: Vec<String> = argument(body, "hookIds")?;
    let root = service_data_root(service)?;
    if !root.join("ambient-hooks.sqlite").exists() {
        return Ok(json!([]));
    }
    let db = open_database(&root, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let project = crate::path_identity::path_key(Path::new(&repository));
    let mut registered = db
        .prepare("SELECT 1 FROM hooks JOIN file_hooks USING(id) WHERE project=?1 AND id=?2")
        .map_err(|e| e.to_string())?;
    let mut groups = Vec::new();
    // Bound work even if a script installs dependencies or creates a large directory tree.
    const MAX_HOOKS: usize = 32;
    let mut remaining = 512;
    for id in ids.iter().take(MAX_HOOKS) {
        if !registered
            .exists(params![project, id])
            .map_err(|e| e.to_string())?
        {
            continue;
        }
        let dir = hook_directory(&root, &project, id)?;
        let mut files = Vec::new();
        let manifest = dir.join("hook.json");
        if real_child_path(&root, &manifest, true)?.is_some() {
            files.push(host_path(&manifest));
        }
        let scripts = dir.join("scripts");
        let mut truncated = false;
        if real_child_path(&root, &scripts, false)?.is_some() {
            let start = files.len();
            truncated = collect_scripts(scripts, &mut files, &mut remaining)?;
            files[start..].sort();
        }
        groups.push(json!({"directory":host_path(&dir), "files":files, "truncated":truncated}));
    }
    if ids.len() > MAX_HOOKS {
        if let Some(last) = groups.last_mut() {
            last["truncated"] = json!(true);
        }
    }
    Ok(Value::Array(groups))
}

fn collect_scripts(
    dir: PathBuf,
    files: &mut Vec<PathBuf>,
    remaining: &mut usize,
) -> Result<bool, String> {
    let mut stack = vec![dir];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            if *remaining == 0 {
                return Ok(true);
            }
            *remaining -= 1;
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.starts_with('.')
                || matches!(
                    name,
                    "__pycache__" | "node_modules" | "connection.json" | STATUS_FILE
                )
            {
                continue;
            }
            // DirEntry::metadata does not follow links. Exclude Windows junctions too.
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if is_link(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                stack.push(entry.path());
            } else if metadata.is_file() {
                files.push(host_path(&entry.path()));
            }
        }
    }
    Ok(false)
}
