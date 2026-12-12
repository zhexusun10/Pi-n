//! Dispatch jobs, commit worker output and drive publication.
use super::*;

// Worker logs flow through one bounded-batch event writer rather than each
// worker acquiring Runtime's mutex on every output chunk. A flush barrier
// commits all earlier output before that worker emits Finished/Failed.
pub(super) enum OutputMessage {
    Text { execution_id: String, text: String },
    Flush(std::sync::mpsc::Sender<Result<(), String>>),
}

pub(super) fn persist_outputs(service: Arc<Service>, rx: std::sync::mpsc::Receiver<OutputMessage>) {
    let mut failure: Option<String> = None;
    while let Ok(first) = rx.recv() {
        let mut events = Vec::with_capacity(64);
        let mut barrier = None;
        let mut next = Some(first);
        loop {
            match next.take() {
                Some(OutputMessage::Text { execution_id, text }) => {
                    events.push(EventKind::Output { execution_id, text });
                }
                Some(OutputMessage::Flush(reply)) => barrier = Some(reply),
                None => break,
            }
            if barrier.is_some() || events.len() == 64 {
                break;
            }
            next = rx.try_recv().ok();
        }
        if failure.is_none() && !events.is_empty() {
            failure = service
                .runtime
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|mut runtime| runtime.emit_outputs(events))
                .err();
            if let Some(error) = &failure {
                eprintln!("Cannot persist Pi output: {error}");
            }
        }
        if let Some(reply) = barrier {
            let _ = reply.send(failure.clone().map_or(Ok(()), Err));
        }
    }
}

enum DriverCompletion {
    Node(Box<Execution>, Result<(String, String), String>),
    Publication(Result<(), String>),
}

