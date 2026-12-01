# File-change review and attribution

## Purpose

Pi^n's file-change review answers two related questions.

- Which paths changed during an execution
- Which part of the available evidence can be attributed to that execution

The system keeps these questions separate. A file can have a confirmed change while its complete patch is unavailable. A path can also be a possible Bash lead while its ownership remains unresolved. The Changes sidebar displays the available file rows or a neutral empty state. Individual diff previews can show when patch content is partial or unavailable.

The design serves Direct executions, isolated Graph executions, shared-source Graph executions, Planner writes, historical Run review and compact transcript activity summaries. The execution attempt remains the ownership unit throughout the pipeline. Node identity, physical workspace and Pi session do not replace the execution identity.

## Three presentation surfaces

The Changes sidebar, per-file diff and compact transcript bar describe related activity with different latency requirements.

The Changes sidebar is the settled or live file-change projection. It uses backend-owned `FileChangeSummary` rows with execution ownership, status, counts, source and coverage. The per-file diff is a lazy content projection for one of those rows. It uses the same row identity and selects a saved patch, a workspace tree pair, Git comparison or transcript evidence according to the row's coverage.

The compact transcript bar intentionally has a different user-facing semantic. It summarizes the Agent's completed or running tool activity for the contiguous transcript group. “Written 3 files” means the write activity completed for 3 tool paths. It does not claim that all three files have a non-empty net diff after later tools, user edits or reversions. A failed call remains represented by the group's error state. The bar can continue to use transcript tool arguments for its immediate activity summary.

The three surfaces can still share execution identity, path normalization and settled tool facts internally. The Changes sidebar can show the net execution result. The per-file diff can load content evidence for a selected path. The compact bar can remain an activity summary with its existing wording and grouping behavior. A shared evidence layer should support these meanings instead of forcing every surface to use the net file-change meaning.

The shared tool-boundary record uses the same `FileChangeItem` path and status fields for confirmed observations. Compact transcript projections carry the bounded rows and coverage for `write` and `edit` in the owning execution. The bar uses the write tool's explicit creation result when available and otherwise requires a single added observation with complete coverage. Labels use the recorded path as supplied, with tool arguments as a fallback. Bash activity summarizes commands. Diff requests load the patch bodies on demand.

## Relationship to workspace paths and sandboxing

Graph workspace selection, logical path mapping and sandbox permissions are execution controls. File-change review consumes their result through the execution's selected worktree, repository and workspace-relative path identity. It does not create workspaces, authorize access, install mounts, generate sandbox profiles or reinterpret a model-visible path as a host path.

The safe integration point is a read-only path identity contract. A tool adapter can provide the physical workspace-relative path, the logical display path and the execution/environment identity together. File-change evidence can then use the physical relative path for ownership and Git comparison while the UI uses the display path. The file-change layer should not call sandbox policy code to decide whether a path is allowed.

Sandbox audit records can become an optional evidence source when a platform exposes reliable write events. They can strengthen attribution for opaque subprocesses, but the absence of an audit event should remain a coverage gap. Sandbox enforcement and file-change projection keep separate failure and security boundaries.

Path mappings still affect review indirectly. A model-visible path that cannot be normalized to the selected physical workspace may be omitted from candidate attribution and marked incomplete. That affects the review result and file label. It does not grant or remove access from the model process. [Workspace policy](workspace-snapshots-and-feedback.md), [filesystem isolation](filesystem-isolation.md) and [file-change aggregation](../../backend/src/file_changes.rs) own the separate contracts.

## Evidence sources

