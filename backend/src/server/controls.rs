//! Node and Planner controls, steer delivery and conversation edits.
use super::*;

/// The identity marker lives in Pi's session and event stream, not its model
/// context. An extension that removes it makes delivery unknown, never guessed
/// from text (which may be repeated or transformed).
pub(super) fn planner_steer_marker(request_id: &str) -> String {
    format!("\n\n<pi-n-steer-id>{request_id}</pi-n-steer-id>")
}

pub(super) fn planner_steer_status(state: &Snapshot, planning_id: &str, request_id: &str) -> Option<String> {
    let mut status = None;
    for event in &state.events {
        match &event.kind {
            EventKind::PlannerSteerSubmitted {
                planning_id: plan,
                request_id: id,
                ..
            } if plan == planning_id && id == request_id => status = Some("submitted".to_string()),
            EventKind::PlannerSteerStatus {
                planning_id: plan,
                request_id: id,
                status: next,
                ..
            } if plan == planning_id && id == request_id && status.is_some() => {
                status = Some(next.clone())
            }
            _ => {}
        }
    }
    status
}

pub(super) fn expire_planner_steer_confirmation(
    service: &Arc<Service>,
    owner: &str,
    planning_id: &str,
    request_id: &str,
) {
    let Ok(mut runtime) = service.runtime.lock() else {
        return;
    };
    if runtime.state.run_id != owner
        || planner_steer_status(&runtime.state, planning_id, request_id).as_deref()
            != Some("submitted")
    {
        return;
    }
    if let Err(error) = runtime.emit(EventKind::PlannerSteerStatus {
        planning_id: planning_id.into(),
        request_id: request_id.into(),
        status: "unknown".into(),
        error: None,
    }) {
        eprintln!("[Pi^n] Cannot record Planner steer confirmation timeout: {error}");
    }
}

/// Translate Pi's asynchronous RPC response and exact marked user turn into
/// durable evidence. Repeated text and extension input transformations never
/// manufacture a consumption acknowledgement.
#[cfg(all(test, feature = "fixture"))]
pub(super) fn observe_planner_steer_line(service: &Arc<Service>, owner: &str, planning_id: &str, line: &str) {
    if line.contains("\"assistantMessageEvent\"") {
        return;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return;
    };
    observe_planner_steer_value(service, owner, planning_id, &value);
}

pub(super) fn observe_planner_steer_value(
    service: &Arc<Service>,
    owner: &str,
    planning_id: &str,
    value: &serde_json::Value,
) {
    let (request_id, next, error) = match value["type"].as_str() {
        Some("response") if value["command"] == "prompt" => {
            let Some(id) = value["id"].as_str() else {
                return;
            };
            let status = if value["success"] != true {
                "failed"
            } else {
                match value["data"]["disposition"].as_str() {
                    Some("queued") => "queued",
                    Some("handled") => "handled",
                    _ => "accepted",
                }
            };
            (
                id.to_string(),
                status,
                value["error"].as_str().map(str::to_owned),
            )
        }
        Some("message_start") if value["message"]["role"] == "user" => {
            let texts: Vec<&str> = match &value["message"]["content"] {
                serde_json::Value::String(text) => vec![text],
                serde_json::Value::Array(parts) => parts
                    .iter()
                    .filter_map(|part| part["text"].as_str())
                    .collect(),
                _ => vec![],
            };
            let ids: BTreeSet<String> = texts
                .iter()
                .filter_map(|text| {
                    let (_, tail) = text.rsplit_once("\n\n<pi-n-steer-id>")?;
                    let id = tail.strip_suffix("</pi-n-steer-id>")?;
                    Uuid::parse_str(id).ok().map(|_| id.to_string())
                })
                .collect();
            if ids.len() != 1 {
                return;
            }
            (ids.into_iter().next().unwrap(), "consumed", None)
        }
        _ => return,
    };
    let Ok(mut runtime) = service.runtime.lock() else {
        return;
    };
    if runtime.state.run_id != owner {
        return;
    }
    let Some(current) = planner_steer_status(&runtime.state, planning_id, &request_id) else {
        return;
    };
    if current == next
        || (matches!(
            current.as_str(),
            "consumed" | "handled" | "failed" | "withdrawn"
        ) && next != "consumed")
    {
        return;
    }
    if let Err(error) = runtime.emit(EventKind::PlannerSteerStatus {
        planning_id: planning_id.to_string(),
        request_id,
        status: next.to_string(),
        error,
    }) {
        eprintln!("[Pi^n] Cannot record Planner steer status: {error}");
    }
}

#[cfg(test)]
pub(super) fn control(
    action: String,
    node: Option<String>,
    instruction: Option<String>,
    run_id: Option<String>,
    execution_id: Option<String>,
    images: Option<Vec<crate::model::ImageAttachment>>,
    service: &Arc<Service>,
) -> Result<Snapshot, String> {
    control_with_request_id(
        action,
        node,
        instruction,
        run_id,
        execution_id,
        images,
        None,
        service,
    )
}

