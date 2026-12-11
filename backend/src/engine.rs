use crate::{
    model::{Config, Execution},
    process_control,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(feature = "fixture")]
use std::process::Command;
#[cfg(not(feature = "fixture"))]
use std::{
    hash::{Hash, Hasher},
    process::Child,
};

pub mod composer;
mod context_stats;
mod file_evidence;
pub(crate) mod feedback_input;
mod output_buffer;
mod source_write_gate;
mod tool_output;

pub(crate) use source_write_gate::{
    wait_for_source_writers_with_budget, INITIAL_SOURCE_WRITE_WAIT, LOCKED_SOURCE_WRITE_WAIT,
};

#[cfg(not(feature = "fixture"))]
mod lingering;
#[cfg(not(feature = "fixture"))]
pub(crate) mod prewarm;
#[cfg(not(feature = "fixture"))]
mod process_prewarm;
mod resident;
#[cfg(not(feature = "fixture"))]
use prewarm::{Pool, ReadyProcess, Ticket, Worker};
pub use resident::{
    current_resource_generation, invalidate_runtime_resources, reap_idle_lingering,
    release_resident_processes, resident_process_status, stop_lingering, stop_lingering_for_run,
    stop_planner_services, stop_planner_services_for_run, BackgroundServiceStatus,
    ParkedAgentStatus, ResidentProcessStatus, ResidentReleaseResult, ResidentReleaseScope,
};
#[cfg(all(test, not(feature = "fixture")))]
pub(crate) use resident::{park_test_shell, planner_service_count_for_run};
#[cfg(not(feature = "fixture"))]
use resident::{
    claim_matching_serial, lingering_pool, reclaim_agent_preserving_services,
    retain_source_planner_services, serial_linger_key, serial_selection, ParkedSerial,
};
#[cfg(not(feature = "fixture"))]
type NodeKey = (PathBuf, PathBuf, String, String, String, String);

#[cfg(not(feature = "fixture"))]
struct WarmNode {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
    stderr: Option<prewarm::StderrForwarder>,
    tree: process_control::ProcessTree,
    startup_output: Vec<String>,
    ready_ms: u128,
}

#[cfg(not(feature = "fixture"))]
impl Worker for WarmNode {
    fn alive(&mut self) -> bool {
        let running = matches!(self.child.try_wait(), Ok(None));
        running && !self.tree.is_stopping()
    }
    fn ready_ms(&self) -> u128 {
        self.ready_ms
    }
    fn retire(mut self) {
        self.tree.terminate();
        let _ = self.child.wait();
        self.tree.mark_reaped_if_empty();
    }
}

#[cfg(not(feature = "fixture"))]
static WARM_NODE: OnceLock<Pool<(NodeKey, u64), WarmNode>> = OnceLock::new();
#[cfg(not(feature = "fixture"))]
static PREWARM_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
#[cfg(not(feature = "fixture"))]
static PLANNING_PREWARM_SELECTION: prewarm::Selection = prewarm::Selection::new();

#[cfg(not(feature = "fixture"))]
pub fn begin_planning_prewarm() -> u64 {
    PLANNING_PREWARM_SELECTION.begin()
}

/// Prepare both source roles concurrently, without constructing a Run.
#[cfg(not(feature = "fixture"))]
pub fn warm_planning_engines(config: Config) {
    let ticket = begin_planning_prewarm();
    if cfg!(test)
        || PREWARM_SHUTTING_DOWN.load(Ordering::SeqCst)
        || config.repository.trim().is_empty()
    {
        return;
    }
    PLANNING_PREWARM_SELECTION.dispatch(ticket, || {
        crate::native::warm_graph_runtime(PathBuf::from(&config.repository));
        for role in [PiRole::Planner, PiRole::NodeAgent] {
            process_prewarm::request(&config, role, false);
        }
    });
}

