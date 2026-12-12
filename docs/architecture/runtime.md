# Runtime architecture

Piⁿ is a local application. The desktop shell and the HTTP backend are separate processes. `crates/host` contains the shared lock, codec and PTY primitives, without importing either application. The shell adapts terminal events to Tauri and the backend adapts them to HTTP. Never include the other application's private source by path.

## Ownership and data flow

```text
React view -> feature action -> typed request -> command registry -> live Run owner
                                                       |                 |
                                     history query -> reader       SQLite COMMIT
                                                       |                 |
                                                projection <--- reducer + log cursors
                                                       |                 |
                                                full / delta       SSE wakeup hint
                                                       |                 |
                                         RunSnapshotStore <----- polling scheduler
```

`server/commands.rs` chooses service, read/write policy and handler together. `server::typescript_contract` combines its policy table with the Rust wire DTOs. The **actual** `SnapshotProjection` is also the generated browser type. Persisted checkpoints and events are not the browser schema. Run `npm run api:generate` after a wire change; `npm run api:check` detects drift. Browser compatibility with older sidecars is handled at the boundary (`src/types.ts`, `src/lib/runPhase.ts`).

`model`, `runtime`, `store` and `engine` must not import the HTTP server. Shared prompt markers and resource resolution live below the adapter. In the browser, services do not import views, feature controllers or React hooks; the workbench loader is owned by its hook. `src/app/` assembles subscriptions, while business decisions such as grouping and graph activity can be tested without rendering.

## Activity is not a permission

`Snapshot::activity_facts` derives durable observations. Do not infer all behavior from `phase` or a single `active` flag.

| Situation | Sidebar and polling | Other policy |
| --- | --- | --- |
| Graph revision while `completed`, `paused` or `awaiting_approval` | `plannerRunning` keeps the Run watched | Do not change the committed graph phase just for display. |
| `followup` or `completed` with a live task or Merger | `hasActiveExecutions` keeps it watched | Block removal until writers finish. |
| `dirty` node, no writer, paused | Idle | A pending invalidation can still protect the topology. |
| `launching_result` or active result | Live | Do not admit a graph revision while the result owns the workspace. |

The sidebar stores a lightweight summary for every visible Run. Incremental replay state is disposable: only recent or live entries qualify, with a hard count and cumulative reduced-input budget. Re-evaluate unchanged entries too. The byte weight is a proxy for replay cost, not a heap-size guarantee.

## Concurrency and deletion

- One data-directory lease and application context are shared by child runtimes. The registry indexes weak service owners; only the primary pins a small hot queue. The process directory holds weak references, never a strong path back to an owner.
- Never hold the directory or owner-map lock across SQLite, Git, waiting for another Run or network I/O. Snapshot the handles first. Cold construction reserves the target ID and **tries** the shared construction gate. A live identity switch must **try** the new ID reservation, not wait while holding its current Runtime lock.
- Full history clear takes the exclusive construction gate. Project removal takes a shared gate and tries sorted identity reservations for affected Runs. Replay cold histories one at a time. Under an identity reservation, only ownerless histories with recognizable interrupted writers may pass the activity check. Use their existing ownership evidence directly. Never start a Service or append recovery events just to delete history: a rejected or rolled-back removal must leave the original events intact. Try-lock live projections, validate ownership and activity, then commit cleanup manifests, tombstones and deletion in one transaction. Release locks before process teardown and filesystem cleanup. Never partially delete on a failed check.
- Transcript writers batch bounded work. A flush barrier precedes completion. On persistence failure stop admissions and drain pending acknowledgements. Publish observable state and wakeups only after durable commit. Outbox evidence is durable; SSE is not.

## Admission, storage and settlement

- Initialize the event database once per directory lease. Child projections and cleanup use `Store::open_writer`; history uses `open_reader`. Neither creates a missing database. The shared `AppContext` serializes the entire default-settings read/modify/replace operation. Take the Run lock before the settings writer, never in reverse.
- Project removal exclusively reserves the repository binding **before** enumerating Run IDs. A new Planner takes a shared reservation before writing recoverable files, through `PlanningStarted`. Requests marked `requiresPlanningStarted` are never imported without that durable event. Existing owners can finish planning or edit drafts on the same binding: the Run reservation and live-owner checks already protect them. New or changed bindings must still pass admission.
- `runtime/execution/admission.rs` binds session, workspace, input and environment plans to the exact `Started` batch. Persist each ready node before admitting the next. A later failure must not strand the already committed jobs. Workers revalidate physical ownership before mutation.
- `Service::commit_worker` retains synchronous event, log and ownership updates but releases the Run mutex before merging derived file summaries. A delayed save rechecks the cache generation under the sidecar gate and captures current rows, not a stale copy. Publication still requires its authoritative summary before completion.
- `RunLifecycle` reserves the next driver or seals Hook evidence at the owner boundary, including after a committed failure. A failed seal update freezes its status and log boundary in `outbox_pending_seals` so later provisional evidence cannot overwrite it. The watcher retries seal, receiver and ACK failures in Run order with persisted backoff. Decode each message's bytes independently, not while collecting the SQLite batch. An `outbox_faults` row with a null deadline quarantines an undecodable delivery until history is deleted; it does not block other turns. The receiver cursor and queue remain one transaction.
- Set `PI_N_RUNTIME_TRACE=1` to compare `[Dispatch]` and `[WorkerCommit]` lock timings with `sidecar_us` and `[Replay]` duration. Timings are observational, not scheduling inputs.

## Snapshot protocol

A wire version is opaque and scoped to a Run and backend lifetime. An event sequence orders durable content; the client revision fences simultaneous reads at equal sequence. A displayed Planner preview is **never** a delta base. Cold history has a separate version namespace and does not create a scheduler merely to read a settled projection.

The output cursor patches byte counts and metrics only for running attempts on a matching base. Preserve that version for general deltas by layering the latest changed fields over the shared projection. Business changes and late logs for settled attempts retire the cursor: even a single byte can invalidate a recovery hint. General deltas verify the event prefix because later Planner summaries can change prior display fields. Send a full projection when the base, identity or prefix no longer matches. The client checks immutable event prefixes, graphs and node maps by their own identities and validates each appended event suffix, falling back to a full read on an invalid patch.

SSE producers merge hints by Run and output identity before serialization. Preserve the highest byte watermark and any terminal flag. Overflow closes the affected streams so reconnection reconciles durable revisions rather than silently losing completion. Output pages and polls remain authoritative.

## Focused checks

```sh
node --test --test-name-pattern='architecture boundaries' scripts/repo-contracts.test.mjs
node scripts/node-ts.mjs --test --test-name-pattern='sidebar and snapshot agree' scripts/node-working.test.ts
node scripts/node-ts.mjs --test --test-name-pattern='snapshot deltas' scripts/api-protocol.test.ts
cargo test --manifest-path backend/Cargo.toml --lib sidebar_cache_
cargo test --manifest-path backend/Cargo.toml --lib workspace_deletion_
cargo test --manifest-path backend/Cargo.toml --lib ambient_outbox_
cargo test --manifest-path backend/Cargo.toml --lib shared_settings_writer_
cargo test --manifest-path backend/Cargo.toml --lib deferred_sidecar_
cargo test --manifest-path backend/Cargo.toml --lib runtime_writer_open_
cargo test --manifest-path backend/Cargo.toml --features fixture --lib partial_graph_dispatch_drains
cargo test --manifest-path backend/Cargo.toml --lib browser_poll_
cargo test --manifest-path backend/Cargo.toml --lib sse_inbox_
cargo test --manifest-path crates/host/Cargo.toml --lib runtime_lock::tests
```
