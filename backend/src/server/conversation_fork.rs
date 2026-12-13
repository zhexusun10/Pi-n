//! Import an immutable Pi checkpoint as a new idle Direct conversation. The
//! source graph, workers, worktrees and file-change evidence stay with its Run.
use super::*;
use crate::session_branch::conversation::{parse_prefix, Checkpoint};
use crate::store::truncate_summary_title;

#[cfg(test)]
mod tests;

pub(super) fn create(
    service: &Arc<Service>,
    run: String,
    checkpoint: Option<Checkpoint>,
) -> ApiResult<Snapshot> {
    let construction = construction_gate(service)?;
    let _construction = construction
        .try_read()
        .map_err(|_| ApiError::conflict("Workspace is busy"))?;
    let runtime = service.runtime.lock()?;
    if runtime.state.run_id != run || run.is_empty() {
        return Err(ApiError::run_not_found());
    }
    import(&runtime, checkpoint.as_ref()).map_err(ApiError::conflict)
}

fn import(runtime: &Runtime, checkpoint: Option<&Checkpoint>) -> Result<Snapshot, String> {
    let state = &runtime.state;
    let root = &runtime.root;
    let mut config = state
        .effective_config()
        .ok_or("Missing conversation configuration")?;
    let gate = runtime.app.binding_gate(&config.repository)?;
    let _binding = gate
        .try_read()
        .map_err(|_| "Project removal in progress; retry the operation")?;
    let cwd = crate::runtime::resolve_repository(root, &config)?;
    config.environment = None;
    let mut goal = state.graph.original_goal.clone();
    let source = if let Some(id) = checkpoint.and_then(|point| point.execution_id.as_deref()) {
        let (bucket, attempts) = if state.mergers.iter().any(|e| e.id == id) {
            ("mergers", &state.mergers)
        } else {
            ("sessions", &state.executions)
        };
        let selected = attempts
            .iter()
            .find(|e| e.id == id)
            .ok_or("Unknown conversation checkpoint")?;
        let origin = attempts
            .iter()
            .find(|e| e.session_id == selected.session_id && e.node == selected.node)
            .ok_or("Missing Pi session origin")?;
        if !runtime.is_serial() {
            if let Some(node) = state.graph.nodes.iter().find(|n| n.id == selected.node) {
                goal.clone_from(&node.task);
            }
        }
        session_export::session_file(root, bucket, &origin.id, &origin.session_id)?
    } else {
        session_export::main_session_file(root, state)?
    };
    let (source, session) = source.ok_or("There is no completed reply to branch from yet")?;
    let access = crate::process_control::session_access(&session)?;
    let _session = access
        .try_lock()
        .map_err(|_| "Pi session is busy; try again after setup finishes")?;
    let mut ancestors = &[][..];
    let mut title = state.graph.original_goal.as_str();
    for event in &state.events {
        match &event.kind {
            EventKind::ConversationBranched {
                lineage,
                base_title,
                ..
            } => {
                ancestors = lineage;
                title = base_title;
            }
            EventKind::ConversationRenamed { title: renamed } => title = renamed,
            _ => {}
        }
    }
    let raw = fs::read_to_string(&source).map_err(|e| e.to_string())?;
    drop(_session);
    let mut prefix = parse_prefix(
        &raw,
        &source,
        &session,
        &state.run_id,
        checkpoint,
        ancestors,
    )?;
    let mut fork = Snapshot {
        run_id: Uuid::new_v4().to_string(),
        ..Snapshot::default()
    };
    let id = Uuid::new_v4().to_string();
    let session_id = Uuid::new_v4().to_string();
    let execution = Execution {
        id: id.clone(),
        node: "task".into(),
        session_id: session_id.clone(),
        revision: 1,
        attempt: 1,
        worktree: cwd.to_string_lossy().into_owned(),
        workspace_lineage: vec![],
        before: String::new(),
        after: None,
        input: None,
        result: None,
        status: "running".into(),
        output: String::new(),
        output_bytes: 0,
        started_at: now(),
        completed_at: None,
        metrics: None,
        pid: None,
    };
    let sessions = root.join("sessions");
    fs::create_dir_all(&sessions).map_err(|e| e.to_string())?;
    let directory = crate::path_safety::real_child_path(root, &sessions, false)?
        .ok_or("Missing sessions directory")?
        .join(&id);
    fs::create_dir(&directory).map_err(|e| e.to_string())?;
    let attachments = root
        .join(crate::attachment_inputs::BUCKET)
        .join(&fork.run_id);
    let result = (|| {
        let rebind = |text: &mut String| {
            crate::attachment_inputs::fork_mentions(root, &state.run_id, &fork.run_id, text)
        };
        rebind(&mut goal)?;
        let graph = Graph {
            original_goal: goal.clone(),
            nodes: vec![Node {
                id: "task".into(),
                task: goal,
            }],
            edges: vec![],
        };
        let history = prefix.save(
            &directory.join(format!("pi_n_{session_id}.jsonl")),
            &source,
            &cwd,
            &fork.run_id,
            &session_id,
            rebind,
        )?;
        let bytes = history.output.len();
        let writer = runtime.app.writer()?;
        crate::attachment_inputs::adopt_for_run(
            root,
            &writer,
            &fork.run_id,
            &[&graph.original_goal],
        )?;
        let events = vec![
            EventKind::Created {
                graph,
                config,
                planning_id: None,
                planning: None,
            },
            EventKind::WorkspaceIsolationSelected { isolated: false },
            EventKind::Routed {
                plan_type: "serial".into(),
                images: history.images,
            },
            EventKind::Approved {
                base: String::new(),
            },
            EventKind::Started {
                execution,
                message_sequences: Some(vec![]),
                fresh_restart: false,
            },
            EventKind::Output {
                execution_id: id.clone(),
                text: history.output,
            },
            EventKind::Finished {
                execution_id: id.clone(),
                head: String::new(),
                output: String::new(),
                output_bytes: bytes,
                metrics: None,
            },
            EventKind::Settled,
            EventKind::ConversationBranched {
                execution_id: id,
                lineage: prefix.lineage,
                opening_timestamp: history.opening_timestamp,
                base_title: truncate_summary_title(title.trim()),
            },
        ];
        for event in &events {
            crate::cleanup::remember_event_with_plan_type(
                root,
                &writer,
                &fork,
                event,
                Some("serial"),
            )?;
        }
        // One atomic import, not a live dispatch: do not replay tool side effects,
        // baseline captures, notifications or Ambient Hook delivery for old turns.
        writer.commit_events(&mut fork, events, |_| {})?;
        Ok(fork)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(directory);
        if let Ok(Some(path)) = crate::path_safety::real_child_path(root, &attachments, false) {
            let _ = fs::remove_dir_all(path);
        }
    }
    result
}