pub(super) fn drive(service: Arc<Service>) {
    if service.driving.swap(true, Ordering::SeqCst) {
        // Wake the active driver even if its current workers are long-running.
        if let Ok(mut generation) = service.drive_signal.0.lock() {
            *generation += 1;
            service.drive_signal.1.notify_one();
        }
        return;
    }
    let run_id = service
        .runtime
        .lock()
        .map(|runtime| runtime.state.run_id.clone())
        .unwrap_or_default();
    let drive_service = service.clone();
    if let Err(error) = thread::Builder::new().name("pi-n-drive".into()).spawn(move || {
        let (output_tx, output_rx) = std::sync::mpsc::sync_channel(256);
        let writer_service = service.clone();
        let writer = match thread::Builder::new().name("pi-n-output".into())
            .spawn(move || persist_outputs(writer_service, output_rx)) {
            Ok(writer) => writer,
            Err(error) => {
                eprintln!("Cannot start output writer: {error}");
                if let Ok(mut runtime) = service.runtime.lock() {
                    let _ = runtime.emit(EventKind::Paused { paused: true });
                }
                service.driving.store(false, Ordering::SeqCst);
                return;
            }
        };
        let result = (|| -> Result<(), String> {
            let (completed_tx, completed_rx) = std::sync::mpsc::channel();
            let mut in_flight = 0usize;
            let mut publication_in_flight = false;
            let mut halt = None;
            loop {
                let observed = *service.drive_signal.0.lock().map_err(|e| e.to_string())?;
                // Pending verdicts are durable. The scheduler applies them
                // after affected workers drain, including after a restart.
                let (jobs, root, parents) = {
                    let mut runtime = service.runtime.lock().map_err(|error| error.to_string())?;
                    // Only nodes that a pending feedback verdict could invalidate
                    // must drain. Independent branches may fill available slots.
                    // Existing writers may finish during planning. New dispatch
                    // and private batch delivery wait for the Planner turn to settle.
                    let mut jobs = Vec::new();
                    if halt.is_none() && !service.planning.load(Ordering::SeqCst) {
                        halt = runtime.collect_jobs(true, &[], &mut jobs).err();
                    }
                    let parents: Vec<_> = jobs
                        .iter()
                        .map(|job| runtime.parents(&job.execution.node))
                        .collect();
                    (jobs, runtime.root.clone(), parents)
                };
                if halt.is_none() && !publication_in_flight && in_flight == 0 && !service.planning.load(Ordering::SeqCst) {
                    // PublicationStarted is durable before any user files change.
                    let publication = (|| -> Result<Option<_>, String> {
                        let runtime = service.runtime.lock().map_err(|error| error.to_string())?;
                        if runtime.state.phase == "publishing" {
                            Ok(Some((
                                // Like node dispatch and Merger continuations,
                                // publication captures this Run's latest model selection.
                                runtime.state.effective_config().ok_or("Missing config")?,
                                publication_driver::merger_query(&runtime.state),
                                runtime
                                    .state
                                    .publication
                                    .clone()
                                    .ok_or("Missing publication state")?,
                            )))
                        } else {
                            Ok(None)
                        }
                    })();
                    let publication = match publication {
                        Ok(publication) => publication,
                        Err(error) => {
                            halt.get_or_insert(error);
                            None
                        }
                    };
                    if let Some((config, query, publication)) = publication {
                        let service = service.clone();
                        let run_id = run_id.clone();
                        let root = root.clone();
                        let completed_tx = completed_tx.clone();
                        let spawned = thread::Builder::new().name("pi-n-publication".into()).spawn(move || {
                            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(||
                                publication_driver::publish_batch(&service, &root, &run_id, config, query, publication)
                            )).unwrap_or_else(|_| Err("Publication worker panicked".into()));
                            let _ = completed_tx.send(DriverCompletion::Publication(result));
                            if let Ok(mut generation) = service.drive_signal.0.lock() {
                                *generation += 1;
                                service.drive_signal.1.notify_one();
                            }
                        });
                        match spawned {
                            Ok(_) => {
                                publication_in_flight = true;
                                in_flight += 1;
                                if jobs.is_empty() { continue; }
                            }
                            Err(error) => halt = Some(format!("Cannot start publication worker: {error}")),
                        }
                    }
                }
                if jobs.is_empty() && in_flight == 0 {
                    if let Some(error) = halt.take() { return Err(error); }
                    if service.planning.load(Ordering::SeqCst) {
                        thread::sleep(std::time::Duration::from_millis(50));
                        continue;
                    }
                    // A briefly rejected Planner turn can flip `service.planning`
                    // between the spawn check above and this exit check. Never
                    // leave a durable `publishing` phase without a worker.
                    if !publication_in_flight
                        && service
                            .runtime
                            .lock()
                            .map_err(|e| e.to_string())?
                            .state
                            .phase
                            == "publishing"
                    {
                        continue;
                    }
                    // Every batch has drained and delivered before settlement.
                    // Review is run-level, never an intermediate handoff step.
                    let env_prune_plan = {
                        let runtime = service.runtime.lock().map_err(|e| e.to_string())?;
                        if runtime.batch_workspaces() && runtime.state.phase == "completed" {
                            if let Err(error) = runtime.defer_cleanup_worktrees() {
                                eprintln!("Cannot retire completed batch workspaces: {error}");
                            }
                            runtime.plan_stale_environment_snapshot_prune()
                        } else {
                            None
                        }
                    };
                    if let Some((store, retained_env_refs, retained_launch_refs)) = env_prune_plan {
                        if let Err(error) = store.prune_unreferenced_snapshots(
                            &retained_env_refs,
                            &retained_launch_refs,
                        ) {
                            eprintln!("Cannot prune stale environment snapshots: {error}");
                        }
                    }
                    let shared_review = service.runtime.lock().map_err(|e| e.to_string())?
                        .take_shared_workspace_review()?;
                    if let Some(config) = shared_review {
                        if let Err((error, _)) = plan_goal_internal_with_started(
                            POST_TASK_REVIEW_PROMPT.into(), config, Some("graph"), None,
                            Some(run_id.clone()), &service, true, |_| {}, |_| {}, |_| {},
                        ) {
                            eprintln!("Post-task Planner review failed: {error}");
                        }
                        continue;
                    }
                    // Retry Graph snapshot cleanup if publication's first pass
                    // was interrupted. Serial never participates in the shadow
                    // repository lifecycle, even when it shares a Graph source.
                    let settled_repository = {
                        let runtime = service.runtime.lock().map_err(|e| e.to_string())?;
                        if runtime.state.phase == "completed" && !runtime.is_serial() {
                            runtime.source_repository()?
                        } else {
                            None
                        }
                    };
                    if let Some(repository) = settled_repository {
                        reclaim_source_snapshot(&service, &repository);
                    }
                    break;
                }
                let batch_materializer = (jobs.iter().filter(|job| job.materialize_source).count()
                    > 1)
                .then(|| Arc::new(BatchSourceMaterializer::new()));
                for (job, parents) in jobs.into_iter().zip(parents) {
                    let execution = job.execution.clone();
                    let spawn_service = service.clone();
                    let service = service.clone();
                    let root = root.clone();
                    let completed_tx = completed_tx.clone();
                    let output_tx = output_tx.clone();
                    let batch_materializer = batch_materializer.clone();
                    eprintln!(
                        "[Pi^n] [Execution] Started node '{}' (id: {}, attempt: {})",
                        job.execution.node, job.execution.id, job.execution.attempt
                    );
                    let run_id = run_id.clone();
                    let spawned = thread::Builder::new().name("pi-n-node".into()).spawn(move || {
                        let mut job = job;
                        let node_owner = crate::process_control::execution_owner(
                            &run_id, &job.execution.node, &job.execution.id,
                        );
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            // Every model session is independent. Serial mode selects
                            // the source checkout, but it does not serialize sessions
                            // from different Runs or attempt to reconcile their writes.
                            crate::process_control::with_owner(&node_owner, || {
                                crate::process_control::check_current_owner_stop()?;
                                if job.materialize_source {
                                    materialize_job_source_in_batch(
                                        &service,
                                        &root,
                                        &mut job,
                                        batch_materializer.as_deref(),
                                    )?;
                                    crate::process_control::check_current_owner_stop()?;
                                }
                                let activity_key =
                                    format!("prepare-{}", job.execution.id);
                                // Covers Git checkout, ordinary-file copying and
                                // environment preparation until Prepared is emitted.
                                let _prepare_activity = ActivityGuard::begin(
                                    &job.run_id,
                                    &activity_key,
                                    "workspace_prepare",
                                    &job.execution.node,
                                );
                                perform_with_merger(
                                    &job,
                                    &root,
                                    &parents,
                                    |text| {
                                        let _ = output_tx.send(OutputMessage::Text {
                                            execution_id: job.execution.id.clone(),
                                            text,
                                        });
                                    },
                                    |head| {
                                        crate::process_control::check_current_owner_stop()?;
                                        clear_activity(&job.run_id, &activity_key);
                                        service
                                            .runtime
                                            .lock()
                                            .map_err(|error| error.to_string())?
                                            .emit(EventKind::Prepared {
                                                execution_id: job.execution.id.clone(),
                                                head,
                                            })
                                    },
                                    |event| {
                                        service
                                            .runtime
                                            .lock()
                                            .map_err(|e| e.to_string())?
                                            .emit(event)
                                    },
                                )
                            })
                        }))
                        .unwrap_or_else(|_| Err("Execution worker panicked".into()));
                        let (reply, ack) = std::sync::mpsc::channel();
                        let flushed = output_tx
                            .send(OutputMessage::Flush(reply))
                            .map_err(|_| {
                                "Output writer stopped before execution finished".to_string()
                            })
                            .and_then(|_| {
                                ack.recv().map_err(|_| {
                                    "Output writer stopped before flushing".to_string()
                                })
                            })
                            .and_then(|result| result);
                        let result = if let Err(error) = flushed {
                            Err(error)
                        } else {
                            result
                        };
                        // Finish in the driver: the review's Finished event and
                        // its pending feedback barrier must be observed together
                        // before the next scheduler pass.
                        let _ = completed_tx
                            .send(DriverCompletion::Node(Box::new(job.execution), result));
                        if let Ok(mut generation) = service.drive_signal.0.lock() {
                            *generation += 1;
                            service.drive_signal.1.notify_one();
                        }
                    });
                    match spawned {
                        Ok(_) => in_flight += 1,
                        Err(error) => {
                            // Started was persisted when the batch was scheduled.
                            // Fail this node explicitly rather than leaving it running
                            // or losing the entire drive loop to a spawn panic.
                            if let Err(error) = spawn_service.runtime.lock().map_err(|e| e.to_string())?
                                .finish(&execution, Err(format!("Cannot start node worker: {error}"))) {
                                halt.get_or_insert(error);
                            }
                        }
                    }
                }
                if in_flight > 0 {
                    // Hold the signal mutex while checking the queue: neither
                    // a completion nor a control event can be lost before wait.
                    let generation = service.drive_signal.0.lock().map_err(|e| e.to_string())?;
                    match completed_rx.try_recv() {
                        Ok(completion) => {
                            drop(generation);
                            in_flight -= 1;
                            let step_result: Result<(), String> = match completion {
                                DriverCompletion::Node(execution, result) => {
                                    let reclaim = {
                                        let mut runtime =
                                            service.runtime.lock().map_err(|e| e.to_string())?;
                                        runtime
                                            .finish_deferring_slot_reclaim(&execution, result)
                                            .map(|(_, plan)| plan)
                                    };
                                    match reclaim {
                                        Ok(Some(plan)) => {
                                            if let Err(error) = plan.execute() {
                                                eprintln!(
                                                    "Cannot reclaim retired node workspaces: {error}"
                                                );
                                            }
                                            Ok(())
                                        }
                                        Ok(None) => Ok(()),
                                        Err(error) => Err(error),
                                    }
                                }
                                DriverCompletion::Publication(Err(error)) => {
                                    publication_in_flight = false;
                                    eprintln!("[Pi^n] [Publication] Failed: {error}");
                                    let mut runtime = service
                                        .runtime
                                        .lock()
                                        .map_err(|e| e.to_string())?;
                                    if matches!(
                                        runtime.state.phase.as_str(),
                                        "publishing" | "merging"
                                    ) {
                                        runtime.emit(EventKind::PublicationFailed { error })
                                    } else {
                                        Ok(())
                                    }
                                }
                                DriverCompletion::Publication(Ok(())) => {
                                    publication_in_flight = false;
                                    Ok(())
                                }
                            };
                            if let Err(error) = step_result {
                                // Stop admitting work, but keep servicing the original
                                // completion/output channels until every worker drains.
                                halt.get_or_insert(error);
                            }
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            if *generation != observed {
                                // A control event arrived while scheduling.
                                continue;
                            }
                            drop(service.drive_signal.1.wait(generation).map_err(|e| e.to_string())?);
                            continue;
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            return Err("Execution channel closed".into());
                        }
                    }
                }
            }
            Ok(())
        })();
        drop(output_tx);
        if writer.join().is_err() {
            eprintln!("Output writer panicked");
        }
        if let Ok(runtime) = service.runtime.lock() {
            if let Some(m) = &runtime.state.run_metrics {
                eprintln!(
                    "[Pi^n] [RunSummary] Run '{}' settled (phase: {}, wall-clock: {:.2}s, total tokens: {}, tools: {}, errors: {})",
                    runtime.state.run_id,
                    runtime.state.phase,
                    m.total_duration_seconds,
                    m.total_usage.total_tokens,
                    m.tools,
                    m.tool_errors
                );
            }
        }
        if let Err(error) = result {
            eprintln!("Runtime halted safely: {error}");
            if let Ok(mut runtime) = service.runtime.lock() {
                if matches!(runtime.state.phase.as_str(), "publishing" | "merging") {
                    let _ = runtime.emit(EventKind::PublicationFailed { error });
                } else {
                    let _ = runtime.emit(EventKind::Paused { paused: true });
                }
            }
        }
        service.driving.store(false, Ordering::SeqCst);
        let resume = service
            .runtime
            .lock()
            .map(|runtime| {
                runtime.state.approved
                    && !runtime.state.paused
                    // A completed result can accept a source follow-up (or a
                    // durable publication can be pending) while this driver is
                    // joining its output writer. Restart scheduling after teardown.
                    && (runtime.state.phase == "publishing"
                        || (matches!(runtime.state.phase.as_str(), "running" | "followup")
                            && !runtime.active()))
            })
            .unwrap_or(false);
        if resume {
            drive(service.clone());
        } else {
            ambient_hooks::internal::settled(&service, &run_id, false);
        }
    }) {
        eprintln!("Cannot start Run driver: {error}");
        if let Ok(mut runtime) = drive_service.runtime.lock() {
            let _ = runtime.emit(EventKind::Paused { paused: true });
        }
        drive_service.driving.store(false, Ordering::SeqCst);
    }
}