#[cfg(not(feature = "fixture"))]
fn sleep_unless_prewarm_stopping(duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if PREWARM_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

/// Startup-only staggered variant: avoids spawning five heavy Node/Pi processes
/// at the exact instant the HTTP server binds, keeping initial UI load and
/// Vite/browser startup uncontended while still warming every role promptly.
#[cfg(not(feature = "fixture"))]
pub fn warm_planning_engines_staggered(
    config: Config,
    ticket: u64,
    initial_delay: Duration,
    step_delay: Duration,
) {
    if cfg!(test)
        || PREWARM_SHUTTING_DOWN.load(Ordering::SeqCst)
        || config.repository.trim().is_empty()
    {
        return;
    }
    if !sleep_unless_prewarm_stopping(initial_delay) {
        return;
    }
    for (index, role) in [PiRole::Planner, PiRole::NodeAgent]
        .into_iter()
        .enumerate()
    {
        if index > 0 && !sleep_unless_prewarm_stopping(step_delay) {
            return;
        }
        if !PLANNING_PREWARM_SELECTION.dispatch(ticket, || {
            process_prewarm::request(&config, role, false);
        }) {
            return;
        }
    }
    if !sleep_unless_prewarm_stopping(step_delay) {
        return;
    }
    PLANNING_PREWARM_SELECTION.dispatch(ticket, || {
        crate::native::warm_graph_runtime(PathBuf::from(&config.repository));
    });
}

#[cfg(not(feature = "fixture"))]
pub fn stop_prewarm() {
    PREWARM_SHUTTING_DOWN.store(true, Ordering::SeqCst);
    process_prewarm::shutdown();
    if let Some(pool) = WARM_NODE.get() {
        pool.shutdown();
        if !pool.wait_idle(Duration::from_secs(5)) {
            eprintln!("[Pi^n] Node prewarm shutdown timed out");
        }
    }
}

#[cfg(not(feature = "fixture"))]
pub fn invalidate_prepared_processes() {
    begin_planning_prewarm();
    process_prewarm::invalidate();
}

#[cfg(not(feature = "fixture"))]
fn node_session_file(session_dir: &Path, session_id: &str) -> Result<PathBuf, String> {
    let suffix = format!("_{session_id}.jsonl");
    let files: Vec<_> = fs::read_dir(session_dir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(&suffix))
        .collect();
    if files.len() != 1 {
        return Err("Node session file is missing or ambiguous".into());
    }
    Ok(files[0].path())
}

#[cfg(not(feature = "fixture"))]
fn session_hash(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

#[cfg(not(feature = "fixture"))]
fn startup_session_hash(
    before: &[u8],
    after: &[u8],
    model: &str,
    thinking: &str,
) -> Result<u64, String> {
    let appended = after
        .strip_prefix(before)
        .ok_or("Node session changed during prewarm")?;
    let changes: Vec<Value> = appended
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    if changes.len() > 2
        || changes
            .iter()
            .enumerate()
            .any(|(index, event)| match index {
                0 => {
                    // Provider ids may contain "/" (for example URL-derived
                    // llama.cpp providers), so compare the event's complete
                    // provider/model key instead of splitting the configured
                    // model at its first slash.
                    let provider = event["provider"].as_str().unwrap_or_default();
                    let model_id = event["modelId"].as_str().unwrap_or_default();
                    event["type"] != "model_change"
                        || provider.is_empty()
                        || model_id.is_empty()
                        || format!("{provider}/{model_id}") != model
                }
                1 => event["type"] != "thinking_level_change" || event["thinkingLevel"] != thinking,
                _ => true,
            })
    {
        return Err("Node session had unexpected changes during prewarm".into());
    }
    Ok(session_hash(after))
}

#[cfg(not(feature = "fixture"))]
fn node_key(
    config: &Config,
    cwd: &Path,
    session_dir: &Path,
    session_id: &str,
) -> Result<(NodeKey, u64), String> {
    if config.environment.is_some() {
        return Err("Managed views require a fresh, exact environment binding".into());
    }
    let repo = crate::path_identity::actual_path(Path::new(&config.repository))
        .map_err(|e| e.to_string())?;
    let cwd = crate::path_identity::actual_path(cwd).map_err(|e| e.to_string())?;
    if !crate::path_identity::same_path(&cwd, &repo) {
        return Err("Only source-checkout nodes can be prewarmed".into());
    }
    let session_dir = session_dir.canonicalize().map_err(|e| e.to_string())?;
    let bytes =
        fs::read(node_session_file(&session_dir, session_id)?).map_err(|e| e.to_string())?;
    let model = PiModelConfig::resolve(PiRole::NodeAgent, config);
    Ok((
        (
            cwd,
            session_dir,
            session_id.into(),
            model.model,
            model.thinking.unwrap_or_default(),
            config.repository.clone(),
        ),
        session_hash(&bytes),
    ))
}

/// Keep one idle RPC node for the next turn of a completed serial conversation.
#[cfg(not(feature = "fixture"))]
pub fn warm_node(config: Config, cwd: PathBuf, session_dir: PathBuf, session_id: String) {
    if PREWARM_SHUTTING_DOWN.load(Ordering::SeqCst) {
        return;
    }
    // A Serial conversation that just settled already has its live shell parked
    // in LINGER_POOL. Spawning a second Node.js process for the same session
    // would never be consumed and wastes memory/CPU.
    if resident::has_live_lingering(Path::new(&config.repository), &session_id) {
        return;
    }
    match node_key(&config, &cwd, &session_dir, &session_id) {
        Ok((key, hash)) => {
            WARM_NODE
                .get_or_init(|| Pool::new("Node"))
                .request((key.clone(), hash), move |ticket| {
                    prepare_warm_node(&config, key, hash, &ticket)
                });
        }
        Err(error) => eprintln!("[Pi^n] Node prewarm unavailable: {error}"),
    }
}

#[cfg(not(feature = "fixture"))]
fn prepare_warm_node(
    config: &Config,
    key: NodeKey,
    initial_hash: u64,
    ticket: &Ticket,
) -> Result<((NodeKey, u64), WarmNode), String> {
    if PREWARM_SHUTTING_DOWN.load(Ordering::SeqCst) || ticket.cancelled() {
        return Err("Backend prewarm stopped".into());
    }
    crate::workspace::validate_binding(Path::new(&config.repository))?;
    let session_file = node_session_file(&key.1, &key.2)?;
    let mut command = crate::native::command(PiRole::NodeAgent, &key.0, &key.0)?;
    command.args([
        "--mode",
        "rpc",
        "--no-prompt-templates",
        "--no-themes",
        "--approve",
        "--session-id",
        &key.2,
        "--session-dir",
        key.1.to_str().ok_or("Invalid node session path")?,
    ]);
    if !key.3.is_empty() {
        command.args(["--model", &key.3]);
    }
    if !key.4.is_empty() {
        command.args(["--thinking", &key.4]);
    }
    command
        .env_remove("PI_MODEL")
        .env_remove("PI_THINKING")
        .env_remove("PI_PROVIDER")
        .env_remove("PI_REASONING_LEVEL")
        .env_remove("PI_SESSION_ID")
        .env_remove("PI_SESSION_FILE")
        // A warmed Serial session is not bound from the later launch command.
        // It must never inherit a surrounding feedback node's protocol flag.
        .env_remove("PI_N_FEEDBACK_SOURCE")
        .env("PI_N_MODE", "node")
        .env("PI_N_AGENT_KIND", "serial")
        .env("PI_N_EXECUTION_KIND", "source")
        .env("PI_N_SOURCE_ALIAS", &key.5)
        .env("PI_N_WORKSPACE_ROOT", &key.0)
        .env("PI_N_ORIGINAL_ROOT", &key.0)
        .env(
            "PI_N_SOURCE_CASE_INSENSITIVE",
            if crate::path_identity::case_insensitive_volume(&key.0) {
                "1"
            } else {
                "0"
            },
        );
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let session = key.2.as_str();
    let access = process_control::session_access(session)?;
    let gate = access.lock().map_err(|error| error.to_string())?;
    process_control::check_session_prewarm_start(session)?;
    let before = fs::read(&session_file).map_err(|e| e.to_string())?;
    if ticket.cancelled() || session_hash(&before) != initial_hash {
        return Err("Node session changed before prewarm".into());
    }
    let process = ReadyProcess::start_with_spawn(
        ticket,
        Duration::from_secs(30),
        serde_json::json!({"type":"get_state"}),
        move || {
            process_control::configure_command(&mut command);
            let spawned =
                process_control::with_owner(process_control::SESSION_PREWARM_OWNER, || {
                    process_control::spawn_tracked(&mut command, Some(session))
                });
            drop(gate);
            spawned
        },
    )?;
    let after = fs::read(&session_file).map_err(|error| error.to_string())?;
    let hash = startup_session_hash(&before, &after, &key.3, &key.4)?;
    if PREWARM_SHUTTING_DOWN.load(Ordering::SeqCst) || ticket.cancelled() {
        return Err("Backend prewarm stopped".into());
    }
    let (child, stdout, stderr, tree, startup_output, ready_ms) = process.commit();
    Ok((
        (key, hash),
        WarmNode {
            child,
            stdout,
            stderr,
            tree,
            startup_output,
            ready_ms,
        },
    ))
}

#[cfg(not(feature = "fixture"))]
pub fn invalidate_warm_node() {
    if let Some(pool) = WARM_NODE.get() {
        pool.invalidate();
    }
}

#[cfg(not(feature = "fixture"))]
fn claim_warm_node(
    config: &Config,
    cwd: &Path,
    session_dir: &Path,
    session_id: &str,
) -> Option<WarmNode> {
    let key = node_key(config, cwd, session_dir, session_id).ok()?;
    WARM_NODE.get()?.take_if(&key, |worker| {
        process_control::assign_to_current_owner(&worker.tree).is_ok()
    })
}

pub(crate) struct PendingRpcReply {
    tx: Option<mpsc::Sender<Result<Value, String>>>,
    expires_at: Option<Instant>,
}

impl PendingRpcReply {
    pub(crate) fn channel(tx: mpsc::Sender<Result<Value, String>>) -> Self {
        Self {
            tx: Some(tx),
            expires_at: None,
        }
    }

    fn tracked_until(deadline: Instant) -> Self {
        Self {
            tx: None,
            expires_at: Some(deadline),
        }
    }
}

type PendingRpcReplies = Arc<Mutex<HashMap<String, PendingRpcReply>>>;

#[derive(Clone)]
struct NodeRpc {
    sender: mpsc::Sender<String>,
    pending: PendingRpcReplies,
    instance: String,
    ui: Arc<Mutex<composer::CommandUi>>,
    revision_run_id: Option<String>,
    run_id: Option<String>,
}
static NODE_RPC: OnceLock<Mutex<HashMap<String, NodeRpc>>> = OnceLock::new();

pub fn planner_revision_run_id_for_run(run_id: &str) -> Result<Option<String>, String> {
    let rpc = NODE_RPC
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    rpc.iter()
        .find(|(id, planner)| {
            id.starts_with("planner:") && planner.run_id.as_deref() == Some(run_id)
        })
        .map(|(_, planner)| planner.revision_run_id.clone())
        .ok_or("Planner is no longer accepting messages".into())
}

pub fn steer_planner_for_run(
    run_id: &str,
    instruction: &str,
    images: Option<Vec<crate::model::ImageAttachment>>,
) -> Result<(), String> {
    steer(&planner_for_run(run_id)?, instruction, images)
}

pub fn steer_planner_for_run_nowait(
    run_id: &str,
    instruction: &str,
    images: Option<Vec<crate::model::ImageAttachment>>,
) -> Result<(), String> {
    steer_nowait(&planner_for_run(run_id)?, instruction, images)
}

fn planner_for_run(run_id: &str) -> Result<String, String> {
    let rpc = NODE_RPC
        .get_or_init(Default::default)
        .lock()
        .map_err(|e| e.to_string())?;
    rpc.iter()
        .find(|(id, planner)| {
            id.starts_with("planner:") && planner.run_id.as_deref() == Some(run_id)
        })
        .map(|(id, _)| id.clone())
        .ok_or("Planner is no longer accepting messages".into())
}

/// Acknowledged by Pi's RPC protocol, not merely by a successful pipe write.
/// Tests and protocol probes use this strict form.
pub fn steer(
    execution_id: &str,
    instruction: &str,
    images: Option<Vec<crate::model::ImageAttachment>>,
) -> Result<(), String> {
    send_steer(execution_id, instruction, images, true, None)
}

/// Delivery to a live RPC input, without waiting for the model process to
/// acknowledge. HTTP control must stay responsive while a long tool turn is
/// still running; Pi consumes the queued steer at its next safe boundary.
pub fn steer_nowait(
    execution_id: &str,
    instruction: &str,
    images: Option<Vec<crate::model::ImageAttachment>>,
) -> Result<(), String> {
    send_steer(execution_id, instruction, images, false, None)
}

/// Node/Merger IDs are stripped by the adapter before extension input hooks,
/// then attached to the actual queued message object, not its mutable text.
pub fn steer_node_with_id(
    execution_id: &str,
    instruction: &str,
    images: Option<Vec<crate::model::ImageAttachment>>,
    request_id: &str,
) -> Result<(), String> {
    let transport =
        format!("{instruction}\n\n<pi-n-node-steer-id>{request_id}</pi-n-node-steer-id>");
    send_steer(execution_id, &transport, images, false, Some(request_id))
}

/// The Planner's durable request ID also identifies Pi's asynchronous response.
pub fn steer_planner_for_run_with_id(
    run_id: &str,
    instruction: &str,
    images: Option<Vec<crate::model::ImageAttachment>>,
    request_id: &str,
) -> Result<(), String> {
    send_steer(
        &planner_for_run(run_id)?,
        instruction,
        images,
        false,
        Some(request_id),
    )
}

fn send_steer(
    execution_id: &str,
    instruction: &str,
    images: Option<Vec<crate::model::ImageAttachment>>,
    acknowledge: bool,
    request_id: Option<&str>,
) -> Result<(), String> {
    let id = request_id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    // Insert into `rpc.pending` while still holding `NODE_RPC` so `run_turn`'s
    // exit check (which uses the same `NODE_RPC -> rpc.pending` lock order) can
    // never unregister the session in between lookup and pending registration.
    let (rpc, pending) = {
        let map = NODE_RPC
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| e.to_string())?;
        let rpc = map
            .get(execution_id)
            .cloned()
            .ok_or("Node execution is no longer accepting messages")?;
        // Every asynchronous send keeps the handoff open until Pi responds (bounded
        // by a 10s deadline pruned in run_turn without spawning a waiter thread).
        let pending = if acknowledge {
            let (tx, rx) = mpsc::channel();
            rpc.pending
                .lock()
                .map_err(|e| e.to_string())?
                .insert(id.clone(), PendingRpcReply::channel(tx));
            Some(rx)
        } else {
            rpc.pending.lock().map_err(|e| e.to_string())?.insert(
                id.clone(),
                PendingRpcReply::tracked_until(Instant::now() + Duration::from_secs(10)),
            );
            None
        };
        (rpc, pending)
    };
    let mut command_val = serde_json::json!({"id": id, "type": "prompt", "message": instruction, "streamingBehavior": "steer"});
    if let Some(imgs) = images {
        if !imgs.is_empty() {
            command_val["images"] = crate::model::ImageAttachment::rpc_payload(&imgs);
        }
    }
    let command = command_val.to_string();
    if rpc.sender.send(command).is_err() {
        rpc.pending.lock().map_err(|e| e.to_string())?.remove(&id);
        return Err("Node RPC input closed".into());
    }
    let Some(rx) = pending else {
        return Ok(());
    };
    let result = rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "Node did not acknowledge the steer request".to_string());
    rpc.pending.lock().map_err(|e| e.to_string())?.remove(&id);
    result?.map(|_| ())
}

struct NodeRpcGuard(String);
impl NodeRpcGuard {
    fn disarm(mut self) {
        self.0.clear();
    }
}
impl Drop for NodeRpcGuard {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        if let Ok(mut map) = NODE_RPC.get_or_init(Default::default).lock() {
            if let Some(rpc) = map.remove(&self.0) {
                if let Ok(mut pending) = rpc.pending.lock() {
                    for (_, reply) in pending.drain() {
                        if let Some(tx) = reply.tx {
                            let _ = tx.send(Err(
                                "Pi process ended before acknowledging the request".into(),
                            ));
                        }
                    }
                }
            }
        }
    }
}

/// Ensures a spawned child is terminated and reaped if an early `?` error
/// unwinds `run_pi_with_timeout` before `finish_turn` takes ownership.
struct ChildReaper {
    child: Option<std::process::Child>,
    tree: process_control::ProcessTree,
}

impl ChildReaper {
    fn new(child: std::process::Child, tree: process_control::ProcessTree) -> Self {
        Self {
            child: Some(child),
            tree,
        }
    }

    fn as_mut(&mut self) -> &mut std::process::Child {
        self.child.as_mut().expect("child still owned")
    }

    fn into_inner(mut self) -> std::process::Child {
        self.child.take().expect("child still owned")
    }
}

impl Drop for ChildReaper {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            self.tree.terminate();
            let _ = child.wait();
            self.tree.mark_reaped_if_empty();
        }
    }
}

struct ProcessGuard(process_control::ProcessTree);

impl Drop for ProcessGuard {
    fn drop(&mut self) {
        // Terminate only when this guard is the last owner of the boundary. A
        // held service keeps a clone, and its Job/process group must stay open
        // so the service survives the node agent's exit.
        if self.0.strong_count() <= 1 {
            self.0.terminate();
        }
    }
}

pub fn terminate_all() {
    process_control::terminate_all();
}

pub fn terminate_run(run_id: &str) {
    process_control::terminate_owner(run_id);
}

pub fn terminate_node(run_id: &str, node: &str) {
    process_control::terminate_node(run_id, node);
}

/// Cancel only the active Planner turn. A stopped planning owner
/// also rejects a process that reaches registration after the request.
pub fn stop_planning(run_id: &str) -> Result<(), String> {
    process_control::stop_owner(&process_control::planning_owner(run_id))
}

/// Runtime agent identity, separate from Pi's model/settings role.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AgentKind {
    Serial,
    Node,
}

impl AgentKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Serial => "serial",
            Self::Node => "node",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PiRole {
    Planner,
    NodeAgent,
    Merger,
}