| Evidence | What it establishes | Typical use |
| --- | --- | --- |
| Tool evidence | Content and existence before and after a supported `write`, `edit` or Bash call | Live Direct summaries and precise per-tool attribution |
| Bash candidate paths | Paths that a Bash command may write or remove | Candidate rows that require verification |
| Git baseline | The bounded difference from a known starting state | Verification of unresolved Bash leads |
| Direct workspace trees | The net state change across a single-writer Direct execution | Script, formatter and opaque-command output |
| Execution transcript | Tool calls, measured patches and historical fallback information | Replaying older Runs and reconstructing unavailable workspace changes |
| Git execution snapshots | The before and after state of an isolated workspace | Isolated Graph execution review |

A candidate path is not a confirmed change. A successful tool result can still have an unavailable patch when a file exceeds the content budget. A failed `write` or `edit` does not advance the measured baseline. A failed Bash call retains measured changes that completed before the failure.

## Execution modes

### Single-writer Direct execution

A Serial execution runs in the selected source directory with no `before` commit. When it is the sole active Pi^n writer for that physical directory, Pi^n captures a start tree and a finish tree using a private in-memory Git index and object store. The user repository's index, refs and working-tree Git metadata stay untouched. Graph follow-ups that use the shared source directory follow the shared-source rules below.

If another Pi^n Run, shared-source Graph worker, Planner turn, Merger or Publication overlaps the same physical directory (or an ancestor/descendant directory outside the excluded runtime metadata root) at any point before settlement, any in-flight Direct snapshot is discarded and every overlapping execution falls back to per-tool evidence and bounded Git verification so sibling Runs do not absorb each other's files.

The file list and per-file preview are derived from the same tree pair. This allows a script or formatter to create files that never appeared as literal tool arguments. Tool evidence remains available for live updates and for paths outside the snapshot coverage.

The snapshot covers the selected directory's tracked and non-ignored untracked regular files. Git ignore rules inherited from parent directories apply. Ignored paths are tracked as an exclusion set so a change in ignore rules does not turn an unchanged file into a false addition. A path that crosses an ignore boundary has unknown contents on one side and falls back to other evidence.

### Isolated Graph execution

An isolated workspace has its own Git state and a recorded `before` commit. The execution's workspace Git comparison supplies the authoritative committed or working-tree change. Tool and transcript evidence can supplement the result when a per-file patch is unavailable or when the workspace has no usable Git result.

### Shared-source Graph execution

Shared-source Graph workers can run in one physical source directory. A whole-workspace start/finish comparison would include sibling workers' writes and assign them to every execution. Pi^n therefore uses tool evidence and bounded Git verification for each execution and does not enable the Direct workspace snapshot for this mode.

Supported tools can be attributed to their execution. Concurrent writes to the same path, writes from an external process, and opaque scripts that discover paths outside the known candidate set can remain unresolved. The summary keeps confirmed rows and marks coverage incomplete when the remaining ownership cannot be established.

### Plain folders and unavailable Git

A plain folder has no Git baseline. Supported tool evidence and transcript patches can still produce rows and diffs. Bash candidates without a usable baseline remain unresolved or are dropped when the system cannot confirm them. A failed Git probe stays retryable and is not cached as an empty result.

## Execution lifecycle

1. `Started` establishes the execution identity and records the Direct baseline when the execution uses a single source directory.
2. A supported tool sends an evidence `begin` request before it runs. The sampler records first-touch content and existence within per-tool budgets.
3. The tool sends an evidence `finish` request. The sampler compares the final state with the first-touch state and records a measured patch or a no-op.
4. Bash parsing adds candidate paths, resolves shell working directories and records explicit coverage gaps.
5. A running Changes view combines settled tool evidence with the current live state. It does not use a stale working-tree diff to overwrite a confirmed measured no-op or revert.
6. A terminal execution captures the finish tree for a single-writer Direct execution or settles the execution's Git/Bash verification path.
7. The cache stores the settled summary. The sidecar stores the derived summary, bounded previews and the Direct baseline needed for later fallback.
8. Historical reads hydrate the sidecar first, then replay only the missing execution log or Git evidence under the current coverage fence.

The file-change cache and historical sidecar are derived state. Durable execution logs and the execution events remain authoritative inputs for rebuilding them.