fn node_steer_recorded(
    state: &Snapshot,
    request_id: Option<&str>,
    node: Option<&str>,
    execution_id: Option<&str>,
    instruction: Option<&str>,
    images: &Option<Vec<crate::model::ImageAttachment>>,
) -> Result<bool, String> {
    let Some(id) = request_id else {
        return Ok(false);
    };
    let Some(existing) = state.events.iter().find_map(|event| match &event.kind {
        EventKind::Steered {
            request_id: Some(request_id),
            execution_id,
            node,
            instruction,
            images,
        } if request_id == id => Some((Some(execution_id), node, instruction, images)),
        EventKind::NodeMessaged {
            request_id: Some(request_id),
            node,
            instruction,
            images,
            queued: true,
        }
        | EventKind::Invalidated {
            request_id: Some(request_id),
            target: node,
            instruction,
            images,
            human: true,
            ..
        } if request_id == id => Some((None, node, instruction, images)),
        _ => None,
    }) else {
        return Ok(false);
    };
    let normalized_images = images.as_ref().filter(|items| !items.is_empty());
    if node != Some(existing.1.as_str())
        || instruction.map(str::trim) != Some(existing.2.as_str())
        || execution_id
            .is_some_and(|execution_id| existing.0.is_some_and(|bound| execution_id != bound))
        || serde_json::to_value(existing.3.as_ref().filter(|items| !items.is_empty())).ok()
            != serde_json::to_value(normalized_images).ok()
    {
        return Err("Steer request ID was already used for another message".into());
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn control_with_request_id(
    action: String,
    node: Option<String>,
    instruction: Option<String>,
    run_id: Option<String>,
    execution_id: Option<String>,
    images: Option<Vec<crate::model::ImageAttachment>>,
    request_id: Option<String>,
    service: &Arc<Service>,
) -> Result<Snapshot, String> {
    // A viewed historical Run is not necessarily the backend's active Run.
    // Never apply controls (especially stop) to a different conversation.
    if let Some(expected) = &run_id {
        let runtime = service.runtime.lock().map_err(|e| e.to_string())?;
        if runtime.state.run_id != *expected {
            return Err("Run changed; reload this conversation before controlling it".into());
        }
    }
    if matches!(
        action.as_str(),
        "interrupt_steer" | "interrupt_steer_planner"
    ) {
        if instruction
            .as_deref()
            .is_none_or(|text| text.trim().is_empty())
        {
            return Err("Enter a message before interrupting".into());
        }
        let run = run_id.as_deref().ok_or("Missing Run identity")?;
        let planner = action == "interrupt_steer_planner";
        if request_id.as_deref().is_some_and(|id| {
            Uuid::parse_str(id)
                .map(|uuid| uuid.to_string() != id)
                .unwrap_or(true)
        }) {
            return Err("Invalid steer request ID".into());
        }
        let (target, already_submitted) = {
            let runtime = service.runtime.lock().map_err(|e| e.to_string())?;
            if runtime.state.run_id != run {
                return Err("Run changed; reload this conversation before controlling it".into());
            }
            let submitted = request_id.as_ref().is_some_and(|id| {
                runtime.state.events.iter().any(|event| match &event.kind {
                    EventKind::PlannerSteerSubmitted { request_id, .. } if planner => {
                        request_id == id
                    }
                    EventKind::Steered {
                        request_id: Some(request_id),
                        ..
                    } if !planner => request_id == id,
                    _ => false,
                })
            });
            let target = if submitted {
                String::new()
            } else if planner {
                crate::engine::composer::planner_id(run)?
            } else {
                runtime
                    .state
                    .executions
                    .iter()
                    .chain(&runtime.state.mergers)
                    .find(|execution| {
                        Some(&execution.id) == execution_id.as_ref()
                            && Some(&execution.node) == node.as_ref()
                            && execution.status == "running"
                    })
                    .map(|execution| execution.id.clone())
                    .ok_or("Node execution is no longer running")?
            };
            (target, submitted)
        };
        let send = || {
            control_with_request_id(
                if planner { "steer_planner" } else { "steer" }.into(),
                node,
                instruction,
                run_id,
                execution_id,
                images,
                request_id,
                service,
            )
        };
        return if already_submitted {
            send()
        } else {
            crate::engine::composer::interrupt_then(&target, send)
        };
    }
    if action == "steer_planner" {
        let planner_run = run_id.as_deref().ok_or("Missing Run identity")?;
        let instruction = instruction.ok_or("Enter a planning message")?;
        if instruction.trim().is_empty() {
            return Err("Enter a planning message".into());
        }
        // An omitted list and an explicitly empty one are the same request;
        // normalizing keeps a retry with the same identity idempotent.
        let images = images.filter(|items| !items.is_empty());
        // Retries with the same identity never enqueue a second command, even
        // if the turn has already ended or the first HTTP response was lost.
        if let Some(id) = request_id.as_deref() {
            if Uuid::parse_str(id)
                .map(|uuid| uuid.to_string() != id)
                .unwrap_or(true)
            {
                return Err("Invalid Planner steer request ID".into());
            }
        }
        {
            let runtime = service.runtime.lock().map_err(|e| e.to_string())?;
            if runtime.state.run_id != planner_run {
                return Err("Run changed while steering Planner".into());
            }
            if let Some(id) = request_id.as_deref() {
                if let Some(existing) =
                    runtime
                        .state
                        .events
                        .iter()
                        .find_map(|event| match &event.kind {
                            EventKind::PlannerSteerSubmitted {
                                request_id,
                                instruction,
                                images,
                                ..
                            } if request_id == id => Some((instruction, images)),
                            _ => None,
                        })
                {
                    if existing.0 != instruction.trim()
                        || serde_json::to_value(existing.1).ok()
                            != serde_json::to_value(&images).ok()
                    {
                        return Err(
                            "Planner steer request ID was already used for another message".into(),
                        );
                    }
                    return Ok(runtime.state.clone());
                }
            }
        }
        if !service.planning.load(Ordering::SeqCst) {
            return Err("Planner is no longer accepting messages".into());
        }
        // A reconnected browser can steer while the replacement Planner is
        // still starting. Wait only for that short registration window; the
        // message is not a new planning request and must not be rejected just
        // because the Pi RPC entry is not visible yet.
        let wait_until = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let active_run_id = loop {
            let lookup = crate::engine::planner_revision_run_id_for_run(planner_run);
            match lookup {
                Ok(id) => break id,
                Err(_)
                    if service.planning.load(Ordering::SeqCst)
                        && std::time::Instant::now() < wait_until =>
                {
                    thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                Err(error) => return Err(error),
            }
        };
        let mut runtime = service.runtime.lock().map_err(|e| e.to_string())?;
        if runtime.state.run_id != planner_run
            || active_run_id
                .as_ref()
                .is_some_and(|id| id != &runtime.state.run_id)
        {
            return Err("Run changed while steering Planner".into());
        }
        // Another HTTP retry may have passed the first check while waiting for
        // Planner registration. Recheck under the same lock used to enqueue.
        if let Some(id) = request_id.as_deref() {
            if let Some(existing) =
                runtime
                    .state
                    .events
                    .iter()
                    .find_map(|event| match &event.kind {
                        EventKind::PlannerSteerSubmitted {
                            request_id,
                            instruction,
                            images,
                            ..
                        } if request_id == id => Some((instruction, images)),
                        _ => None,
                    })
            {
                if existing.0 != instruction.trim()
                    || serde_json::to_value(existing.1).ok() != serde_json::to_value(&images).ok()
                {
                    return Err(
                        "Planner steer request ID was already used for another message".into(),
                    );
                }
                return Ok(runtime.state.clone());
            }
        }
        let include_rework_note =
            planner_rework_note_pending(&runtime.state, active_run_id.as_deref());
        let workspace_execution = runtime
            .state
            .planning
            .as_ref()
            .and_then(|planning| planning.workspace_execution_id.as_deref())
            .and_then(|execution_id| {
                runtime
                    .state
                    .executions
                    .iter()
                    .find(|execution| execution.id == execution_id)
            });
        let workspace_node = workspace_execution.map(|execution| execution.node.as_str());
        let is_followup = active_run_id.is_some()
            && runtime.state.approved
            && runtime.state.plan_type.as_deref() == Some("graph")
            && planner_followup_context_required(&runtime.state);
        // An empty file makes a switch_workspace call left over from the
        // launch-time tool registration fail once this turn no longer has
        // another workspace worth selecting.
        let current_workspace = runtime
            .state
            .planning
            .as_ref()
            .and_then(|planning| planning.worktree.as_ref())
            .map(PathBuf::from)
            .or_else(|| {
                runtime
                    .state
                    .config
                    .as_ref()
                    .map(|config| PathBuf::from(&config.repository))
            })
            .ok_or("Missing Planner workspace")?;
        let mut workspace_targets = serde_json::json!({});
        if let Some(planning) = &runtime.state.planning {
            let attempt = runtime.root.join("planning").join(&planning.planning_id);
            if is_followup {
                let grants = fs::read(attempt.join("planner-workspace-grants.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
                    .unwrap_or_default();
                workspace_targets = planner_switchable_workspace_targets(
                    &runtime,
                    workspace_node,
                    &current_workspace,
                    Some(&grants),
                )?;
            }
            crate::path_safety::write_file_no_follow(
                &planner_workspace_targets_path(&attempt),
                &serde_json::to_vec(&workspace_targets).map_err(|e| e.to_string())?,
            )?;
        }
        let include_workspace_move = workspace_targets
            .as_object()
            .is_some_and(|targets| !targets.is_empty());
        let trimmed_instruction = instruction.trim();
        let planner_instruction = if !trimmed_instruction.starts_with('/')
            && images.as_deref().is_some_and(|imgs| !imgs.is_empty())
        {
            if Uuid::parse_str(planner_run).is_ok() {
                runtime.store.remember_cleanup_targets(
                    planner_run,
                    &std::collections::BTreeSet::from([crate::cleanup::Target::data(
                        crate::attachment_inputs::BUCKET,
                        planner_run,
                    )]),
                )?;
            }
            let stored_images = crate::attachment_inputs::store_run_images(
                &runtime.root,
                planner_run,
                images.as_deref().unwrap_or_default(),
            )?;
            crate::attachment_inputs::prepend_mentions(&stored_images, trimmed_instruction)
        } else {
            trimmed_instruction.to_string()
        };
        let message = if is_followup {
            planner_followup_prompt_for_workspace(
                &planner_instruction,
                workspace_node,
                &runtime.state,
                include_rework_note,
                include_workspace_move,
                planner_workspace_notice(&runtime.state, workspace_execution),
            )
        } else {
            planner_instruction
        };
        // The one-shot marker is consumed by this follow-up even when the
        // transport context itself is omitted.
        if include_rework_note {
            runtime.emit(EventKind::PlannerReworkNoteInjected)?;
        }
        if let (Some(id), Some(run)) = (request_id, run_id.as_deref()) {
            let planning_id = runtime
                .state
                .planning
                .as_ref()
                .filter(|planning| planning.status.as_deref() == Some("running"))
                .map(|planning| planning.planning_id.clone())
                .ok_or("Planner is no longer accepting messages")?;
            // The Run mutex serializes durable acceptance and pipe ordering for
            // concurrent submitters. No RPC acknowledgement is awaited here.
            runtime.emit(EventKind::PlannerSteerSubmitted {
                planning_id: planning_id.clone(),
                request_id: id.clone(),
                instruction: instruction.trim().to_string(),
                images: images.clone(),
            })?;
            // Do not alter slash-command parsing; handled commands have an RPC
            // disposition but no user message whose consumption can be marked.
            let transport = if message.starts_with('/') {
                message
            } else {
                format!("{message}{}", planner_steer_marker(&id))
            };
            if let Err(error) =
                crate::engine::steer_planner_for_run_with_id(run, &transport, images, &id)
            {
                runtime.emit(EventKind::PlannerSteerStatus {
                    planning_id,
                    request_id: id,
                    status: "failed".into(),
                    error: Some(error),
                })?;
            } else {
                let service = Arc::downgrade(service);
                let owner = runtime.state.run_id.clone();
                thread::spawn(move || {
                    thread::sleep(std::time::Duration::from_secs(10));
                    if let Some(service) = service.upgrade() {
                        expire_planner_steer_confirmation(&service, &owner, &planning_id, &id);
                    }
                });
            }
            return Ok(runtime.state.clone());
        }
        let snapshot = runtime.state.clone();
        drop(runtime);
        crate::engine::steer_planner_for_run_nowait(planner_run, &message, images)?;
        return Ok(snapshot);
    }
    if action == "message_node" {
        let mut runtime = service.runtime.lock().map_err(|e| e.to_string())?;
        if run_id.as_deref() != Some(runtime.state.run_id.as_str()) {
            return Err("Run changed while messaging node".into());
        }
        runtime.message_completed_node(
            node.as_deref().unwrap_or_default(),
            instruction.as_deref().unwrap_or_default(),
            images,
        )?;
        return Ok(runtime.state.clone());
    }
    // Decide queue-vs-live delivery under the same Run mutex as dispatch.
    // A stale browser may still send `intervene` after its queued turn started;
    // transparently steer that writer instead of rejecting or overwriting it.
    let (action, execution_id) = if action == "intervene" {
        let mut runtime = service.runtime.lock().map_err(|e| e.to_string())?;
        // Preserve the existing selected-Run API when no identity was supplied,
        // but recheck an explicit identity atomically with queue acceptance.
        if run_id
            .as_deref()
            .is_some_and(|id| id != runtime.state.run_id)
        {
            return Err("Run changed while messaging node".into());
        }
        if request_id.as_deref().is_some_and(|id| {
            Uuid::parse_str(id)
                .map(|uuid| uuid.to_string() != id)
                .unwrap_or(true)
        }) {
            return Err("Invalid steer request ID".into());
        }
        // Replay passive acceptance or a live Steer before consulting the
        // node's new state: a lost response cannot dispatch the same turn twice.
        if node_steer_recorded(
            &runtime.state,
            request_id.as_deref(),
            node.as_deref(),
            execution_id.as_deref(),
            instruction.as_deref(),
            &images,
        )? {
            return Ok(runtime.state.clone());
        }
        if let Some(running) = runtime.state.executions.iter().rev().find(|execution| {
            execution.node == node.as_deref().unwrap_or_default() && execution.status == "running"
        }) {
            ("steer".to_string(), Some(running.id.clone()))
        } else {
            if runtime.queue_waiting_node_message(
                node.as_deref().unwrap_or_default(),
                instruction.as_deref().unwrap_or_default(),
                images.clone(),
                request_id.clone(),
            )? {
                // No drive/unpause: this input belongs to the next normal
                // dispatch, including while a Planner revision holds the Run.
                return Ok(runtime.state.clone());
            }
            if service.planning.load(Ordering::SeqCst) {
                return Err("Wait for planning to finish".into());
            }
            runtime.intervene_with_request_id(
                node.as_deref().unwrap_or_default(),
                instruction.as_deref().unwrap_or_default(),
                images,
                request_id,
            )?;
            let snapshot = runtime.state.clone();
            drop(runtime);
            drive(service.clone());
            return Ok(snapshot);
        }
    } else {
        (action, execution_id)
    };
    if action == "steer" {
        let node = node.ok_or("Select a node to steer")?;
        let instruction = instruction.ok_or("Enter a steering message")?;
        if instruction.trim().is_empty() {
            return Err("Enter a steering message".into());
        }
        let execution_id = execution_id.ok_or("Missing execution identity")?;
        let request_id = request_id.unwrap_or_else(|| Uuid::new_v4().to_string());
        if Uuid::parse_str(&request_id)
            .map(|id| id.to_string() != request_id)
            .unwrap_or(true)
        {
            return Err("Invalid steer request ID".into());
        }
        let images = images.filter(|items| !items.is_empty());
        let mut runtime = service.runtime.lock().map_err(|e| e.to_string())?;
        if run_id.as_deref() != Some(runtime.state.run_id.as_str()) {
            return Err("Run changed while steering".into());
        }
        if node_steer_recorded(
            &runtime.state,
            Some(&request_id),
            Some(&node),
            Some(&execution_id),
            Some(&instruction),
            &images,
        )? {
            return Ok(runtime.state.clone());
        }
        {
            // Merger executions are steerable while their native process is
            // alive, exactly like node executions.
            let running = runtime
                .state
                .executions
                .iter()
                .chain(&runtime.state.mergers)
                .find(|e| e.id == execution_id && e.node == node && e.status == "running");
            if run_id.as_deref() != Some(runtime.state.run_id.as_str()) || running.is_none() {
                return Err(
                    "Node execution is no longer running; send a new instruction instead".into(),
                );
            }
        }
        // Keep durable acceptance and pipe order atomic with queue withdrawal.
        crate::engine::steer_node_with_id(
            &execution_id,
            instruction.trim(),
            images.clone(),
            &request_id,
        )?;
        runtime.emit(EventKind::Steered {
            execution_id,
            node,
            instruction: instruction.trim().into(),
            request_id: Some(request_id),
            images,
        })?;
        return Ok(runtime.state.clone());
    }
    if action == "continue_merger" {
        let instruction = instruction.ok_or("Enter a message for the merger")?;
        if instruction.trim().is_empty() {
            return Err("Enter a message for the merger".into());
        }
        if service.planning.load(Ordering::SeqCst) {
            return Err("Wait for planning to finish".into());
        }
        let execution_id = execution_id.ok_or("Missing merger execution identity")?;
        let (previous, config, exclusions, session_dir, target_worktree, source_direct) = {
            let runtime = service.runtime.lock().map_err(|e| e.to_string())?;
            if service.planning.load(Ordering::SeqCst) {
                return Err("Wait for planning to finish".into());
            }
            if runtime.result_writer_active() {
                return Err("Wait for the published result to finish before messaging the merger".into());
            }
            if run_id.as_deref() != Some(runtime.state.run_id.as_str()) {
                return Err("Run changed while messaging the merger".into());
            }
            let target_node = node.as_deref().unwrap_or("merger");
            let previous = runtime
                .state
                .mergers
                .iter()
                .find(|m| {
                    m.id == execution_id && (m.node == target_node || target_node == "merger")
                })
                .cloned()
                .ok_or("Merger execution not found in this Run")?;
            if previous.status == "running" {
                return Err("Steer the running merger instead".into());
            }
            if previous.node != "merger" && previous.status != "failed" {
                return Err(
                    "Only failed node mergers can be re-run with a follow-up message".into(),
                );
            }
            if runtime
                .state
                .mergers
                .iter()
                .rev()
                .find(|m| m.node == previous.node)
                .is_some_and(|latest| latest.id != previous.id)
            {
                return Err("A newer merger attempt already exists for this node".into());
            }
            if let Some(target_name) = previous.node.strip_prefix("merge:") {
                let Some(target) = runtime.state.nodes.get(target_name) else {
                    return Err("Target node no longer exists in this graph".into());
                };
                if !matches!(target.status.as_str(), "failed" | "blocked") {
                    return Err(
                        "Target node no longer needs merge repair; its merge is already resolved or running"
                            .into(),
                    );
                }
            }
            // The publication writer/materializer owns the source directory
            // while its phase is active; never start a second writer there.
            if previous.node == "merger"
                && matches!(runtime.state.phase.as_str(), "publishing" | "merging")
            {
                return Err("Wait for publication to finish before messaging the merger".into());
            }
            let config = runtime.state.effective_config().ok_or("Missing config")?;
            let source_direct = previous.node == "merger"
                && runtime
                    .state
                    .publication
                    .as_ref()
                    .is_some_and(|publication| publication.status == "completed");
            // A completed intermediate batch-handoff Merger (or one superseded by
            // a later revision that cleared `publication`) must not re-open its
            // stale private publication checkout.
            if previous.node == "merger"
                && previous.status == "completed"
                && !source_direct
                && runtime.state.phase != "publication_failed"
            {
                return Err(
                    "This publication merger has already settled and can no longer be continued"
                        .into(),
                );
            }
            let target_worktree = if source_direct {
                config.repository.clone()
            } else {
                previous.worktree.clone()
            };
            if !std::path::Path::new(&target_worktree).is_dir() {
                return Err("Merger workspace is no longer available".into());
            }
            if runtime.path_is_running(std::path::Path::new(&target_worktree)) {
                return Err("This workspace is currently in use; wait for it to finish".into());
            }
            // Retain Pi history; a delivered publication returns to source,
            // whereas failed repair stays private. The new native execution
            // identity keeps the continued conversation steerable.
            let session_dir = if runtime
                .root
                .join("mergers")
                .join(&previous.session_id)
                .is_dir()
            {
                runtime.root.join("mergers").join(&previous.session_id)
            } else {
                runtime.root.join("mergers").join(&previous.id)
            };
            let exclusions = runtime.exclusions()?;
            (
                previous,
                config,
                exclusions,
                session_dir,
                target_worktree,
                source_direct,
            )
        };
        let id = Uuid::new_v4().to_string();
        // A successful publication may reclaim the temporary snapshot at any
        // moment, so a plain folder whose snapshot vanished resolves to no
        // `before` commit instead of failing the continuation request.
        let before = if source_direct {
            String::new()
        } else {
            merger_continuation_before(std::path::Path::new(&target_worktree))?
        };
        let mut execution = Execution {
            id: id.clone(),
            node: previous.node.clone(),
            revision: previous.revision,
            attempt: previous.attempt + 1,
            session_id: previous.session_id.clone(),
            worktree: target_worktree.clone(),
            before,
            workspace_lineage: previous.workspace_lineage.clone(),
            after: None,
            input: None,
            result: None,
            status: "running".into(),
            output: String::new(),
            output_bytes: 0,
            pid: None,
            started_at: now(),
            completed_at: None,
            metrics: None,
        };
        let run_id = run_id.ok_or("Missing run identity")?;
        let (merger_owner, reservation) = {
            let mut runtime = service.runtime.lock().map_err(|e| e.to_string())?;
            if service.planning.load(Ordering::SeqCst) {
                return Err("Wait for planning to finish".into());
            }
            if runtime.result_writer_active() {
                return Err("Wait for the published result to finish before messaging the merger".into());
            }
            if runtime.state.run_id != run_id {
                return Err("Run changed while messaging the merger".into());
            }
            if runtime
                .state
                .mergers
                .iter()
                .rev()
                .find(|m| m.node == previous.node)
                .is_some_and(|latest| latest.id != previous.id)
            {
                return Err("A newer merger attempt already exists for this node".into());
            }
            // Re-check under the Run lock: publication may have started and a
            // scheduled execution may have claimed the workspace meanwhile.
            if previous.node == "merger"
                && matches!(runtime.state.phase.as_str(), "publishing" | "merging")
            {
                return Err("Wait for publication to finish before messaging the merger".into());
            }
            let now_source_direct = previous.node == "merger"
                && runtime
                    .state
                    .publication
                    .as_ref()
                    .is_some_and(|publication| publication.status == "completed");
            if now_source_direct != source_direct {
                return Err("Publication state changed while messaging the merger".into());
            }
            if previous.node == "merger"
                && previous.status == "completed"
                && !now_source_direct
                && runtime.state.phase != "publication_failed"
            {
                return Err(
                    "This publication merger has already settled and can no longer be continued"
                        .into(),
                );
            }
            if runtime.path_is_running(std::path::Path::new(&target_worktree)) {
                return Err("This workspace is currently in use; wait for it to finish".into());
            }
            // Pin the target generation, not the original Merger's revision:
            // a successful repair must not revive a subsequently revised node.
            if let Some(target_name) = previous.node.strip_prefix("merge:") {
                let Some(target) = runtime.state.nodes.get(target_name) else {
                    return Err("Target node no longer exists in this graph".into());
                };
                if !matches!(target.status.as_str(), "failed" | "blocked") {
                    return Err(
                        "Target node no longer needs merge repair; its merge is already resolved or running"
                            .into(),
                    );
                }
                execution.revision = target.revision;
            }
            reserve_merger_continuation(&mut runtime, &execution)?
        };
        // Reservation precedes delivery, but every failure after reservation
        // needs a terminal event, including errors before a worker is spawned.
        let prepared = (|| -> Result<Snapshot, String> {
            let mut runtime = service.runtime.lock().map_err(|e| e.to_string())?;
            if runtime.state.run_id != run_id {
                return Err("Run changed while messaging the merger".into());
            }
            runtime.emit(EventKind::Steered {
                execution_id: id.clone(),
                node: previous.node.clone(),
                instruction: instruction.trim().into(),
                request_id: None,
                images: images.clone(),
            })?;
            Ok(runtime.state.clone())
        })();
        let snapshot = match prepared {
            Ok(snapshot) => snapshot,
            Err(error) => {
                if let Ok(mut runtime) = service.runtime.lock() {
                    if runtime.state.run_id == run_id {
                        let _ = runtime.emit(EventKind::MergerFailed {
                            execution_id: id,
                            error: error.clone(),
                            output_bytes: 0,
                            metrics: None,
                        });
                    }
                }
                return Err(error);
            }
        };
        let worker_service = service.clone();
        let worker_execution = execution.clone();
        let worker_previous = previous.clone();
        let worker_config = config.clone();
        let worker_instruction = instruction.trim().to_string();
        let worker_images = images.clone();
        let spawned = thread::Builder::new()
            .name("pi-n-merger".into())
            .spawn(move || {
                let _reservation = reservation;
                crate::process_control::with_owner(&merger_owner, || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        crate::graph_merge::continue_merger_for_node_scoped(
                            &worker_previous,
                            &worker_execution,
                            &worker_instruction,
                            worker_images.as_deref(),
                            &worker_config,
                            &session_dir,
                            Some(&run_id),
                            &exclusions,
                            |event| {
                                let mut runtime =
                                    worker_service.runtime.lock().map_err(|e| e.to_string())?;
                                if runtime.state.run_id != run_id {
                                    return Err("Run changed during merger continuation".into());
                                }
                                runtime.emit(event)
                            },
                        )
                    }))
                    .unwrap_or_else(|_| Err("Merger continuation worker panicked".into()));
                    if let Err(error) = result {
                        eprintln!("[Pi^n] [Merger] Continuation worker failed: {error}");
                        // An early filesystem error or panic may return before the model
                        // turn recorded its terminal event; never leave a running
                        // merger behind without a native process.
                        if let Ok(mut runtime) = worker_service.runtime.lock() {
                            if runtime.state.run_id == run_id
                                && runtime
                                    .state
                                    .mergers
                                    .iter()
                                    .any(|m| m.id == worker_execution.id && m.status == "running")
                            {
                                let _ = runtime.emit(EventKind::MergerFailed {
                                    execution_id: worker_execution.id.clone(),
                                    error,
                                    output_bytes: 0,
                                    metrics: None,
                                });
                            }
                        }
                    }
                });
                // Wake the scheduler: the workspace reservation is released.
                drive(worker_service.clone());
            });
        if let Err(error) = spawned {
            let mut runtime = service.runtime.lock().map_err(|e| e.to_string())?;
            runtime.emit(EventKind::MergerFailed {
                execution_id: id,
                error: format!("Cannot start merger worker: {error}"),
                output_bytes: 0,
                metrics: None,
            })?;
            return Err(format!("Cannot start merger worker: {error}"));
        }
        return Ok(snapshot);
    }
    if action == "stop_planner" {
        // The Planner conversation's Stop owns only its in-flight turn. Node
        // agents, mergers and the Run's pause state stay untouched.
        let runtime = service.runtime.lock().map_err(|error| error.to_string())?;
        let active_id = runtime.state.run_id.clone();
        if run_id.as_deref().is_some_and(|id| id != active_id) {
            return Err("Run changed; reload this conversation before controlling it".into());
        }
        let snapshot = runtime.state.clone();
        drop(runtime);
        if !active_id.is_empty() {
            let mut cancelled = CANCELLED_PLANNING
                .get_or_init(Default::default)
                .lock()
                .map_err(|e| e.to_string())?;
            // The flag is cleared under this lock when the turn settles. Check
            // it here so a Stop that loses the completion race cannot cancel
            // the next Planner turn for the same Run. The late-registration
            // stop flag stays covered until the finishing turn removes both.
            if service.planning.load(Ordering::SeqCst) {
                cancelled.insert(active_id.clone(), true);
                crate::engine::stop_planning(&active_id)?;
            }
        }
        return Ok(snapshot);
    }
    if matches!(action.as_str(), "stop" | "cancel" | "stop_merger") {
        let mut runtime = service.runtime.lock().map_err(|error| error.to_string())?;
        let active_id = runtime.state.run_id.clone();
        if run_id.as_ref().is_some_and(|id| id != &active_id) {
            return Err("Run changed before stopping execution".into());
        }
        if action == "stop_merger" {
            let id = execution_id.as_deref().ok_or("Missing merger execution identity")?;
            if run_id.is_none() || !runtime.state.mergers.iter().any(|m| {
                m.id == id && Some(&m.node) == node.as_ref() && m.status == "running"
            }) {
                return Err("Merger execution is no longer running in this Run".into());
            }
            crate::process_control::stop_merger(id)?;
            return Ok(runtime.state.clone());
        }
        let target_node = node.as_deref().filter(|n| !n.trim().is_empty());
        if let Some(id) = execution_id.as_deref() {
            if !runtime.state.executions.iter().any(|e| {
                e.id == id && Some(e.node.as_str()) == target_node && e.status == "running"
            }) {
                return Err("Node execution is no longer running in this Run".into());
            }
        }
        if let Some(name) = target_node {
            // Node names are literal (including `merger` and `merge:<node>`).
            stop_node_executions(&mut runtime, Some(name))?;
            return Ok(runtime.state.clone());
        }

        // 全局 stop/cancel（未指定 node 时，才打断 Planner 并暂停整个图）
        if service.planning.load(Ordering::SeqCst) && !active_id.is_empty() {
            CANCELLED_PLANNING
                .get_or_init(Default::default)
                .lock()
                .map_err(|e| e.to_string())?
                .insert(active_id.clone(), false);
        }
        if runtime.state.approved {
            let _ = runtime.pause(true);
        }
        runtime.emit(EventKind::StopRequested)?;
        stop_node_executions(&mut runtime, None)?;
        // Do not let Resume dispatch a fresh attempt before the run-wide stop
        // takes its process snapshot. Termination does not wait for workers.
        crate::engine::terminate_run(&active_id);
        return Ok(runtime.state.clone());
    }
    if !matches!(
        action.as_str(),
        "pause" | "resume" | "resume_after_intervention"
    ) && service.planning.load(Ordering::SeqCst)
    {
        return Err("Wait for planning to finish".into());
    }
    if matches!(action.as_str(), "resolve" | "retry_publication")
        && service.driving.load(Ordering::SeqCst)
    {
        return Err(
            "Wait for active executions to finish before resolving or retrying publication".into(),
        );
    }
    let approval_lock = if action == "approve" {
        let runtime = service.runtime.lock().map_err(|e| e.to_string())?;
        if run_id
            .as_deref()
            .is_some_and(|expected| runtime.state.run_id != expected)
        {
            return Err("Run changed; reload this conversation before controlling it".into());
        }
        if runtime.state.phase == "awaiting_approval" {
            let repository = runtime
                .state
                .config
                .as_ref()
                .ok_or("Missing config")?
                .repository
                .clone();
            crate::workspace::validate_binding(std::path::Path::new(&repository))?;
            Some((
                runtime.state.run_id.clone(),
                source_lock(std::path::Path::new(&repository))?,
            ))
        } else {
            None
        }
    } else {
        None
    };
    let _approval_guard = approval_lock
        .as_ref()
        .map(|(_, lock)| lock.lock().map_err(|e| e.to_string()))
        .transpose()?;
    let mut runtime = service.runtime.lock().map_err(|error| error.to_string())?;
    if run_id
        .as_deref()
        .is_some_and(|expected| runtime.state.run_id != expected)
        || approval_lock
            .as_ref()
            .is_some_and(|(expected, _)| runtime.state.run_id != *expected)
    {
        return Err("Run changed; reload this conversation before controlling it".into());
    }
    if !matches!(
        action.as_str(),
        "pause" | "resume" | "resume_after_intervention"
    ) && service.planning.load(Ordering::SeqCst)
    {
        return Err("Wait for planning to finish".into());
    }
    if matches!(action.as_str(), "resolve" | "retry_publication")
        && service.driving.load(Ordering::SeqCst)
    {
        return Err(
            "Wait for active executions to finish before resolving or retrying publication".into(),
        );
    }
    match action.as_str() {
        "retry_publication" => runtime.retry_publication()?,
        "approve" => {
            let _activity =
                ActivityGuard::begin(&runtime.state.run_id, "approve", "source_capture", "");
            runtime.approve()?;
        }
        "pause" => {
            runtime.pause(true)?;
            // UI Pause interrupts current nodes, not the Planner or other Runs.
            stop_node_executions(&mut runtime, None)?;
        }
        "resume" => runtime.pause(false)?,
        "resume_node" => runtime.resume_node(
            node.as_deref()
                .filter(|name| !name.trim().is_empty())
                .ok_or("Select a node to continue")?,
        )?,
        "resume_after_intervention" => runtime.resume_after_intervention()?,
        "reject" => {
            if runtime.state.phase != "awaiting_approval" {
                return Err("Only an unapproved plan can be rejected".into());
            }
            runtime.emit(EventKind::Rejected)?;
        }
        "resolve" => runtime.resolved(node.as_deref().unwrap_or_default())?,
        _ => return Err("Unknown action".into()),
    }
    let snapshot = runtime.state.clone();
    drop(runtime);
    if matches!(
        action.as_str(),
        "approve"
            | "resume"
            | "resume_node"
            | "resume_after_intervention"
            | "resolve"
            | "retry_publication"
    ) {
        drive(service.clone());
    }
    Ok(snapshot)
}

/// Reserve cancellation before exposing MergerStarted. The guard moves into
/// the worker, so Stop also covers delivery, thread creation and model launch.
pub(super) fn reserve_merger_continuation(
    runtime: &mut Runtime, execution: &Execution,
) -> Result<(String, crate::process_control::OperationControl), String> {
    let owner = format!("{}:merger:{}", runtime.state.run_id, execution.id);
    let reservation = crate::process_control::OperationControl::reserve_merger(&owner, &execution.id)?;
    runtime.emit(EventKind::MergerStarted { execution: execution.clone() })?;
    Ok((owner, reservation))
}

pub(super) fn stop_node_executions(runtime: &mut Runtime, node: Option<&str>) -> Result<(), String> {
    for (node, execution_id) in runtime.request_execution_stop(node)? {
        crate::process_control::stop_owner(&crate::process_control::execution_owner(
            &runtime.state.run_id,
            &node,
            &execution_id,
        ))?;
    }
    Ok(())
}

pub(super) fn edit_planner(
    run_id: String,
    old_text: String,
    instruction: String,
    selected_version: Option<usize>,
    message_timestamp: Option<u64>,
    service: &Arc<Service>,
) -> Result<Snapshot, String> {
    if service.planning.load(Ordering::SeqCst) {
        return Err("Wait for the current Planner turn to finish before editing history".into());
    }
    let mut runtime = service.runtime.lock().map_err(|error| error.to_string())?;
    if service.planning.load(Ordering::SeqCst) {
        return Err("Wait for the current Planner turn to finish before editing history".into());
    }
    let state = &runtime.state;
    if state.run_id != run_id || state.plan_type.as_deref() != Some("graph") {
        return Err("Select the active Graph Planner conversation".into());
    }
    if matches!(
        state.phase.as_str(),
        "publishing" | "merging" | "publication_failed"
    ) {
        return Err("Wait for publication before editing the Planner".into());
    }
    if instruction.trim().is_empty() || old_text.trim().is_empty() {
        return Err("Enter a Planner message".into());
    }
    let repository = PathBuf::from(&state.config.as_ref().ok_or("Missing config")?.repository);
    crate::workspace::validate_binding(&repository)?;
    let first = state
        .events
        .iter()
        .find_map(|event| event_planner_id(&event.kind))
        .or(state.planning_id.as_deref())
        .ok_or("No persisted Planner conversation")?
        .to_owned();
    let attempt = runtime.root.join("planning").join(&first);
    let workspace = fs::read_to_string(attempt.join("planner-workspace"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| repository.clone());
    let (session_dir, session_id) = planner_session_directory_for_workspace(
        &runtime.root,
        &attempt,
        &repository,
        &workspace,
        Some(state),
    )?;
    let session_file = match fs::read_dir(&session_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(&format!("_{session_id}.jsonl"))
            })
            .map(|entry| entry.path()),
        // An attempt that never launched Pi has no conversation to branch.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    let branch = match session_file {
        Some(file) => {
            let header = fs::read_to_string(&file).map_err(|error| error.to_string())?;
            let cwd = serde_json::from_str::<serde_json::Value>(
                header.lines().next().ok_or("Empty Planner session")?,
            )
            .map_err(|error| error.to_string())?["cwd"]
                .as_str()
                .ok_or("Missing Planner cwd")?
                .to_string();
            Some(crate::session_branch::branch_before_planner_user(
                &session_dir,
                &session_id,
                std::path::Path::new(&cwd),
                old_text.trim(),
                message_timestamp,
            )?)
        }
        None => {
            if message_timestamp.is_some() {
                return Err("The selected Planner user turn has no persisted Pi session".into());
            }
            // A persisted conversation under an unexpected filename must
            // fail loudly rather than be silently replaced by a fresh one.
            let has_sessions = fs::read_dir(&session_dir).ok().is_some_and(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    entry.path().extension().is_some_and(|ext| ext == "jsonl")
                        && entry.path().is_file()
                })
            });
            if has_sessions {
                return Err("Planner Pi session is missing".into());
            }
            None
        }
    };
    let first_turn = branch.as_ref().map_or_else(
        || old_text.trim() == state.graph.original_goal.trim() || selected_version == Some(0),
        |branch| branch.first_user_turn,
    );
    if let Err(error) = runtime.emit(EventKind::PlannerConversationEdited {
        old_instruction: old_text.trim().into(),
        instruction: instruction.trim().into(),
        first_turn,
        selected_version,
        from_message_timestamp: branch.as_ref().and_then(|branch| branch.selected_timestamp),
        from_occurrence: branch.as_ref().map(|branch| branch.selected_occurrence),
    }) {
        return Err(match branch {
            Some(branch) => match branch.rollback() {
                Ok(()) => error,
                Err(rollback) => format!("{error}; {rollback}"),
            },
            None => error,
        });
    }
    Ok(runtime.state.clone())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn edit_node(
    node: String,
    execution_id: String,
    old_text: String,
    instruction: String,
    run_id: String,
    images: Option<Vec<crate::model::ImageAttachment>>,
    selected_version: Option<usize>,
    user_turn_offset: Option<usize>,
    service: &Arc<Service>,
) -> Result<Snapshot, String> {
    if service.planning.load(Ordering::SeqCst) {
        return Err("Wait for planning to finish".into());
    }
    let mut runtime = service.runtime.lock().map_err(|error| error.to_string())?;
    if service.planning.load(Ordering::SeqCst) {
        return Err("Wait for planning to finish".into());
    }
    if runtime.state.run_id != run_id {
        return Err("Run changed while editing a message".into());
    }
    runtime.edit_node_message_at(
        &node,
        &execution_id,
        &old_text,
        &instruction,
        images,
        selected_version,
        user_turn_offset,
    )?;
    let snapshot = runtime.state.clone();
    drop(runtime);
    drive(service.clone());
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approve_rejects_when_active_run_changes_while_waiting_for_source_lock() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        crate::workspace::git(&repo, &["init", "-q"]).unwrap();
        fs::write(repo.join("file.txt"), "hello\n").unwrap();
        crate::workspace::git(&repo, &["add", "-A"]).unwrap();
        crate::workspace::git(&repo, &["commit", "-qm", "init"]).unwrap();
        let data = temp.path().join("data");
        let service = Arc::new(Service {
            runtime: Mutex::new(Runtime::open(&data).unwrap()),
            driving: AtomicBool::new(false),
            drive_signal: (Mutex::new(0), Condvar::new()),
            planning: AtomicBool::new(false),
            extension: data.join("pi-n-planner.ts"),
        });
        let config: Config = serde_json::from_value(serde_json::json!({
            "repository": repo.to_string_lossy(),
            "model": "test/model",
        }))
        .unwrap();
        let graph = |goal: &str| Graph {
            original_goal: goal.into(),
            nodes: vec![Node {
                id: "task".into(),
                task: goal.into(),
            }],
            edges: vec![],
        };
        let (run_a, run_b) = {
            let mut runtime = service.runtime.lock().unwrap();
            runtime.create(graph("Run A"), config.clone()).unwrap();
            let run_a = runtime.state.run_id.clone();
            runtime.create(graph("Run B"), config.clone()).unwrap();
            let run_b = runtime.state.run_id.clone();
            runtime.load_run(&run_a).unwrap();
            (run_a, run_b)
        };

        // Hold source_lock so `approve(run_a)` passes the initial run_id check
        // and blocks waiting for source_lock; switch the active Run to `run_b`
        // before releasing source_lock.
        let lock = source_lock(&repo).unwrap();
        let guard = lock.lock().unwrap();
        let svc = service.clone();
        let expected_run = run_a.clone();
        let worker = thread::spawn(move || {
            control(
                "approve".into(),
                None,
                None,
                Some(expected_run),
                None,
                None,
                &svc,
            )
        });
        // Give the worker a moment to pass the initial check and block on source_lock.
        thread::sleep(std::time::Duration::from_millis(40));
        service.runtime.lock().unwrap().load_run(&run_b).unwrap();
        drop(guard);

        let err = worker.join().unwrap().unwrap_err();
        assert!(err.contains("Run changed"), "{err}");
        let runtime = service.runtime.lock().unwrap();
        assert_eq!(runtime.state.run_id, run_b);
        assert!(
            !runtime.state.approved,
            "switching Runs while approve waited on source_lock must never approve the new Run"
        );
    }

    #[test]
    fn approve_without_explicit_run_id_rejects_when_run_changes_during_source_lock() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        crate::workspace::git(&repo, &["init", "-q"]).unwrap();
        fs::write(repo.join("file.txt"), "hello\n").unwrap();
        crate::workspace::git(&repo, &["add", "-A"]).unwrap();
        crate::workspace::git(&repo, &["commit", "-qm", "init"]).unwrap();
        let data = temp.path().join("data");
        let service = Arc::new(Service {
            runtime: Mutex::new(Runtime::open(&data).unwrap()),
            driving: AtomicBool::new(false),
            drive_signal: (Mutex::new(0), Condvar::new()),
            planning: AtomicBool::new(false),
            extension: data.join("pi-n-planner.ts"),
        });
        let config: Config = serde_json::from_value(serde_json::json!({
            "repository": repo.to_string_lossy(),
            "model": "test/model",
        }))
        .unwrap();
        let graph = |goal: &str| Graph {
            original_goal: goal.into(),
            nodes: vec![Node {
                id: "task".into(),
                task: goal.into(),
            }],
            edges: vec![],
        };
        let (run_a, run_b) = {
            let mut runtime = service.runtime.lock().unwrap();
            runtime.create(graph("Run A"), config.clone()).unwrap();
            let run_a = runtime.state.run_id.clone();
            runtime.create(graph("Run B"), config.clone()).unwrap();
            let run_b = runtime.state.run_id.clone();
            runtime.load_run(&run_a).unwrap();
            (run_a, run_b)
        };

        let lock = source_lock(&repo).unwrap();
        let guard = lock.lock().unwrap();
        let svc = service.clone();
        let worker = thread::spawn(move || {
            control("approve".into(), None, None, None, None, None, &svc)
        });
        thread::sleep(std::time::Duration::from_millis(40));
        service.runtime.lock().unwrap().load_run(&run_b).unwrap();
        drop(guard);

        let err = worker.join().unwrap().unwrap_err();
        assert!(err.contains("Run changed"), "{err}");
        let runtime = service.runtime.lock().unwrap();
        assert_eq!(runtime.state.run_id, run_b);
        assert!(!runtime.state.approved);
        assert_ne!(run_a, run_b);
    }

    #[test]
    fn steer_planner_fails_fast_when_active_run_changed_while_another_run_is_planning() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        crate::workspace::git(&repo, &["init", "-q"]).unwrap();
        fs::write(repo.join("file.txt"), "hello\n").unwrap();
        crate::workspace::git(&repo, &["add", "-A"]).unwrap();
        crate::workspace::git(&repo, &["commit", "-qm", "init"]).unwrap();
        let data = temp.path().join("data");
        let service = Arc::new(Service {
            runtime: Mutex::new(Runtime::open(&data).unwrap()),
            driving: AtomicBool::new(false),
            drive_signal: (Mutex::new(0), Condvar::new()),
            planning: AtomicBool::new(true),
            extension: data.join("pi-n-planner.ts"),
        });
        let config: Config = serde_json::from_value(serde_json::json!({
            "repository": repo.to_string_lossy(),
            "model": "test/model",
        }))
        .unwrap();
        let graph = |goal: &str| Graph {
            original_goal: goal.into(),
            nodes: vec![Node {
                id: "task".into(),
                task: goal.into(),
            }],
            edges: vec![],
        };
        let run_a = {
            let mut runtime = service.runtime.lock().unwrap();
            runtime.create(graph("Run A"), config.clone()).unwrap();
            let run_a = runtime.state.run_id.clone();
            runtime.create(graph("Run B"), config).unwrap();
            run_a
        };

        let start = std::time::Instant::now();
        let err = control(
            "steer_planner".into(),
            None,
            Some("follow up".into()),
            Some(run_a),
            None,
            None,
            &service,
        )
        .unwrap_err();
        assert!(err.contains("Run changed"), "{err}");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "stale steer_planner must fail immediately instead of polling for 8s: {:?}",
            start.elapsed()
        );
    }
}