impl PiRole {
    pub fn name(&self) -> &'static str {
        match self {
            PiRole::Planner => "Planner",
            PiRole::NodeAgent => "NodeAgent",
            PiRole::Merger => "Merger",
        }
    }

    pub fn model_env_var(&self) -> &'static str {
        match self {
            PiRole::Planner => "PLANNER_MODEL",
            PiRole::NodeAgent => "NODE_AGENT_MODEL",
            PiRole::Merger => "MERGER_MODEL",
        }
    }

    pub fn thinking_env_var(&self) -> &'static str {
        match self {
            PiRole::Planner => "PLANNER_THINKING",
            PiRole::NodeAgent => "NODE_AGENT_THINKING",
            PiRole::Merger => "MERGER_THINKING",
        }
    }

    pub fn from_mode(mode: Option<&str>) -> Self {
        match mode {
            Some("planner") => PiRole::Planner,
            Some("merger") => PiRole::Merger,
            _ => PiRole::NodeAgent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PiModelConfig {
    pub model: String,
    pub thinking: Option<String>,
}

impl PiModelConfig {
    pub fn resolve(role: PiRole, base_config: &Config) -> Self {
        let key = match role {
            PiRole::Planner => "planner",
            // Merger follows the effective Node Agent profile, including its
            // environment overrides, unless MERGER_MODEL / MERGER_THINKING win.
            PiRole::NodeAgent | PiRole::Merger => "nodeAgent",
        };
        let settings = base_config.role_models.get(key);
        let env_value = |key| {
            std::env::var(key)
                .ok()
                .filter(|value| !value.trim().is_empty())
        };
        let model = env_value(role.model_env_var())
            .or_else(|| {
                if role == PiRole::Merger {
                    env_value(PiRole::NodeAgent.model_env_var())
                } else {
                    None
                }
            })
            .or_else(|| {
                settings
                    .map(|value| value.model.clone())
                    .filter(|value| !value.trim().is_empty())
            })
            .unwrap_or_else(|| base_config.model.clone());
        let thinking = env_value(role.thinking_env_var())
            .or_else(|| {
                if role == PiRole::Merger {
                    env_value(PiRole::NodeAgent.thinking_env_var())
                } else {
                    None
                }
            })
            .or_else(|| settings.and_then(|value| value.thinking_level.clone()))
            .unwrap_or_else(|| base_config.thinking_level.clone());
        Self {
            model: model.trim().into(),
            thinking: Some(thinking),
        }
    }

    pub fn effective_config(&self, base_config: &Config) -> Config {
        let mut cfg = base_config.clone();
        cfg.model = self.model.clone();
        cfg
    }
}

pub struct PiRequest<'request> {
    pub role: PiRole,
    pub config: &'request Config,
    pub cwd: &'request Path,
    pub task: &'request str,
    pub session_dir: &'request Path,
    pub extension: Option<&'request Path>,
    pub tools: Option<&'request str>,
    pub session_id: Option<&'request str>,
    pub extra_args: Vec<&'request str>,
    pub environment: Vec<(&'request str, String)>,
    /// Appended to Pi's default prompt for Merger; replaces it for other roles.
    pub system_prompt: Option<&'request str>,
    pub images: Option<&'request [crate::model::ImageAttachment]>,
}

/// The Planner keeps a fixed base surface (read/bash plus graph tools); the
/// saved setting only decides whether file mutation tools are mounted. The
/// request's tool list is descriptive for the Planner (Pi never receives it as
/// an allowlist), so Config remains the single source of truth here.
fn planner_excluded_tools(write_tools: bool) -> String {
    let mut excluded = vec!["ls", "find", "grep"];
    if !write_tools {
        excluded.extend(["write", "edit"]);
    }
    excluded.join(",")
}

pub fn clean_model_error(error: &str) -> String {
    let trimmed = error.trim();
    if let Some((code, rest)) = trimmed.split_once(':') {
        let rest = rest.trim();
        let code_clean = code.trim();
        if !code_clean.contains('{') && !code_clean.contains('"') {
            if let Ok(value) = serde_json::from_str::<Value>(rest) {
                let extracted = value.get("message").and_then(|m| m.as_str()).or_else(|| {
                    value.get("error").and_then(|e| {
                        e.get("message")
                            .and_then(|m| m.as_str())
                            .or_else(|| e.as_str())
                    })
                });
                if let Some(msg) = extracted {
                    return format!("{}: {}", code_clean, msg.trim());
                }
            }
        }
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        let extracted = value.get("message").and_then(|m| m.as_str()).or_else(|| {
            value.get("error").and_then(|e| {
                e.get("message")
                    .and_then(|m| m.as_str())
                    .or_else(|| e.as_str())
            })
        });
        if let Some(msg) = extracted {
            return msg.trim().to_string();
        }
    }
    trimmed.to_string()
}

fn matching_session_files(
    session_dir: &Path,
    session_id: &str,
) -> std::collections::BTreeSet<PathBuf> {
    let Ok(entries) = fs::read_dir(session_dir) else {
        return Default::default();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "jsonl") || !path.is_file() {
                return None;
            }
            let file = fs::File::open(&path).ok()?;
            let mut header = String::new();
            BufReader::new(file)
                .take(65536)
                .read_line(&mut header)
                .ok()?;
            let value: Value = serde_json::from_str(&header).ok()?;
            (value.get("type").and_then(Value::as_str) == Some("session")
                && value.get("id").and_then(Value::as_str) == Some(session_id))
            .then_some(path)
        })
        .collect()
}