## Coverage and budgets

Direct workspace capture uses the following limits.

- Two seconds per start or finish capture
- 4,096 candidate files
- 2 MiB per regular file
- 16 MiB of sampled file content
- 512 KiB of saved per-execution previews

Tool evidence uses separate limits.

- 64 first-touch paths per execution
- 2 MiB of sampled content per execution
- 64 KiB reserved for each retained tool patch
- 256 directory entries for simple Bash removal expansion

A skipped file, a file beyond a cap, an unreadable path or a timeout creates a coverage gap. Covered rows remain available. The system uses tool evidence and Git verification for paths outside the snapshot coverage when those sources can establish ownership. A gap never becomes a confirmed no-op.

## Attribution boundary

The system can attribute a change reliably when one execution owns the workspace or when a supported tool provides an unambiguous before/after sample. It can attribute different paths to different workers in a shared source directory when each worker has independent tool evidence.

Content differences alone cannot identify authorship when two workers, a user and a worker, or a background process write the same path during the same interval. The system retains the confirmed portions and reports incomplete coverage for the ambiguous portion. Exact per-line authorship requires isolated workspaces or an external writer protocol that supplies ownership events.

## Diff and summary precedence

For a single-writer Direct execution, a complete workspace snapshot takes precedence over transcript and Bash candidates for its covered paths. A partial snapshot contributes its confirmed rows and leaves uncovered paths to tool and Git evidence. An ignore-boundary transition makes the snapshot unavailable for attribution so the fallback sources can decide the result.

For a shared-source execution, measured tool rows take precedence over command-text candidates. Git verification can replace an unresolved candidate with an absolute baseline count. Transcript reconstruction supplies a historical patch when the live workspace or saved patch is unavailable.

A valid empty comparison is an answer. An unavailable comparison is a separate state. The API exposes both `partial` and `snapshotUnavailable` so the browser can distinguish an empty result from missing evidence.

## Historical persistence

The sidecar persists derived file summaries, Direct baselines and bounded Direct previews. It does not persist the temporary in-memory workspace trees. A preview beyond the saved patch budget can therefore remain unavailable after a Run is reopened. The execution log and Git evidence remain available for bounded reconstruction.

Later user commits or unrelated working-tree edits must not rewrite a settled execution's summary. Frozen Bash verification and saved Direct previews preserve the execution-time result. Live working-tree reads are reserved for active or explicitly unresolved paths.

## Ownership and regression coverage

The main aggregation owner is [file_changes.rs](../../backend/src/file_changes.rs). Tool evidence lives in [operations.rs](../../backend/src/file_changes/operations.rs). Bash candidates and verification live in [bash_candidates.rs](../../backend/src/file_changes/bash_candidates.rs), [bash_removals.rs](../../backend/src/file_changes/bash_removals.rs) and [bash_verify.rs](../../backend/src/file_changes/bash_verify.rs). Direct workspace trees live in [direct_snapshot.rs](../../backend/src/file_changes/direct_snapshot.rs). Historical preview assembly lives in [direct_preview.rs](../../backend/src/file_changes/direct_preview.rs) and [server/file_diff.rs](../../backend/src/server/file_diff.rs).

Focused regression coverage includes Direct tool evidence in [file_evidence.rs](../../backend/src/engine/file_evidence.rs), Bash verification in [bash_verify.rs](../../backend/src/file_changes/bash_verify.rs), API summaries in [file_changes_api_tests.rs](../../backend/src/file_changes_api_tests.rs), per-file preview replay in [server/file_diff.rs](../../backend/src/server/file_diff.rs), and the browser Changes panel in [workspace-changes-ui.test.mjs](../../scripts/workspace-changes-ui.test.mjs).

Changes to attribution rules should add a focused case for each affected execution mode. A test should assert both the file list and the per-file diff because they are separate API paths with a shared evidence contract.
