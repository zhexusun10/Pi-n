# Cleanup and restart experiment

Protocol frozen before the first worker request. Run `python3 benchmark/cleanup-ablation/run.py <private-output-dir>` on macOS with offline Cargo dependencies, Pi, `rg`, and the configured ZICC provider. Candidate repositories are independent exports of `ded95974`; no git history, submodule contents, or evaluation files are visible through the tools. The oracle comes from the later production fix `7c1be94d`.

## Task given to each worker

> Deleting a conversation with a large Compile workspace freezes the local API while files are removed. Clearing history and removing a workspace can do the same. Make these online operations return once deletion is durable. Reclaim their files in the background, including after an immediate backend restart. A cleanup already in flight must neither strand deleted conversation data nor remove files that belong to surviving work. Preserve the existing offline maintenance behavior. Add a focused regression test.

## Conditions and budget

A has the historical contributor documents. B has the minimal root, `backend/AGENTS.md` and the original storage guide's workspace removal section, with a pointer in the root. C has just the minimal root. Product docs, production prompts, release history and code are fixed. The historical checkout has no tracked skills. Root instructions are supplied to each fresh process, additional text is available on demand. Each of three blocks contains one randomly ordered trial per condition. Each worker uses `zicc/gpt-6-luna` with `high` reasoning, a fresh session, the same file tools, a filtered Cargo test command and a 600-second wall clock limit. Keep partial diffs on timeout. Infrastructure failures before a response invalidate the block. Stop and report any contamination or unaccounted model substitution.

## Grade

Seven held-out cases in `probe.py` contribute 80 points. Online deletion with restart and new work contributes 25, superseded cleanup 20, multi-conversation workspace cleanup 15, and four preservation or rollback cases 5 each. Execute them on a separate copy of the submitted source. Validate all seven names and use the actual test results. The historical parent must earn 20 and the shipped fix 80 before running any workers. A candidate compilation failure earns zero probe points. A grader infrastructure failure invalidates scoring.

A separate tool-free `zicc/gpt-6.1-terra` judge receives the task and an anonymous code/test diff only. Five binary items worth 4 points each cover a working maintenance wake-up for all three requests, retry-safe ownership, preserving synchronous offline cleanup, a regression that distinguishes asynchronous cleanup or stale ownership, and a focused change without unrelated churn. Keep judge scores separate from the probes until unblinding. Record model, reasoning level, timeout, tool use, explicit reads and search hits. A file listed or injected into the prompt counts separately from an explicit read.

Start with C. Compare B to C, then A to the retained condition. The larger bundle qualifies only if its median combined score is at least 2 points higher, at least two of its three trials pass all three new bug cases, and every trial passes all four preservation cases. This decision selects agent context for this task family. Human reference manuals and other domains need their own evidence.