fn remove_stray_blank_sessions(
    session_dir: &Path,
    session_id: &str,
    existing: &std::collections::BTreeSet<PathBuf>,
) {
    for path in matching_session_files(session_dir, session_id) {
        if existing.contains(&path) {
            continue;
        }
        let Ok(file) = fs::File::open(&path) else {
            continue;
        };
        let mut lines = BufReader::new(file).lines();
        let Some(Ok(first)) = lines.next() else {
            continue;
        };
        let is_header = serde_json::from_str::<Value>(&first).is_ok_and(|value| {
            value.get("type").and_then(Value::as_str) == Some("session")
                && value.get("id").and_then(Value::as_str) == Some(session_id)
        });
        if is_header && lines.all(|line| line.is_ok_and(|text| text.trim().is_empty())) {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn run_pi(request: PiRequest<'_>, on_output: impl FnMut(String)) -> Result<String, String> {
    // All roles run until completion or explicit cancellation.
    run_pi_with_timeout(request, on_output, None)
}

fn run_pi_with_timeout(
    mut request: PiRequest<'_>,
    mut on_output: impl FnMut(String),
    timeout: Option<Duration>,
) -> Result<String, String> {
    let launch_started = Instant::now();
    if matches!(request.role, PiRole::NodeAgent | PiRole::Merger)
        && !request
            .environment
            .iter()
            .any(|(key, _)| *key == "PI_N_ACTIVE_RUN_ID")
    {
        let database = request
            .session_dir
            .parent()
            .and_then(Path::parent)
            .map(|root| root.join("events.sqlite"));
        if let Some(database) = database.filter(|path| path.is_file()) {
            let id = request
                .environment
                .iter()
                .find(|(key, _)| *key == "PI_N_NODE_EXECUTION_ID")
                .map(|(_, id)| id.as_str())
                .or(request.session_id)
                .ok_or("Missing execution identity for Pi session")?;
            let run = crate::store::Store::open_reader(&database)?
                .run_for_execution(id)?
                .ok_or("Missing Run ownership for Pi session")?;
            request.environment.push(("PI_N_ACTIVE_RUN_ID", run));
        } else if !cfg!(feature = "fixture") {
            return Err("Missing Run database for Pi session".into());
        }
    }
    let config = request.config;
    #[cfg(not(feature = "fixture"))]
    crate::workspace::validate_binding(Path::new(&config.repository))?;
    fs::create_dir_all(request.session_dir).map_err(|error| error.to_string())?;
    let existing_sessions = request
        .session_id
        .map(|id| matching_session_files(request.session_dir, id))
        .unwrap_or_default();
    let resuming_existing_session = !existing_sessions.is_empty();
    #[cfg(not(feature = "fixture"))]
    if resuming_existing_session {
        crate::session_branch::validate_session_format(
            request.session_dir,
            request.session_id.ok_or("Missing Pi session identity")?,
        )?;
    }
    let writer_session = if request.role == PiRole::NodeAgent {
        request.session_id
    } else {
        None
    };
    let access = writer_session.map(process_control::session_access).transpose()?;
    let gate = access
        .as_ref()
        .map(|gate| gate.lock().map_err(|error| error.to_string()))
        .transpose()?;
    process_control::check_current_owner_stop()?;
    if let Some(session) = writer_session {
        process_control::check_session_writer_stop(session)?;
    }
    // Source-native conversations stay resident: reuse a parked shell for this
    // session before any cold launch. Graph node agents are never parked, so
    // this is a miss for them.
    #[cfg(not(feature = "fixture"))]
    if let Some(host) = claim_matching_serial(&request) {
        if let Some(session) = writer_session {
            if let Err(error) =
                process_control::drain_session_prewarm(session, Duration::from_secs(2))
            {
                host.retire();
                return Err(error);
            }
        }
        drop(gate); // This host remains registered to the session across both owners.
        return run_resumed(host, &request, on_output, timeout, launch_started);
    }
    // Production always runs the pinned, Pi^n-owned entrypoint. Persisted
    // legacy command fields cannot select a different engine implementation.
    #[cfg(not(feature = "fixture"))]
    let planner_workspaces = if request.role == PiRole::Planner {
        let targets = request
            .environment
            .iter()
            .find(|(key, _)| *key == "PI_N_PLANNER_WORKSPACES")
            .map(|(_, value)| serde_json::from_str::<serde_json::Value>(value))
            .transpose()
            .map_err(|e| e.to_string())?;
        targets
            .as_ref()
            .and_then(|value| {
                if value
                    .get("__piNWorkspaceCatalog")
                    .and_then(serde_json::Value::as_u64)
                    == Some(1)
                {
                    value.get("targets").and_then(serde_json::Value::as_object)
                } else {
                    value.as_object()
                }
            })
            .into_iter()
            .flat_map(|targets| targets.values())
            .filter_map(|target| {
                target
                    .get("workspace")
                    .and_then(serde_json::Value::as_str)
                    .map(PathBuf::from)
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    #[cfg(not(feature = "fixture"))]
    let data_root = crate::workspace::data_root();
    #[cfg(all(not(feature = "fixture"), any(target_os = "macos", target_os = "linux")))]
    let read_only_data = {
        let needs_sandbox = !is_source_native_agent(&request)
            && request.role != PiRole::Planner
            && !crate::path_identity::actual_path(Path::new(&config.repository))
                .ok()
                .zip(crate::path_identity::actual_path(request.cwd).ok())
                .is_some_and(|(source, current)| {
                    crate::path_identity::same_path(&source, &current)
                });
        let active_run = needs_sandbox
            .then(|| {
                request
                    .environment
                    .iter()
                    .find(|(key, _)| *key == "PI_N_ACTIVE_RUN_ID")
                    .map(|(_, id)| id.as_str())
            })
            .flatten();
        if let Some(run_id) = active_run {
            let db = data_root.join("events.sqlite");
            let needs_store = data_root.join(crate::attachment_inputs::BUCKET).is_dir() && db.is_file();
            let store = needs_store
                .then(|| crate::store::Store::open_reader(&db))
                .transpose()?;
            let mut dirs = crate::attachment_inputs::read_only_directories_for_run(
                &data_root,
                run_id,
                store.as_ref(),
            )?;
            dirs.extend(crate::server::ambient_hooks::run_script_directories(
                &data_root, run_id, &config.repository,
            )?);
            dirs
        } else {
            Vec::new()
        }
    };
    #[cfg(all(
        not(feature = "fixture"),
        not(any(target_os = "macos", target_os = "linux"))
    ))]
    let read_only_data: Vec<PathBuf> = Vec::new();
    #[cfg(not(feature = "fixture"))]
    let mut command = crate::native::execution_command_scoped(
        request.role,
        Path::new(&config.repository),
        request.cwd,
        &data_root,
        request.session_dir,
        &planner_workspaces,
        &read_only_data,
    )?;
    // Process substitution is exclusively a test capability.
    #[cfg(feature = "fixture")]
    let mut command = {
        #[cfg(windows)]
        let executable = if config.pi_command == "/bin/sh" {
            // Fixture shell scripts need Git for Windows' sh.exe. The POSIX
            // /bin/sh path is not a Windows executable path, even in Git Bash.
            let output = Command::new(crate::native::trusted_git()?)
                .arg("--exec-path")
                .output()
                .map_err(|error| format!("Cannot locate Git for Windows shell: {error}"))?;
            if !output.status.success() {
                return Err("Cannot locate Git for Windows shell".into());
            }
            let exec_dir = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
            let root = exec_dir
                .ancestors()
                .nth(3)
                .ok_or("Invalid Git for Windows install path")?;
            let shell = root.join("bin/sh.exe");
            if !shell.is_file() {
                return Err(format!(
                    "Git for Windows shell is missing: {}",
                    shell.display()
                ));
            }
            shell
        } else {
            PathBuf::from(&config.pi_command)
        };
        #[cfg(not(windows))]
        let executable = &config.pi_command;
        let mut command = Command::new(executable);
        command.args(&config.pi_args);
        command
    };
    // Node Agents working directly in the source preserve host temp variables;
    // private Graph/Planner sessions remain bound to their owned session temp.
    if !is_source_native_agent(&request) {
        crate::native::bind_process_paths(&mut command, request.session_dir);
    }
    // Fixture tests opt in with an explicit marker; existing print-mode fixtures
    // retain their original protocol.
    // RPC's stdin-EOF shutdown exits promptly after agent_settled. Print mode
    // can keep Node's provider handles alive for seconds after the route text.
    let rpc_agent = !cfg!(feature = "fixture")
        || request
            .environment
            .iter()
            .any(|(key, value)| *key == "PI_N_TEST_NODE_RPC" && value == "1");
    command.args([
        "--mode",
        if rpc_agent { "rpc" } else { "json" },
        "--no-prompt-templates",
        "--no-themes",
    ]);
    if !rpc_agent {
        command.arg("--print");
    }
    if request.role == PiRole::NodeAgent {
        command.arg("--approve");
    } else if request.role == PiRole::Planner {
        command.arg("--no-approve");
    } else {
        // Continuity applies to Merger as an exception, so do not pass --no-extensions here.
        // User extensions/MCP/skills remain excluded at the host launcher boundary.
        command.args(["--no-skills", "--no-approve"]);
    }
    // An allowlist would also hide tools contributed by user extensions/MCP.
    // Retain the Planner's base surface while allowing extension tools, and
    // withhold write/edit when the saved settings disable file mutations.
    if request.role == PiRole::Planner {
        let excluded = planner_excluded_tools(config.planner_write_tools);
        command.args(["--exclude-tools", excluded.as_str()]);
    }
    match request.tools {
        Some(tools) if tools.trim().is_empty() => {
            command.arg("--no-tools");
        }
        Some(tools) if request.role != PiRole::Planner => {
            command.args(["--tools", tools]);
        }
        _ => {}
    }
    if let Some(_extension) = request.extension {
        #[cfg(feature = "fixture")]
        let extension = _extension.to_str().ok_or("Invalid extension path")?;
        #[cfg(not(feature = "fixture"))]
        let extension_path = {
            if request.role != PiRole::Planner {
                return Err("Only the Pi^n-owned Planner extension may be injected".into());
            }
            let bundled = crate::native::installation_root().join("backend/resources/planner.ts");
            if bundled.is_file() {
                bundled
            } else {
                // Packaged/desktop distributions embed planner.ts in the binary
                // when backend/resources is not shipped alongside resources.
                let session_extension = request.session_dir.join("pi-n-planner.ts");
                crate::path_safety::write_file_no_follow(
                    &session_extension,
                    include_str!("../resources/planner.ts").as_bytes(),
                )?;
                session_extension
            }
        };
        #[cfg(not(feature = "fixture"))]
        let extension = extension_path
            .to_str()
            .ok_or("Invalid Planner extension path")?;
        command.args(["--extension", extension, "--no-context-files"]);
    }
    if !config.model.trim().is_empty() {
        command.args(["--model", config.model.as_str()]);
    }
    if let Some(session_id) = request.session_id {
        command.args(["--session-id", session_id]);
    }
    if !request.extra_args.is_empty() {
        command.args(&request.extra_args);
    }
    if let Some(system_prompt) = request.system_prompt {
        let prompt_path = if Path::new(system_prompt).is_file() {
            PathBuf::from(system_prompt)
        } else {
            let path = request.session_dir.join("system-prompt.md");
            crate::path_safety::write_file_no_follow(&path, system_prompt.as_bytes())?;
            path
        };
        command
            .arg(if request.role == PiRole::Merger {
                "--append-system-prompt"
            } else {
                "--system-prompt"
            })
            .arg(crate::native::host_path(&prompt_path));
    }
    let session_dir = request.session_dir;
    command
        .arg("--session-dir")
        .arg(crate::native::host_path(session_dir))
        .current_dir(crate::native::host_path(request.cwd))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Strip external Pi environment variables so child Pi instances
    // are completely isolated from outer Pi CLI sessions or shell exports.
    command.env_remove("PI_MODEL");
    command.env_remove("PI_THINKING");
    command.env_remove("PI_PROVIDER");
    command.env_remove("PI_REASONING_LEVEL");
    command.env_remove("PI_SESSION_ID");
    command.env_remove("PI_SESSION_FILE");
    crate::native::clear_git_environment(&mut command);
    // Only the current request may identify its agent. Never inherit a parent's
    // Serial/Node selection into Planner or unrelated Node work.
    command.env_remove("PI_N_AGENT_KIND");
    // Only an explicit per-turn binding may activate the feedback protocol.
    command.env_remove("PI_N_FEEDBACK_SOURCE");
    command.env_remove("PI_N_FEEDBACK_ENABLED");
    for (key, value) in &request.environment {
        command.env(key, value);
    }
    // Never pass a node label, even when Pi^n was started inside another
    // execution or a role-specific request accidentally includes one.
    command.env_remove("PI_N_NODE_NAME");
    #[cfg(not(feature = "fixture"))]
    if !crate::path_identity::same_path(request.cwd, Path::new(&config.repository)) {
        // Git environment cleanup above must not erase the external project
        // configuration binding or let a caller restore in-project runtime HOME.
        crate::native::bind_workspace_state(&mut command, request.cwd)?;
    }
    // Runtime-owned bytecode policy. Applied after caller-supplied bindings so a
    // project/launch variable cannot re-enable interpreter caches inside the
    // project tree that `stage_scoped` will then force-collect into Git.
    command.env("PYTHONDONTWRITEBYTECODE", "1");
    // The host owns the instance identity. Never inherit another agent's role
    // or directory mapping from the parent process or role-specific overrides.
    command.env(
        "PI_N_MODE",
        match request.role {
            PiRole::Planner => "planner",
            PiRole::NodeAgent => "node",
            PiRole::Merger => "merger",
        },
    );
    if request.role == PiRole::Planner
        || (request.role == PiRole::NodeAgent && request_agent_kind(&request) == Some("node"))
    {
        command.env(
            "PI_N_ISOLATE_PARALLEL_NODES",
            config.isolate_parallel_nodes.to_string(),
        );
    } else {
        command.env_remove("PI_N_ISOLATE_PARALLEL_NODES");
    }
    if request.role == PiRole::Planner {
        command.env(
            "PI_N_FEEDBACK_ENABLED",
            config.feedback_enabled.to_string(),
        );
        // The workspace extension owns its tool registration, so it must see
        // the same decision that produced --exclude-tools above.
        command.env(
            "PI_N_PLANNER_WRITE_TOOLS",
            if config.planner_write_tools {
                "true"
            } else {
                "false"
            },
        );
    }
    #[cfg(not(feature = "fixture"))]
    {
        let graph = !crate::path_identity::same_path(
            &request.cwd.canonicalize().map_err(|e| e.to_string())?,
            &Path::new(&config.repository)
                .canonicalize()
                .map_err(|e| e.to_string())?,
        );
        command.env(
            "PI_N_EXECUTION_KIND",
            if graph { "graph" } else { "source" },
        );
        command.env("PI_N_SOURCE_ALIAS", &config.repository);
    }
    command.env(
        "PI_N_WORKSPACE_ROOT",
        crate::path_identity::actual_path(request.cwd)
            .or_else(|_| request.cwd.canonicalize().map_err(|error| error.to_string()))?,
    );
    let original_path = Path::new(if config.repository.trim().is_empty() {
        request.cwd.as_os_str()
    } else {
        config.repository.as_ref()
    });
    let original_root = crate::path_identity::actual_path(original_path)
        .or_else(|_| original_path.canonicalize().map_err(|error| error.to_string()))?;
    command.env(
        "PI_N_SOURCE_CASE_INSENSITIVE",
        if crate::path_identity::case_insensitive_volume(&original_root) {
            "1"
        } else {
            "0"
        },
    );
    command.env("PI_N_ORIGINAL_ROOT", original_root);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.env_remove("PI_N_LAUNCH_BINDING");
    // Node Agents and publication/Git Mergers use the same validated native
    // launch boundary when a managed environment is available.
    let managed = matches!(request.role, PiRole::NodeAgent | PiRole::Merger)
        && config.environment.is_some()
        && request
            .environment
            .iter()
            .any(|(key, _)| *key == "PI_N_ENVIRONMENT_DATA")
        && request
            .environment
            .iter()
            .any(|(key, _)| *key == "PI_N_NODE_EXECUTION_ID");
    if managed {
        let environment = config
            .environment
            .as_ref()
            .ok_or("Missing managed launch policy")?;
        let data = request
            .environment
            .iter()
            .find(|(key, _)| *key == "PI_N_ENVIRONMENT_DATA")
            .map(|(_, value)| PathBuf::from(value))
            .ok_or("Missing environment data binding")?;
        let execution = request
            .environment
            .iter()
            .find(|(key, _)| *key == "PI_N_NODE_EXECUTION_ID")
            .map(|(_, value)| value.as_str())
            .ok_or("Missing managed execution identity")?;
        let run = request
            .cwd
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .ok_or("Missing native Run layout")?;
        let store = crate::environment::Environments::new(&data, run, environment)?;
        // The owning native writer validated live/stored bytes during prepare.
        // Bind that sealed generation; do not hash the whole environment again.
        let input = store.load_record_metadata(execution, "before")?;
        crate::environment::bind_command(
            &mut command,
            &data,
            run,
            environment,
            &input,
            request.cwd,
            session_dir,
        )?;
    }
    process_control::configure_command(&mut command);
    let started = Instant::now();
    let launch_resource_generation = current_resource_generation();
    #[cfg(not(feature = "fixture"))]
    let warm_node = (request.role == PiRole::NodeAgent
        && request.extension.is_none()
        && request.tools.is_none()
        && request.system_prompt.is_none()
        && request.session_id.is_some()
        && request.extra_args.iter().all(|arg| {
            matches!(
                *arg,
                "--thinking" | "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            )
        }))
    .then(|| {
        claim_warm_node(
            config,
            request.cwd,
            request.session_dir,
            request.session_id.unwrap(),
        )
    })
    .flatten();
    #[cfg(not(feature = "fixture"))]
    if let Some(session) = writer_session {
        // A claimed host has already moved to this execution's owner. On a
        // miss, terminate and confirm even a prewarm still inside its probe.
        process_control::drain_session_prewarm(session, Duration::from_secs(2))?;
        invalidate_warm_node();
    }
    #[cfg(not(feature = "fixture"))]
    let source_role = !managed
        && request.role != PiRole::Merger
        && request.cwd.canonicalize().ok().is_some_and(|cwd| {
            Path::new(&config.repository)
                .canonicalize()
                .ok()
                .is_some_and(|repository| crate::path_identity::same_path(&cwd, &repository))
        });
    #[cfg(feature = "fixture")]
    let source_role = false;
    #[cfg(not(feature = "fixture"))]
    let prepared = if warm_node.is_none() && source_role {
        process_prewarm::claim(config, request.role, request.cwd)
    } else {
        None
    };
    #[cfg(not(feature = "fixture"))]
    if source_role {
        process_prewarm::request(config, request.role, false);
    }
    let launch_preparation_ms = launch_started.elapsed().as_millis();
    #[cfg(not(feature = "fixture"))]
    let (prepared, task_binding_ms) = if let Some(process) = prepared {
        if let Some(session) = writer_session {
            process.bind_session_writer(session)?;
        }
        match process_prewarm::bind(process, request.role, &command) {
            Ok((process, elapsed)) => (Some(process), Some(elapsed)),
            Err(error) => {
                process_control::check_current_owner_stop()?;
                eprintln!("[Pi^n] Prewarm bind failed, falling back to cold launch: {error}");
                (None, None::<u128>)
            }
        }
    } else {
        (None, None::<u128>)
    };
    #[cfg(not(feature = "fixture"))]
    let prewarm_stage = if warm_node.is_some() {
        "session"
    } else if prepared.is_some() {
        "process"
    } else {
        "cold"
    };
    #[cfg(not(feature = "fixture"))]
    let warm_startup_output = warm_node
        .as_ref()
        .map(|worker| worker.startup_output.clone())
        .or_else(|| {
            prepared
                .as_ref()
                .map(|worker| worker.startup_output.clone())
        })
        .unwrap_or_default();
    #[cfg(not(feature = "fixture"))]
    let prewarm_ready_ms = warm_node
        .as_ref()
        .map(|worker| worker.ready_ms)
        .or_else(|| prepared.as_ref().map(|worker| worker.ready_ms));
    #[cfg(feature = "fixture")]
    let (prewarm_ready_ms, task_binding_ms, prewarm_stage) = (None::<u128>, None::<u128>, "cold");
    #[cfg(not(feature = "fixture"))]
    let prewarmed = warm_node.is_some() || prepared.is_some();
    #[cfg(not(feature = "fixture"))]
    let (child, stdout, prewarmed_stderr, process_tree) = if let Some(worker) = warm_node {
        (worker.child, worker.stdout, worker.stderr, worker.tree)
    } else if let Some(process) = prepared {
        let (child, stdout, stderr, tree, _, _) = process.commit();
        (child, stdout, stderr, tree)
    } else {
        if let Some(session) = writer_session {
            process_control::check_session_writer_stop(session)?;
        }
        let (mut child, tree) = process_control::spawn_tracked(&mut command, writer_session)?;
        let stdout = BufReader::new(child.stdout.take().ok_or("Pi stdout unavailable")?);
        (child, stdout, None, tree)
    };
    #[cfg(feature = "fixture")]
    let (child, stdout, prewarmed_stderr, process_tree) = {
        let (mut child, tree) = process_control::spawn_tracked(&mut command, writer_session)?;
        let stdout = BufReader::new(child.stdout.take().ok_or("Pi stdout unavailable")?);
        (child, stdout, None::<()>, tree)
    };
    drop(gate);
    let _guard = ProcessGuard(process_tree.clone());
    let mut child = ChildReaper::new(child, process_tree.clone());
    #[cfg(feature = "fixture")]
    let prewarmed = false;
    on_output(format!(
        "{}\n",
        serde_json::json!({"type":"pi_n_process_started", "pid":child.as_mut().id(), "sessionId":request.session_id, "cwd":request.cwd, "prewarmed":prewarmed, "prewarmStage":prewarm_stage, "prewarmReadyMs":prewarm_ready_ms, "taskBindingMs":task_binding_ms, "launchPreparationMs":launch_preparation_ms, "timestamp":crate::model::now()})
    ));
    #[cfg(not(feature = "fixture"))]
    for line in warm_startup_output {
        on_output(line);
    }
    let mut stdin = child.as_mut().stdin.take().ok_or("Pi stdin unavailable")?;
    let (input_sender, input_receiver) = mpsc::channel::<Result<(), std::io::Error>>();
    let mut rpc_sender = None;
    let mut rpc_guard = None;
    let mut rpc_pending = None;
    let rpc_ui = Arc::new(Mutex::new(composer::CommandUi::default()));
    let initial_rpc_id = uuid::Uuid::new_v4().to_string();
    if rpc_agent {
        let run_id = if request.role == PiRole::Planner {
            request
                .environment
                .iter()
                .find(|(key, _)| *key == "PI_N_ACTIVE_RUN_ID")
                .map(|(_, id)| id.clone())
                .filter(|id| !id.is_empty())
        } else {
            None
        };
        let id = if request.role == PiRole::Planner {
            // Manual Graph revisions keep their session at planner-sessions/<runId>;
            // its parent name is shared by every Run. Use the Run ID, or the
            // full session path when called without one (e.g. fixture tests).
            let identity = run_id
                .clone()
                .unwrap_or_else(|| request.session_dir.to_string_lossy().into_owned());
            format!("planner:{identity}")
        } else {
            request
                .environment
                .iter()
                .find(|(key, _)| *key == "PI_N_NODE_EXECUTION_ID")
                .map(|(_, value)| value.clone())
                .or_else(|| {
                    request
                        .session_dir
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .ok_or("Missing execution identity")?
        };
        let (tx, rx) = mpsc::channel::<String>();
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let revision_run_id = if request.role == PiRole::Planner {
            request
                .environment
                .iter()
                .find(|(key, _)| *key == "PI_N_PLANNER_RUN_ID")
                .map(|(_, id)| id.clone())
                .filter(|id| !id.is_empty())
        } else {
            None
        };
        NODE_RPC
            .get_or_init(Default::default)
            .lock()
            .map_err(|e| e.to_string())?
            .insert(
                id.clone(),
                NodeRpc {
                    sender: tx.clone(),
                    pending: pending.clone(),
                    instance: uuid::Uuid::new_v4().to_string(),
                    ui: rpc_ui.clone(),
                    revision_run_id,
                    run_id,
                },
            );
        rpc_guard = Some(NodeRpcGuard(id));
        rpc_pending = Some(pending);
        let mut initial_val =
            serde_json::json!({"id": initial_rpc_id, "type": "prompt", "message": request.task});
        if let Some(imgs) = request.images {
            if !imgs.is_empty() {
                initial_val["images"] = crate::model::ImageAttachment::rpc_payload(imgs);
            }
        }
        let initial = initial_val.to_string();
        tx.send(initial).map_err(|e| e.to_string())?;
        rpc_sender = Some(tx);
        thread::spawn(move || {
            for command in rx {
                if let Err(error) = writeln!(stdin, "{command}").and_then(|_| stdin.flush()) {
                    let _ = input_sender.send(Err(error));
                    break;
                }
            }
            // Closing stdin asks RPC Pi to shut down cleanly after agent_end.
        });
    } else {
        let task = request.task.as_bytes().to_vec();
        // Large tasks can fill the pipe before an unresponsive child reads stdin.
        thread::spawn(move || {
            let _ = input_sender.send(stdin.write_all(&task));
        });
    }
    let parked = Arc::new(AtomicBool::new(false));
    #[cfg(not(feature = "fixture"))]
    let keep_draining =
        source_role && (request.role == PiRole::Planner || serial_linger_key(&request).is_some());
    #[cfg(feature = "fixture")]
    let keep_draining = source_role && request.role == PiRole::Planner;
    #[cfg(not(feature = "fixture"))]
    let receiver = if let Some(forwarder) = prewarmed_stderr {
        process_output_channels_with_forwarder(
            stdout,
            forwarder,
            Arc::clone(&parked),
            keep_draining,
        )
    } else {
        let stderr = child.as_mut().stderr.take().ok_or("Pi stderr unavailable")?;
        process_output_channels(stdout, stderr, Arc::clone(&parked), keep_draining)
    };
    #[cfg(feature = "fixture")]
    let receiver = {
        let _ = prewarmed_stderr;
        let stderr = child.as_mut().stderr.take().ok_or("Pi stderr unavailable")?;
        process_output_channels(stdout, stderr, Arc::clone(&parked), keep_draining)
    };
    let mut channels = SessionChannels {
        receiver,
        input_receiver,
        rpc_sender,
        rpc_pending,
        rpc_ui,
        parked,
    };
    let outcome = run_turn(
        &request,
        rpc_agent,
        rpc_agent && !cfg!(feature = "fixture"),
        resuming_existing_session,
        &initial_rpc_id,
        timeout,
        started,
        &process_tree,
        child.as_mut(),
        &mut channels,
        &mut rpc_guard,
        source_write_tracker(&request),
        &mut on_output,
    )?;
    let result = finish_turn(
        &request,
        &mut on_output,
        timeout,
        started,
        child.into_inner(),
        process_tree,
        channels,
        rpc_guard,
        outcome,
        managed,
        source_role,
        launch_resource_generation,
    );
    if let (Some(session_id), Err(error)) = (request.session_id, &result) {
        if resuming_existing_session && error.contains("failed to resume the existing session") {
            remove_stray_blank_sessions(request.session_dir, session_id, &existing_sessions);
        }
    }
    result
}

fn process_output_channels(
    stdout: impl Read + Send + 'static,
    stderr: impl Read + Send + 'static,
    parked: Arc<AtomicBool>,
    keep_draining: bool,
) -> mpsc::Receiver<(bool, String)> {
    let (sender, receiver) = mpsc::channel();
    let error_sender = sender.clone();
    let stdout_parked = Arc::clone(&parked);
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        for line in reader.by_ref().lines() {
            let text = line.unwrap_or_else(|error| error.to_string());
            if stdout_parked.load(Ordering::Acquire) {
                continue;
            }
            if sender.send((false, text)).is_err() {
                break;
            }
        }
        // Held Planner services inherit these pipes. Keep consuming after the
        // turn's receiver closes so logging cannot kill them with a broken pipe.
        if keep_draining {
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        }
    });
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        for line in reader.by_ref().lines() {
            let text = line.unwrap_or_else(|error| error.to_string());
            if parked.load(Ordering::Acquire) {
                continue;
            }
            if error_sender.send((true, text)).is_err() {
                break;
            }
        }
        if keep_draining {
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        }
    });
    receiver
}

#[cfg(not(feature = "fixture"))]
fn process_output_channels_with_forwarder(
    stdout: impl Read + Send + 'static,
    stderr: prewarm::StderrForwarder,
    parked: Arc<AtomicBool>,
    keep_draining: bool,
) -> mpsc::Receiver<(bool, String)> {
    let (sender, receiver) = mpsc::channel();
    stderr.attach_live(sender.clone(), Arc::clone(&parked));
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        for line in reader.by_ref().lines() {
            let text = line.unwrap_or_else(|error| error.to_string());
            if parked.load(Ordering::Acquire) {
                continue;
            }
            if sender.send((false, text)).is_err() {
                break;
            }
        }
        if keep_draining {
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        }
    });
    receiver
}

struct SessionChannels {
    receiver: mpsc::Receiver<(bool, String)>,
    input_receiver: mpsc::Receiver<Result<(), std::io::Error>>,
    rpc_sender: Option<mpsc::Sender<String>>,
    rpc_pending: Option<PendingRpcReplies>,
    rpc_ui: Arc<Mutex<composer::CommandUi>>,
    #[cfg_attr(feature = "fixture", allow(dead_code))]
    parked: Arc<AtomicBool>,
}

struct TurnOutcome {
    final_text: String,
    agent_error: Option<String>,
    input_error: Option<std::io::Error>,
    timed_out: bool,
    settled: bool,
    stderr_tail: String,
    stderr_lines: Vec<String>,
    raw_stdout_lines: Vec<String>,
    first_output_ms: Option<u128>,
    #[cfg(not(feature = "fixture"))]
    visited_private_workspace: bool,
}

fn source_write_tracker(request: &PiRequest<'_>) -> Option<source_write_gate::SourceWriteTracker> {
    if !matches!(request.role, PiRole::NodeAgent | PiRole::Planner)
        || request.config.repository.is_empty()
    {
        return None;
    }
    let repository = Path::new(&request.config.repository);
    if !crate::path_identity::same_path(request.cwd, repository) {
        return None;
    }
    let run_id = request
        .environment
        .iter()
        .find(|(key, _)| *key == "PI_N_ACTIVE_RUN_ID")
        .map(|(_, value)| value.as_str());
    Some(source_write_gate::SourceWriteTracker::new(repository, run_id))
}

#[allow(clippy::too_many_arguments)]
fn run_turn(
    request: &PiRequest<'_>,
    rpc_agent: bool,
    report_context: bool,
    resuming_existing_session: bool,
    initial_rpc_id: &str,
    timeout: Option<Duration>,
    started: Instant,
    process_tree: &process_control::ProcessTree,
    child: &mut std::process::Child,
    channels: &mut SessionChannels,
    rpc_guard: &mut Option<NodeRpcGuard>,
    mut source_write_tracker: Option<source_write_gate::SourceWriteTracker>,
    on_output: &mut impl FnMut(String),
) -> Result<TurnOutcome, String> {
    let mut input_error = None;
    let mut final_text = String::new();
    let mut agent_error = None;
    let mut stderr_tail = String::new();
    let mut stderr_lines = Vec::<String>::new();
    let mut raw_stdout_lines = Vec::<String>::new();
    let mut exited_at = None;
    let mut timed_out = false;
    let mut agent_ended = None::<Instant>;
    let mut first_output_ms = None;
    #[cfg(not(feature = "fixture"))]
    let mut visited_private_workspace = false;
    let mut file_evidence = (rpc_agent && is_source_native_agent(request))
        .then(|| file_evidence::EvidenceBridge::new(request.cwd.to_owned()));
    let mut tool_output = tool_output::ToolOutputProjection::default();
    let mut output_buffer = output_buffer::OutputBuffer::default();
    let mut context_stats = context_stats::ContextStats::new(report_context);
    context_stats.changed(channels.rpc_sender.as_ref());
    let mut last_ui_expire = Instant::now();
    loop {
        if let Some(sender) = &channels.rpc_sender {
            if last_ui_expire.elapsed() >= Duration::from_millis(100) {
                last_ui_expire = Instant::now();
                if let Ok(mut ui) = channels.rpc_ui.lock() {
                    ui.expire(sender);
                }
            }
        }
        output_buffer.flush_due(&mut *on_output)?;
        // Planners and nodes need a brief steer handoff window after settling.
        let handoff = Duration::from_millis(500);
        if rpc_agent && agent_ended.is_some_and(|t| t.elapsed() > handoff) {
            // Allow the final Pi projection to arrive, but never let an
            // unsupported or stalled stats request hold a settled process.
            let stats_done = !context_stats.waiting()
                || agent_ended.is_some_and(|t| t.elapsed() > handoff + Duration::from_secs(1));
            if stats_done {
                // Atomically check `rpc_pending` and unregister `NODE_RPC` under
                // the `NODE_RPC` lock so no steer can be accepted after we decide
                // to exit `run_turn`.
                let mut rpc_map = NODE_RPC
                    .get_or_init(Default::default)
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let pending_empty = channels.rpc_pending.as_ref().is_none_or(|p| {
                    p.lock().is_ok_and(|mut p| {
                        let now = Instant::now();
                        p.retain(|_, entry| entry.expires_at.is_none_or(|deadline| now < deadline));
                        p.is_empty()
                    })
                });
                if pending_empty {
                    if let Some(guard) = rpc_guard.take() {
                        rpc_map.remove(&guard.0);
                        guard.disarm();
                    }
                    drop(rpc_map);
                    break;
                }
            }
        }
        // Check even while output is arriving: a noisy child can also hang.
        if timeout.is_some_and(|limit| started.elapsed() >= limit) {
            timed_out = true;
            process_tree.terminate();
            let _ = child.kill();
            break;
        }
        if let Ok(Err(error)) = channels.input_receiver.try_recv() {
            input_error = Some(error);
        }
        match channels.receiver.recv_timeout(output_buffer.wait_timeout()) {
            Ok((is_error, line)) => {
                if is_error {
                    if line.contains("No project session found with id")
                        && line.contains("creating a new session with that id")
                    {
                        if resuming_existing_session {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                stderr_lines.push(trimmed.to_string());
                            }
                            stderr_tail = line.clone();
                            output_buffer.flush(&mut *on_output)?;
                            on_output(format!("[stderr] {line}\n"));
                            agent_error = Some(
                                "Pi failed to resume the existing session and attempted to create a new session without prior context".into(),
                            );
                            process_tree.terminate();
                            let _ = child.kill();
                            break;
                        }
                        continue;
                    }
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        if stderr_lines.len() >= 512 {
                            stderr_lines.drain(..256);
                        }
                        stderr_lines.push(trimmed.to_string());
                    }
                    stderr_tail = line.clone();
                    output_buffer.flush(&mut *on_output)?;
                    on_output(format!("[stderr] {line}\n"));
                    continue;
                }
                first_output_ms.get_or_insert_with(|| started.elapsed().as_millis());
                let mut event = serde_json::from_str::<Value>(&line).ok();
                if event.is_none() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        if raw_stdout_lines.len() >= 512 {
                            raw_stdout_lines.drain(..256);
                        }
                        raw_stdout_lines.push(trimmed.to_string());
                    }
                }
                if let Some(current) = event.as_ref() {
                    if file_evidence::handle_request(file_evidence.as_mut(), current, channels.rpc_sender.as_ref()) {
                        continue;
                    }
                    if let Some(response) =
                        context_stats.response(current, channels.rpc_sender.as_ref())
                    {
                        // Do not persist Pi's entire session stats/cost payload.
                        let Some(response) = response else { continue };
                        event = Some(response);
                    } else {
                        context_stats.observe(current, channels.rpc_sender.as_ref());
                    }
                }
                if let Some(event) = event.as_ref() {
                    if let Some(tracker) = source_write_tracker.as_mut() {
                        tracker.observe_event(event);
                    }
                    match event["type"].as_str().unwrap_or_default() {
                        "agent_start" | "turn_start" if rpc_agent => agent_ended = None,
                        "agent_settled" if rpc_agent => agent_ended = Some(Instant::now()),
                        "extension_ui_request" | "extension_error" if rpc_agent => {
                            if let Some(sender) = &channels.rpc_sender {
                                if let Ok(mut ui) = channels.rpc_ui.lock() {
                                    ui.push(event.clone(), sender);
                                }
                            }
                            // Dialog inputs and command-handler errors can echo
                            // secrets. Keep those ephemeral; ordinary lifecycle
                            // hook errors must reach live/replayed transcripts
                            // even when no composer command is polling.
                            if event["type"] == "extension_ui_request"
                                || event["event"] == "command"
                            {
                                continue;
                            }
                        }
                        "response" if rpc_agent => {
                            if let Some(id) = event["id"].as_str() {
                                if let Ok(mut ui) = channels.rpc_ui.lock() {
                                    ui.completed(id);
                                }
                            }
                            if event["id"].as_str() == Some(initial_rpc_id)
                                && event["success"] == false
                            {
                                agent_error = Some(
                                    event["error"]
                                        .as_str()
                                        .unwrap_or("Pi rejected the initial prompt")
                                        .to_string(),
                                );
                                agent_ended = Some(Instant::now());
                            }
                            if let (Some(id), Some(pending)) =
                                (event["id"].as_str(), &channels.rpc_pending)
                            {
                                if let Ok(mut pending) = pending.lock() {
                                    if let Some(reply) = pending.remove(id) {
                                        let result = if event["success"] == true {
                                            Ok(event["data"].clone())
                                        } else {
                                            Err(event["error"]
                                                .as_str()
                                                .unwrap_or("Pi rejected steer")
                                                .to_string())
                                        };
                                        // Acceptance can precede the next turn_start. Do not
                                        // exit on an earlier agent_settled and drop this turn.
                                        if result.is_ok()
                                            && (event["command"] == "prompt"
                                                || event["command"].is_null())
                                            && event["data"]["disposition"] != "handled"
                                        {
                                            agent_ended = None;
                                        } else if agent_ended.is_some() {
                                            // Command-only extensions (notably /mcp) may emit
                                            // only a notification. Give the browser a fresh
                                            // handoff window to drain it before unregistering RPC.
                                            agent_ended = Some(Instant::now());
                                        }
                                        if let Some(tx) = reply.tx {
                                            let _ = tx.send(result);
                                        }
                                    }
                                }
                            }
                        }
                        "message_end" if event["message"]["role"] == "assistant" => {
                            let message = &event["message"];
                            final_text = message["content"]
                                .as_array()
                                .map(|items| {
                                    items
                                        .iter()
                                        .filter(|item| item["type"] == "text")
                                        .filter_map(|item| item["text"].as_str())
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                })
                                .unwrap_or_default();
                            if matches!(message["stopReason"].as_str(), Some("error" | "aborted")) {
                                agent_error = Some(
                                    message["errorMessage"]
                                        .as_str()
                                        .unwrap_or("Pi assistant failed")
                                        .to_string(),
                                );
                            } else {
                                // Pi can emit a transient error before its own successful retry.
                                // Keep the stream, but judge the final assistant response.
                                agent_error = None;
                            }
                        }
                        "turn_end" => {
                            if agent_error.is_none()
                                && matches!(
                                    event["message"]["stopReason"].as_str(),
                                    Some("error" | "aborted") | None
                                )
                            {
                                if let Some(err) = event["message"]["errorMessage"]
                                    .as_str()
                                    .filter(|s| !s.trim().is_empty())
                                {
                                    agent_error = Some(err.to_string());
                                }
                            }
                        }
                        "agent_end" => {
                            // Only judge the final assistant message: earlier
                            // messages may carry transient 429/5xx errors that
                            // Pi already retried and recovered from.
                            if agent_error.is_none() {
                                if let Some(last_assistant) = event["messages"]
                                    .as_array()
                                    .and_then(|messages| {
                                        messages
                                            .iter()
                                            .rev()
                                            .find(|msg| msg["role"] == "assistant")
                                    })
                                {
                                    let is_err_stop = matches!(
                                        last_assistant["stopReason"].as_str(),
                                        Some("error" | "aborted")
                                    );
                                    let err_msg = last_assistant["errorMessage"]
                                        .as_str()
                                        .filter(|s| !s.trim().is_empty());
                                    if is_err_stop {
                                        agent_error = Some(
                                            err_msg
                                                .unwrap_or("Pi assistant failed")
                                                .to_string(),
                                        );
                                    } else if last_assistant["stopReason"].is_null() {
                                        if let Some(err) = err_msg {
                                            agent_error = Some(err.to_string());
                                        }
                                    }
                                }
                            }
                        }
                        #[cfg(not(feature = "fixture"))]
                        "tool_execution_end"
                            if request.role == PiRole::Planner
                                && event["toolName"] == "switch_workspace"
                                && event["isError"] != true
                                && event["result"]["isError"] != true =>
                        {
                            let actual = event["result"]["details"]
                                .get("actualId")
                                .or_else(|| event["result"]["details"].get("requestedId"))
                                .and_then(Value::as_str);
                            if actual != Some("source") {
                                visited_private_workspace = true;
                            }
                        }
                        "error" => {
                            let msg = event["error"]["message"]
                                .as_str()
                                .or_else(|| event["error"].as_str())
                                .or_else(|| event["message"].as_str())
                                .unwrap_or("Pi encountered an error");
                            agent_error = Some(msg.to_string());
                        }
                        _ => {}
                    }
                }
                // Runtime decisions above see the original Pi event. Only the
                // outbound display log is projected; Pi's session/tool context
                // is untouched and old persisted byte ranges are not rewritten.
                if let Some(event) = event.as_mut() {
                    if let Some(object) = event.as_object_mut() {
                        object.remove(crate::file_changes::operations::FIELD);
                        object.remove(crate::file_changes::operations::INCOMPLETE);
                    }
                    if let Some(bridge) = file_evidence.as_mut() {
                        bridge.insert_result(event);
                    }
                    feedback_input::project_event(event);
                    if !tool_output.project(event) {
                        continue;
                    }
                }
                if let Some(object) = event.as_mut().and_then(Value::as_object_mut) {
                    object.insert("piNReceivedAt".into(), crate::model::now().into());
                }
                if let Some(event) = event {
                    output_buffer.push(event, &mut *on_output)?;
                } else {
                    output_buffer.flush(&mut *on_output)?;
                    on_output(format!("{line}\n"));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if child
                    .try_wait()
                    .map_err(|error| error.to_string())?
                    .is_some()
                {
                    break;
                }
                // A child may close its pipes and keep running. Keep the deadline
                // active instead of blocking indefinitely in wait().
                thread::sleep(Duration::from_millis(10));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if exited_at.is_none()
                    && child
                        .try_wait()
                        .map_err(|error| error.to_string())?
                        .is_some()
                {
                    exited_at = Some(Instant::now());
                }
                if exited_at.is_some_and(|time| time.elapsed() > Duration::from_secs(2)) {
                    break;
                }
            }
        }
    }
    // Includes timeout/EOF paths without a final message: never lose the last
    // buffered thinking/text suffix, even if the child did not settle.
    output_buffer.flush(&mut *on_output)?;
    Ok(TurnOutcome {
        final_text,
        agent_error,
        input_error,
        timed_out,
        settled: agent_ended.is_some(),
        stderr_tail,
        stderr_lines,
        raw_stdout_lines,
        first_output_ms,
        #[cfg(not(feature = "fixture"))]
        visited_private_workspace,
    })
}

const PROCESS_FAILURE_TAIL_BYTES: usize = 8 * 1024;
const PROCESS_FAILURE_TAIL_LINES: usize = 64;

/// Runtime/version trailers are not the failure cause. Keep a bounded context
/// block instead of reporting just the final line of an uncaught exception.
fn process_failure_tail(lines: &[String]) -> String {
    let mut tail = Vec::new();
    let mut bytes = 0;
    for line in lines
        .iter()
        .rev()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .take(PROCESS_FAILURE_TAIL_LINES)
    {
        let separator = usize::from(!tail.is_empty());
        let available = PROCESS_FAILURE_TAIL_BYTES.saturating_sub(bytes + separator);
        if available == 0 {
            break;
        }
        let mut start = line.len().saturating_sub(available);
        while !line.is_char_boundary(start) {
            start += 1;
        }
        if start < line.len() {
            tail.push(&line[start..]);
            bytes += separator + line.len() - start;
        }
        if start > 0 {
            break;
        }
    }
    tail.reverse();
    tail.join("\n")
}

/// Commit a finished turn: park a warm Serial shell, retain source Planner
/// services after its worker exits, or reclaim the process boundary.
#[allow(clippy::too_many_arguments)]
fn finish_turn(
    request: &PiRequest<'_>,
    on_output: &mut impl FnMut(String),
    timeout: Option<Duration>,
    started: Instant,
    mut child: std::process::Child,
    process_tree: process_control::ProcessTree,
    mut channels: SessionChannels,
    rpc_guard: Option<NodeRpcGuard>,
    outcome: TurnOutcome,
    managed: bool,
    source_role: bool,
    resource_generation: u64,
) -> Result<String, String> {
    let phase = request.role.name();
    let config = request.config;
    let _ = config;
    let _ = resource_generation;
    drop(rpc_guard);
    let settled_response =
        outcome.settled && outcome.agent_error.is_none() && !outcome.final_text.trim().is_empty();
    // A Serial (source-native) conversation stays resident: park the whole shell
    // instead of terminating it, so the next turn reuses it and any service it
    // started survives. Graph node agents are reclaimed below as before.
    #[cfg(not(feature = "fixture"))]
    if source_role
        && request.role == PiRole::NodeAgent
        && request.session_id.is_some()
        && settled_response
        && process_control::check_current_owner_stop().is_ok()
        && matches!(child.try_wait(), Ok(None))
    {
        let stale_resources = resource_generation != current_resource_generation();
        if let Some(key) = serial_linger_key(request).filter(|key| {
            if stale_resources {
                return true;
            }
            let linger_owner = format!("linger:{}:{}", config.repository, key.session_id);
            process_control::reassign_owner(&process_tree, &linger_owner).is_ok()
        }) {
            let owner = process_control::current_owner().unwrap_or_default();
            let run_id = owner.split(":node:").next().unwrap_or(&owner).to_string();
            // If extensions or auth changed while this turn was running, do not
            // park the stale agent shell: close only the agent while preserving
            // any background services it started.
            if stale_resources {
                on_output(format!(
                    "{}\n",
                    serde_json::json!({"type":"pi_n_process_exited", "pid":child.id(), "code":null, "success":true, "timedOut":false, "parked":false, "phase":phase, "elapsedMs":started.elapsed().as_millis(), "firstOutputMs":outcome.first_output_ms, "timestamp":crate::model::now()})
                ));
                process_prewarm::request(config, request.role, true);
                reclaim_agent_preserving_services(child, process_tree, channels, &run_id);
                return Ok(outcome.final_text);
            }
            // Drain stdout/stderr directly into the void while parked so long-
            // lived background dev servers cannot grow the channel unboundedly.
            channels.parked.store(true, Ordering::Release);
            while channels.receiver.try_recv().is_ok() {}
            on_output(format!(
                "{}\n",
                serde_json::json!({"type":"pi_n_process_exited", "pid":child.id(), "code":null, "success":true, "timedOut":false, "parked":true, "phase":phase, "elapsedMs":started.elapsed().as_millis(), "firstOutputMs":outcome.first_output_ms, "timestamp":crate::model::now()})
            ));
            on_output(format!(
                "{}\n",
                serde_json::json!({"type":"pi_n_session_parked", "pid":child.id(), "sessionId":request.session_id, "cwd":request.cwd, "runId":run_id, "timestamp":crate::model::now()})
            ));
            // Keep the unbound prewarm slot warm for the next *different* session.
            process_prewarm::request(config, request.role, true);
            lingering_pool().park(
                key,
                run_id.clone(),
                ParkedSerial {
                    child,
                    tree: process_tree.clone(),
                    channels,
                    selection: serial_selection(request),
                    resource_generation,
                    run_id,
                },
            );
            return Ok(outcome.final_text);
        }
    }
    // Reclaim the node agent: close its input and wait (bounded) for it to exit
    // so an extension/MCP ignoring stdin EOF cannot hang `finish_turn` forever.
    let _ = source_role;
    drop(channels.rpc_sender.take());
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if Instant::now() >= wait_deadline {
            process_tree.terminate();
            let _ = child.kill();
            break child.wait().map_err(|error| error.to_string())?;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let mut input_error = outcome.input_error;
    while let Ok(Err(error)) = channels.input_receiver.try_recv() {
        if input_error.is_none() {
            input_error = Some(error);
        }
    }
    #[cfg(not(feature = "fixture"))]
    if source_role {
        process_prewarm::request(config, request.role, true);
    }
    let input_broken_pipe_on_success = input_error.as_ref().is_some_and(|error| {
        error.kind() == std::io::ErrorKind::BrokenPipe
            && (status.success() || settled_response)
            && !outcome.final_text.trim().is_empty()
    });
    let drain_grace = if outcome.timed_out
        || outcome.agent_error.is_some()
        || (!status.success() && !settled_response)
    {
        Duration::ZERO
    } else {
        process_control::HANDOFF_DRAIN_GRACE
    };
    if managed {
        process_tree.drain_for_handoff(drain_grace)?;
    }
    process_tree.mark_reaped_if_empty();
    on_output(format!(
        "{}\n",
        serde_json::json!({"type":"pi_n_process_exited", "pid":child.id(), "code":status.code(), "success":status.success() && !outcome.timed_out && (input_error.is_none() || input_broken_pipe_on_success), "timedOut":outcome.timed_out, "phase":phase, "elapsedMs":started.elapsed().as_millis(), "firstOutputMs":outcome.first_output_ms, "timestamp":crate::model::now()})
    ));
    if outcome.timed_out {
        return Err(format!(
            "{phase} timed out after {} seconds",
            timeout.expect("timed out with a deadline").as_secs_f64()
        ));
    }
    if let Some(error) = outcome.agent_error {
        return Err(clean_model_error(&error));
    }
    if !status.success() && !settled_response {
        let mut stderr_summary = process_failure_tail(&outcome.stderr_lines);
        if stderr_summary.is_empty() {
            stderr_summary = process_failure_tail(std::slice::from_ref(&outcome.stderr_tail));
        }
        let tail = if !stderr_summary.is_empty() {
            stderr_summary
        } else {
            process_failure_tail(&outcome.raw_stdout_lines)
        };
        return Err(if tail.is_empty() {
            format!("Pi exited with {status}")
        } else {
            format!("Pi exited with {status}: {tail}")
        });
    }
    if !status.success() {
        on_output(format!(
            "[stderr] {phase} exited with {status} after the turn settled; keeping the completed response.\n"
        ));
    }
    if let Some(error) = input_error {
        if !input_broken_pipe_on_success {
            return Err(format!("Cannot send task to {phase}: {error}"));
        }
    }
    if outcome.final_text.trim().is_empty() {
        return Err(
            "Pi returned no final assistant text; check model authentication and CLI compatibility"
                .into(),
        );
    }
    #[cfg(not(feature = "fixture"))]
    if retain_source_planner_services(
        request,
        &process_tree,
        settled_response,
        source_role && !outcome.visited_private_workspace,
    ) {
        eprintln!("[Pi^n] Retaining source Planner background processes");
    }
    Ok(outcome.final_text)
}

#[cfg(not(feature = "fixture"))]
fn node_rpc_id(request: &PiRequest<'_>) -> Result<String, String> {
    request
        .environment
        .iter()
        .find(|(key, _)| *key == "PI_N_NODE_EXECUTION_ID")
        .map(|(_, value)| value.clone())
        .or_else(|| {
            request
                .session_dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .ok_or_else(|| "Missing execution identity".to_string())
}

#[cfg(not(feature = "fixture"))]
fn begin_resumed_turn(
    host: &mut ParkedSerial,
    request: &PiRequest<'_>,
) -> Result<(NodeRpcGuard, String), String> {
    let id = node_rpc_id(request)?;
    *host.channels.rpc_ui.lock().map_err(|e| e.to_string())? = composer::CommandUi::default();
    let pending = host
        .channels
        .rpc_pending
        .clone()
        .ok_or("Resumed session has no RPC pending map")?;
    let sender = host
        .channels
        .rpc_sender
        .clone()
        .ok_or("Resumed session has no RPC input")?;
    NODE_RPC
        .get_or_init(Default::default)
        .lock()
        .map_err(|error| error.to_string())?
        .insert(
            id.clone(),
            NodeRpc {
                sender: sender.clone(),
                pending,
                instance: uuid::Uuid::new_v4().to_string(),
                ui: host.channels.rpc_ui.clone(),
                revision_run_id: None,
                run_id: None,
            },
        );
    // Construct the guard immediately so a failed `sender.send()` cannot leak
    // the `NODE_RPC` entry.
    let rpc_guard = NodeRpcGuard(id);
    let initial_rpc_id = uuid::Uuid::new_v4().to_string();
    let mut initial_val =
        serde_json::json!({"id": initial_rpc_id, "type": "prompt", "message": request.task});
    if let Some(images) = request.images {
        if !images.is_empty() {
            initial_val["images"] = crate::model::ImageAttachment::rpc_payload(images);
        }
    }
    sender
        .send(initial_val.to_string())
        .map_err(|error| error.to_string())?;
    Ok((rpc_guard, initial_rpc_id))
}

/// Reuse a parked Serial shell for a new turn of the same conversation.
#[cfg(not(feature = "fixture"))]
fn run_resumed(
    mut host: ParkedSerial,
    request: &PiRequest<'_>,
    mut on_output: impl FnMut(String),
    timeout: Option<Duration>,
    launch_started: Instant,
) -> Result<String, String> {
    invalidate_warm_node();
    let owner = match process_control::current_owner() {
        Some(owner) => owner,
        None => {
            host.retire();
            return Err("A resumed session requires an owning execution".into());
        }
    };
    if let Err(error) = process_control::check_current_owner_stop() {
        host.retire();
        return Err(error);
    }
    if let Err(error) = process_control::reassign_owner(&host.tree, &owner) {
        host.retire();
        return Err(error);
    }
    // Drop anything the settled turn left buffered and resume forwarding before
    // sending the new prompt.
    while host.channels.receiver.try_recv().is_ok() {}
    while host.channels.input_receiver.try_recv().is_ok() {}
    host.channels.parked.store(false, Ordering::Release);
    let (rpc_guard, initial_rpc_id) = match begin_resumed_turn(&mut host, request) {
        Ok(pair) => pair,
        Err(error) => {
            host.retire();
            return Err(error);
        }
    };
    on_output(format!(
        "{}\n",
        serde_json::json!({"type":"pi_n_session_resumed", "pid":host.child.id(), "sessionId":request.session_id, "cwd":request.cwd, "launchPreparationMs":launch_started.elapsed().as_millis(), "timestamp":crate::model::now()})
    ));
    let started = Instant::now();
    let mut rpc_guard = Some(rpc_guard);
    let outcome = match run_turn(
        request,
        true,
        true,
        true,
        &initial_rpc_id,
        timeout,
        started,
        &host.tree,
        &mut host.child,
        &mut host.channels,
        &mut rpc_guard,
        source_write_tracker(request),
        &mut on_output,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            drop(rpc_guard);
            host.retire();
            return Err(error);
        }
    };
    finish_turn(
        request,
        &mut on_output,
        timeout,
        started,
        host.child,
        host.tree,
        host.channels,
        rpc_guard,
        outcome,
        false,
        true,
        host.resource_generation,
    )
}

/// A malformed verdict is a protocol error, not a node failure: the runtime
/// synchronously pushes this repair turn into the node's own session before
/// giving up. Two repairs keep the protocol nudge bounded like the runtime's
/// feedback budget cap.
pub(crate) const FEEDBACK_REPAIR_PROMPT: &str =
    "Feedback Protocol Error: final line must be exactly <ACCEPT> or <FEEDBACK>.";
pub(crate) const EMPTY_FEEDBACK_REPAIR_PROMPT: &str = "Feedback cannot be empty.\nEnd your response with exactly one standalone final line:\n<ACCEPT>\nor\n<FEEDBACK>\nIf sending <FEEDBACK>, clearly describe the additional instruction for the target before the marker.";
pub(crate) const FEEDBACK_REPAIR_ATTEMPTS: usize = 2;

fn request_agent_kind<'a>(request: &'a PiRequest<'_>) -> Option<&'a str> {
    request
        .environment
        .iter()
        .find(|(key, _)| *key == "PI_N_AGENT_KIND")
        .map(|(_, value)| value.as_str())
}

fn source_native_agent(
    role: PiRole,
    config: &Config,
    cwd: &Path,
    agent_kind: Option<&str>,
) -> bool {
    role == PiRole::NodeAgent
        && config.environment.is_none()
        && matches!(agent_kind, Some("serial" | "node"))
        && cwd.canonicalize().ok().is_some_and(|cwd| {
            Path::new(&config.repository)
                .canonicalize()
                .ok()
                .is_some_and(|repository| crate::path_identity::same_path(&cwd, &repository))
        })
}

fn is_source_native_agent(request: &PiRequest<'_>) -> bool {
    source_native_agent(
        request.role,
        request.config,
        request.cwd,
        request_agent_kind(request),
    )
}

/// Serial Agent and source-direct Graph Node Agent each use a source-native
/// shell. Keep them separate from Pi's shared NodeAgent model/settings role.
#[allow(clippy::too_many_arguments)]
pub fn execute(
    run_id: &str,
    config: &Config,
    execution: &Execution,
    task: &str,
    feedback_source: bool,
    agent_kind: AgentKind,
    resume_execution_id: Option<&str>,
    continuation: bool,
    initial_recovery: bool,
    images: Option<&[crate::model::ImageAttachment]>,
    root: &Path,
    on_output: impl FnMut(String),
) -> Result<String, String> {
    #[cfg(feature = "fixture")]
    if config.engine == crate::fixture::ENGINE {
        return crate::fixture::execute(execution, task, feedback_source, on_output);
    }
    if agent_kind == AgentKind::Serial
        && !source_native_agent(
            PiRole::NodeAgent,
            config,
            Path::new(&execution.worktree),
            Some(agent_kind.as_str()),
        )
    {
        return Err(
            "Serial Agent requires its source project and cannot use a managed environment".into(),
        );
    }
    let task = if continuation {
        "__pi_n_continue_interrupted__".to_string()
    } else {
        task.into()
    };
    let session_dir = root
        .join("sessions")
        .join(resume_execution_id.unwrap_or(&execution.id));
    // Runtime permits a new session in this retained slot only when an explicit
    // pause preceded the first launch and no saved conversation exists. Missing
    // sessions from actual interrupted turns must still fail validation.
    if resume_execution_id.is_some() && !initial_recovery && !cfg!(feature = "fixture") {
        let access = process_control::session_access(&execution.session_id)?;
        let _gate = access.lock().map_err(|error| error.to_string())?;
        process_control::check_current_owner_stop()?;
        process_control::check_session_writer_stop(&execution.session_id)?;
        crate::session_branch::validate_session(
            &session_dir,
            &execution.session_id,
            Path::new(&execution.worktree),
        )
        .map_err(|error| format!("Cannot resume node session: {error}"))?;
        crate::session_branch::rebind_session_cwd_after(
            &session_dir,
            &execution.session_id,
            Path::new(&execution.worktree),
            || {
                process_control::drain_session_prewarm(
                    &execution.session_id,
                    Duration::from_secs(2),
                )
            },
        )
        .map_err(|error| format!("Cannot resume node session: {error}"))?;
    }
    let model_config = PiModelConfig::resolve(PiRole::NodeAgent, config);
    let effective_config = model_config.effective_config(config);
    let mut extra_args = Vec::new();
    if let Some(thinking) = &model_config.thinking {
        extra_args.push("--thinking");
        extra_args.push(thinking.as_str());
    }
    run_pi(
        PiRequest {
            role: PiRole::NodeAgent,
            config: &effective_config,
            cwd: Path::new(&execution.worktree),
            task: &task,
            session_dir: &session_dir,
            extension: None,
            tools: None,
            session_id: Some(&execution.session_id),
            extra_args,
            environment: {
                let mut env = vec![
                    ("PI_N_MODE", "node".into()),
                    ("PI_N_AGENT_KIND", agent_kind.as_str().into()),
                    ("PI_N_NODE_EXECUTION_ID", execution.id.clone()),
                    ("PI_N_CONTINUE_INTERRUPTED", continuation.to_string()),
                    ("PI_N_FEEDBACK_SOURCE", feedback_source.to_string()),
                    ("PI_N_ENVIRONMENT_DATA", root.to_string_lossy().into()),
                ];
                if !run_id.is_empty() {
                    env.push(("PI_N_ACTIVE_RUN_ID", run_id.to_owned()));
                }
                env
            },
            system_prompt: None,
            images,
        },
        on_output,
    )
}

pub fn feedback_body(output: &str) -> Result<&str, String> {
    feedback(output)?;
    let text = output.trim_end();
    let marker = text.rsplit_once('\n').map_or(0, |(body, _)| body.len());
    Ok(text[..marker].trim_end())
}

pub fn feedback(output: &str) -> Result<bool, String> {
    match output.trim().lines().last().map(str::trim) {
        Some("<ACCEPT>") => Ok(false),
        Some("<FEEDBACK>") => Ok(true),
        _ => {
            Err("Feedback protocol error: final line must be exactly <ACCEPT> or <FEEDBACK>".into())
        }
    }
}

/// Push bounded protocol-repair turns into the node's own session until its
/// verdict is readable. The pushed turn resumes the same Pi session, so the
/// node only restates its verdict; it never repeats the task. Exhausted
/// repairs propagate the original protocol error so completion still fails
/// closed.
fn is_empty_feedback(output: &str) -> bool {
    feedback(output) == Ok(true)
        && feedback_body(output).is_ok_and(|body| body.trim().is_empty())
}

fn validate_feedback_verdict(output: &str) -> Result<(), String> {
    if is_empty_feedback(output) {
        return Err("Feedback cannot be empty.".into());
    }
    feedback(output).map(|_| ())
}

pub fn repair_feedback_verdict(
    run_id: &str,
    config: &Config,
    execution: &Execution,
    agent_kind: AgentKind,
    output: String,
    resume_execution_id: Option<&str>,
    root: &Path,
    on_output: &mut impl FnMut(String),
) -> Result<String, String> {
    let mut output = output;
    for attempt in 1..=FEEDBACK_REPAIR_ATTEMPTS {
        if validate_feedback_verdict(&output).is_ok() {
            return Ok(output);
        }
        process_control::check_current_owner_stop()?;
        let empty = is_empty_feedback(&output);
        let prompt = if empty {
            eprintln!(
                "[Pi^n] [Execution] Node '{}' sent <FEEDBACK> with empty body; pushing protocol repair to its session ({attempt}/{FEEDBACK_REPAIR_ATTEMPTS})",
                execution.node
            );
            EMPTY_FEEDBACK_REPAIR_PROMPT
        } else {
            eprintln!(
                "[Pi^n] [Execution] Node '{}' did not end with a standalone <ACCEPT>/<FEEDBACK> line; pushing protocol repair to its session ({attempt}/{FEEDBACK_REPAIR_ATTEMPTS})",
                execution.node
            );
            FEEDBACK_REPAIR_PROMPT
        };
        output = execute(
            run_id,
            config,
            execution,
            prompt,
            true,
            agent_kind,
            resume_execution_id,
            false,
            false,
            None,
            root,
            &mut *on_output,
        )?;
    }
    validate_feedback_verdict(&output).map(|_| output)
}

#[cfg(test)]
mod tests;
