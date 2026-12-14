<p align="center">
  <img src="assets/icon-dots.svg" width="84" height="84" alt="Pi^n logo">
</p>

<p align="center">
  A local-first AI coding workbench powered by <a href="https://github.com/earendil-works/pi">Pi</a>.<br>
  <strong>Cut the harness tax.</strong> <a href="#why-pin">~15× less context</a> after <code>Hi</code> (Pi<sup>n</sup> 1.17k vs. Codex 18k).<br>
  Code with one Pi, or compile a task into many running in parallel.
</p>

<p align="center">
  <a href="https://github.com/zhexusun10/pi-n/releases/latest"><img src="https://img.shields.io/github/v/release/zhexusun10/pi-n?label=download&color=2563eb" alt="Latest release"></a>
  <a href="https://github.com/zhexusun10/pi-n/actions/workflows/planner-source.yml"><img src="https://github.com/zhexusun10/pi-n/actions/workflows/planner-source.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT license"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/rust-stable-orange.svg" alt="Rust stable"></a>
  <a href="https://github.com/earendil-works/pi"><img src="https://img.shields.io/badge/powered%20by-Pi-111827.svg" alt="Powered by Pi"></a>
</p>

<p align="center">
  <a href="#quick-start"><strong>Download</strong></a> ·
  <a href="#why-pin">Why Pi<sup>n</sup></a> ·
  <a href="#the-workbench">Workbench</a> ·
  <a href="#bundled-plugins">Bundled Plugins</a> ·
  <a href="#compile-mode-deterministic-multi-agent-execution">Compile Mode</a> ·
  <a href="#ambient-hook-experimental">Ambient Hook</a> ·
  <a href="docs/user-guide.md">User Guide</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <img src="assets/readme-home.png" width="100%" alt="Pi^n home with the main branch, pinned conversations and the Ambient group in the sidebar. The composer shows an OAuth task in Direct mode. A solid lightning bolt to the left of the model name indicates Fast is on.">
  <br><sub>Native desktop workbench for macOS &amp; Windows (plus browser build for Linux). Start in <strong>Direct</strong> mode with one upgraded Pi agent, or switch to <strong>Compile</strong> to orchestrate parallel execution graphs.</sub>
</p>

---

## Why Pi<sup>n</sup>

**We love [Pi](https://github.com/earendil-works/pi).** Compared to bloated coding harnesses, Pi is remarkably token-efficient—no hardcoded few-shots, no baked-in prior bias, giving frontier models maximum room to reason and the broadest generality across real engineering work. To us, Pi is the cleanest, most elegant agent harness runtime built so far.

We sent `Hi` in a fresh Direct session in the Pi<sup>n</sup> repo using GPT-6 Luna with reasoning set to `max`. After the reply, Pi<sup>n</sup> showed **1.17k tokens of context**, about one fifteenth of the **18k** shown in the earlier Codex capture for the same prompt, repo, and model. These are context readings after one turn, not a measure of multi-turn cost.

<table>
  <thead>
    <tr>
      <th align="center">Codex — <code>18k tokens</code> (7% context used)</th>
      <th align="center">Pi<sup>n</sup> — <code>1.17k tokens</code> (rounded to 0% of context)</th>
    </tr>
  </thead>
  <tbody>
    <tr>
      <td width="50%"><img src="assets/token-usage-codex.png" width="100%" alt="Codex showing 18k tokens of context (7%) after replying to Hi"></td>
      <td width="50%"><img src="assets/token-usage-pi-n.png" width="100%" alt="Pi^n session details after replying to Hi: GPT-6 Luna, max reasoning, 1.17k of 272k context tokens (rounded to 0%)"></td>
    </tr>
  </tbody>
</table>

Independent benchmarks confirm both the **Harness Tax** and the strength of Pi's minimal scaffold:

- **[Coding Agents Harness Tax](https://arena.ai/blog/coding-agents-harness-tax)** *(Arena.ai, 2026)* evaluated 21 model–harness pairs across Claude Code, Codex CLI, and Pi on SWE-bench Lite and Terminal-Bench 2.0: Claude Code started with **>10× Pi's mean initial context** and cost **1.5–2.0× as much as Pi** for comparable task success, while an alternative harness outperformed the model's native vendor harness in **9 of 12** Anthropic/OpenAI comparisons (e.g., GPT-5.6 Sol hit **83.3% in Pi vs. 78.9% in Codex** on Terminal-Bench 2.0 at roughly half the cost).
- **[Finding the Right Fit: Model-Harness Interactions across Agent Tasks](https://arxiv.org/html/2610.00917v1)** *(Li et al., arXiv:2610.00917, 2026)* evaluated 66 configurations across TUA-Bench, ALE-CLI, and Terminal-Bench 4: GPT-6 Astra achieved its best ALE-CLI and Terminal-Bench 4 scores under **Pi's lean scaffold**—beating native Codex on both (`+2.15` and `+4.76` pts) and outperforming DeepSeek Harness on Terminal-Bench 4 (`60.32%` vs. `52.38%`) at **under a quarter of the cost per task** (`$4.66` vs. `$19.94`).

**But Pi is a minimal runtime, not an out-of-the-box product.** By design, Pi keeps anything outside the minimal agent loop out of its core repository—and in day-to-day engineering, four real gaps show up fast:

- **No built-in web search** — Real tasks constantly require checking current docs, RFCs, or breaking API changes, yet bare Pi ships without a `web_search` tool.
- **Fragile loop edges** — Bare Pi's shell has no default timeout and ends a run outright on output-token caps or dropped streams. In [Li et al. (2026)](https://arxiv.org/html/2610.00917v1), **34 Pi runs** stalled silently in an unbounded shell command until deadline, penalizing models that don't always set manual timeouts or that hit output limits—failure modes the authors note are best fixed at runtime with bounded command timeouts and scoped continuation.
- **Redundant system-prompt prose** — Pi's default system prompt repeats tool descriptions already present in tool schemas and carries Pi self-documentation that 99% of coding tasks never need.
- **CLI-only ergonomics** — Visual diffs, collapsible reading, docked terminals, auth, and cross-project organization are left for every user to wire up themselves.

We deeply respect Pi's discipline in keeping its core minimal—**and that is exactly why Pi<sup>n</sup> exists.** Pi<sup>n</sup> leaves Pi's pure, unbiased loop intact while turning it into a complete daily driver:

- **Five plugins enabled by default** — **`pi-trim`**, **`pi-continuity`**, **`pi-simple-timeout`**, and **`pi-better-web-search`** address the four gaps above. **`pi-goal-rail`** adds a completion check when you use `/goal`.
- **Zero-setup native workbench** — macOS &amp; Windows desktop installers (plus Linux browser bundle) ship with the Rust backend, pinned Pi `1.10.0`, private Node.js `22.19.0`, and on-demand portable Git—while staying 100% compatible with Pi's OAuth/API keys, `models.json`, MCP, Skills, and extensions. We'll keep updating the pinned Pi version in future releases.
- **Calm when reading, surgical when inspecting** — Toggle between full tool/reasoning/diff inspection and a quiet one-line minimalist summary in one click, paired with a docked native terminal, swipeable chart decks, and mid-flight steering.
- **Scale cleanly to `n` Pis (`Compile` mode)** — When work splits into independent tracks (schema, API, UI, workers, tests), compile your goal into a **deterministic** Rust execution graph—**no more lost in translation**, **no Supervisor in the execution loop**, just real Git workspace handoffs.
- **[Ambient Hook (experimental)](#ambient-hook-experimental)** — Pi can work as an **ambient agent**, not just a coding agent. **It listens in the background and responds to events.** Connect your everyday tools through listener scripts, and Pi can decide what to do when something changes and whether it’s worth interrupting you.

---

## The Workbench

Designed for all-day engineering, Pi<sup>n</sup> lets **deep execution inspection** and **zero-noise minimalist reading** live side by side—flipping between them in a single click.

### Inspect Every Step—or Read Just the Signal

<p align="center">
  <img src="assets/readme-direct.png" width="100%" alt="Direct on Windows shows tool calls, a copyable TypeScript test and a table of three regression cases. Ten requests in one session trigger a single token refresh.">
  <br><sub><strong>Detailed view:</strong> Expand a tool call, copy the TypeScript test from the reply, or compare refresh counts across sessions in the table.</sub>
</p>

<p align="center">
  <img src="assets/readme-minimal.png" width="100%" alt="Collapsed activity summaries and an example table comparing latency, throughput and database CPU before and after the fix, alongside SQL and TypeScript diffs.">
  <br><sub><strong>Collapsed cards:</strong> Read the benchmark results and warm-cache caveat alongside the index and cache edits in <strong>File changes</strong>.</sub>
</p>

- **Structured Transcripts & Inline Diffs** — Inspect collapsible Chain of Thought, tool cards with status badges and exit codes, **Compacted** context cards (token savings, billing, and retained files), and non-error cache/reasoning notices. Open **File changes** in Direct or Compile mode for per-file `+/-` stats, inline syntax-highlighted diffs, and one-click external-editor launch.
- **Zero-Noise Reading Without Lock-In** — `Collapse cards` folds consecutive reasoning, edits, shell runs, and web searches into a single semantic summary line remembered across conversations—while every group stays expandable on demand.
- **Interactive Image Decks & HD Lightbox** — When an agent generates 3+ charts or screenshots, Pi<sup>n</sup> stacks them into a swipeable, keyboard-navigable deck (`1 / 3`) with click-to-preview full-resolution lightboxes and right-click copy, save, or open-in-viewer actions.
- **Built for Flow & Multi-Project Work** — Pin key conversations with customizable brand-color dots, drag to reorder workspaces and threads, branch history by editing earlier messages, interrupt and steer mid-flight with **`Option+S` / `Alt+S`**, recall queued messages with **`Option+Q` / `Alt+Q`**, and search across your workspace with **`⌘G` / `Ctrl+G`**.

### Docked Native Terminal & Instant Slash Commands (`/`)

<p align="center">
  <img src="assets/readme-terminal.png" width="100%" alt="Pi^n Direct workbench with the /c slash command palette showing /copy, /compact, /mcp, and /scoped-models, and the docked PowerShell terminal running git status and Vitest">
  <br><sub>Docked native PTY terminal (<code>xterm.js</code>) paired with the interactive <code>/</code> command palette (filtered to <code>/c</code>).</sub>
</p>

- **Real Shell, Right Where You Code** — Pop open an `xterm.js` PTY terminal in your project directory (or home directory before binding a workspace) straight from the composer. Resize, maximize, or minimize while keeping dev servers and test watchers running.
- **Inline Model Picker & `/` Command Palette** — Switch models and thinking levels directly from the composer (or via `/model` and `/thinking`), curate global model pickers via `/scoped-models`, run `/compact`, `/session`, `/copy`, or `/name`, adjust shell timeouts via `/timeout`, inspect `/pi-trim`, manage `/mcp` servers, and trigger `/skill:...` inline.
- **Thoughtful Desktop Craft** — Pick from **Tri-color grid**, **Animated paths**, or a **custom background** (images, static HTML, CSS, SVG, or GLSL shaders) and **Blue** (default), **Black**, or **Custom Hex** accent themes (primary and message bubble colors), switch between **English** and **简体中文**, get background completion alerts (with optional sound), enable **Launch at login**, and stay up to date with signed in-app updates.

<details>
<summary><strong>Customize the composer</strong></summary>

In **Settings → UI**, turn on **Hide Compile mode** to start new conversations in Direct without prewarming Compile. Under **Composer buttons**, choose whether to show Attachments, Terminal, and Ambient Hook. You can still use `/ambienthook` if you hide the button.

<p align="center">
  <img src="assets/readme-composer.png" width="650" alt="UI settings with Compile hidden, the graph overview disabled, and the attachment, terminal, and Ambient Hook buttons selected.">
</p>
</details>

<details>
<summary><strong>Customize accent color &amp; home background</strong></summary>

In **Settings → UI**, switch between **Blue**, **Black**, or **Custom** Hex accent colors (with a primary color and an automatic or custom message bubble tint), and pick **Tri-color grid**, **Animated paths**, or **Custom** (uploaded images, static HTML, CSS, SVG, or GLSL shaders). The browser version also supports JavaScript Canvas backgrounds.

<p align="center">
  <img src="assets/readme-appearance.png" width="650" alt="Appearance settings showing Blue, Black, and Custom Hex accent color options (Main and Tint hex pickers) above Tri-color grid, Animated paths, and Custom image or code home background options.">
</p>
</details>

---

## Bundled Plugins

Open **Settings → Extensions** to manage the bundled plugins. Five are enabled by default.

<p align="center">
  <img src="assets/readme-plugins.png" width="100%" alt="Global Pi extensions with pi-n-fast set to Global.">
  <br><sub>This example also enables <code>pi-n-fast</code>. Click <strong>Add</strong> under <strong>Available extensions</strong>, then <strong>Configure</strong> to choose <strong>Per session</strong> or <strong>Global</strong>.</sub>
</p>

| Plugin | Default | Gap in bare Pi | How Pi<sup>n</sup> solves it |
| --- | --- | --- | --- |
| **[`pi-trim`](https://github.com/zhexusun10/pi-trim)** | Always on | System prompt duplicates tool descriptions and loads Pi self-docs irrelevant to 99% of tasks | *"Less Pi in Pi."* Strips Pi's redundant tool-list prose and self-referential boilerplate (cutting Pi 1.5.0 default system text by **70.4%**) while keeping every tool schema, `<rules>`, and your instructions untouched. |
| **[`pi-continuity`](https://github.com/zhexusun10/pi-continuity)** | On | Output-limit truncations, dropped streams, and transient errors fail turns with no clean recovery | Resumes output-cap truncations, dropped streams, retry cooldowns, quota polling, empty replies, and dangling tool tails cleanly via Pi's public session boundaries—zero synthetic `"Continue"` prompts. |
| **[`pi-goal-rail`](https://github.com/zhexusun10/pi-goal-rail)** | On | The agent can stop before verifying the result | Use `/goal <task>` for a completion check in Direct or with the Planner in Compile. Nodes and Merger are unaffected. |
| **[`pi-simple-timeout`](https://github.com/zhexusun10/pi-timeout)** | On | Models that omit timeouts can hang test suites or shell commands indefinitely | Sets a **120s** default timeout (live-adjustable via `/timeout`) on Pi's `bash` tool so stalled commands never wedge a run. |
| **[`pi-better-web-search`](https://github.com/zhexusun10/pi-better-web-search)** | On | Ships with no `web_search` tool for live docs, RFCs, or API lookups | Unified `web_search` + URL fetching across **Parallel, Octen, Keenable, Exa, Perplexity, and DeepSeek**. Parallel and Octen use dedicated schemas without cross-provider fallback; other routes fall back automatically. Open **Settings → Extensions → Web Search → Configure** to manage keys, choose one preferred provider for search and fetch, or enable the free public endpoint in the Keenable row. |
| **`pi-n-fast`** | Off | Switch OpenAI service tiers per conversation | **Only works with OpenAI models that support the selected tier**, including those accessed through Codex. Click the lightning bolt to the left of the model name to toggle Fast, or use `/fast` and `/ultra` to switch tiers. A solid bolt means acceleration is on. **Global** starts new sessions in Fast. Extra charges may apply. |

In Compile, changing Fast in the main composer updates the Planner and all nodes except the Merger. Only requests to supported OpenAI models run faster.

> **100% Pi ecosystem compatible:** Auto-discovers `~/.pi/agent` extensions (opt-in in Settings), supports Pi's built-in **MCP** client (`mcp.json` / `.pi/mcp.json`, managed via `/mcp`), loads workspace and global **Skills** (`/skill:...`), and stays synced with `~/.pi/agent/models.json`.

---

## Compile Mode: Deterministic Multi-Agent Execution

> **No more lost in translation. No Supervisor in the Execution Loop. Deterministic.**

Most multi-agent frameworks trap execution inside a fragile chat loop where a "Supervisor LLM" summarizes instructions, messages sub-agents, and re-interprets replies. Every hop burns tokens, distorts technical constraints, and turns orchestration into guesswork.

**Pi<sup>n</sup> compiles the workflow out of the conversation.** Switch the composer from **Direct** to **Compile** whenever a goal splits cleanly into parallel tracks—such as schema migrations, API endpoints, background workers, frontend UI, and end-to-end verification.

<p align="center">
  <img src="assets/readme-graph.png" width="100%" alt="Pi^n Compile mode executing a 7-node, 4-batch full-stack billing & usage graph: completed schema migration and Stripe client, parallel billing API, React UI, and usage metering lanes, downstream E2E security audit with a purple dashed Feedback loop back to usage metering, and final docs & release node">
  <br><sub>A live 7-node, 4-batch full-stack execution graph: completed foundation (<code>01–02</code>), concurrent feature lanes (<code>03–05</code>), downstream E2E &amp; security verification (<code>06</code>) with a bounded purple <strong>Feedback</strong> loop back to <code>05_usage_metering</code>, and final release packaging (<code>07</code>).</sub>
</p>

```text
Coding goal
  │
  ├── Direct (default) ──→ Single Pi Agent (+ default plugins) ──→ Your project
  │
  └── Compile (or Auto)
          │
          ▼
       Planner ──→ Execution Graph ──→ Rust Compiler ──→ Approval (Auto or Manual)
                                                               │
                                                               ▼
                                                   Deterministic Rust Runtime
                                                      ├── Pi Agent A ──┐
                                                      ├── Pi Agent B ──┼──→ Git Workspace Inheritance
                                                      └── Pi Agent C ──┘            │
                                                                                    ▼
                                                                            Downstream Agent(s)
                                                                                    │
                                                                                    ▼
                                                                           Atomic Publish to Project
                                                                                    │
                                                                                    ▼
                                                                       Post-task Planner Review (Loop)
```

1. **Self-contained tasks** — Dependencies carry workspace results, not conversations. The [default Planner](backend/resources/prompts/planner.md) spells out key decisions, a concrete approach and how to check the result. For integration and verification, it also describes what users should see and how to resolve disagreements between components. [See an example](docs/user-guide.md#what-a-node-receives).
2. **No Supervisor in the Execution Loop** — The Planner compiles the execution graph once, then steps out completely. No middle-manager LLM summarizing instructions, babysitting workers, or burning tokens between hops.
3. **Deterministic** — Dependency resolution, bounded concurrency (2–40 workers), adaptive workspace isolation (shared source for ≤3 nodes; macOS Seatbelt / Linux `bubblewrap` for larger waves), retries, invalidation, and atomic publication are all deterministic Rust state transitions.
4. **Autonomous Loops & Bounded Feedback** — **Auto Approve** and **Post-task Planner review** are on by default so the Planner inspects delivered code and drives follow-up iterations automatically. Turn on **Enable Feedback** to wire verification nodes back to upstream nodes with explicit retry budgets.
5. **Zero Hardcoded Role Theater** — Every node runs a full-capability Pi coding agent; specialization comes purely from its task objective and inherited repository state.

### Direct vs. Compile

| | Direct (Default) | Compile |
| --- | --- | --- |
| **Best for** | Everyday coding, bug fixes, tightly coupled changes | Parallel workstreams (DB + API + UI + workers + E2E tests) |
| **Agents** | Single upgraded Pi agent (+ default plugins) | Multi-node execution graph (DAG + optional bounded feedback) |
| **Planning & approval** | Starts immediately | Compiled graph; Auto Approve & Post-task review on by default |
| **Workspace** | Direct in your project | New batches of ≤3 nodes share source by default. Enable **Strict workspace isolation** to isolate every node. |
| **Scheduling** | Sequential | Dependency-aware, bounded parallelism (2–40 workers) in Rust |

> **Tip:** Unlock bounded rework edges under **Settings → Compile mode settings → Enable Feedback**.

---

## Ambient Hook (Experimental)

**Let events wake Pi, not you.**

When everything starts with a prompt, you’re Pi’s event listener. You have to notice what changed, remember why it matters, and turn it into a request.

With Ambient Hook, your coding agent can work as an **ambient agent**. It’s **event-driven**: scripts run in the background, listening for events from your tools. When something changes, Pi can decide what to do and whether it’s worth interrupting you.

- **Someone requests your review on a PR.** Pi reads the diff and flags changes that could break existing behavior or leave edge cases untested.
- **Someone opens an issue.** Pi turns the steps to reproduce into a minimal test and checks whether the bug still happens on the current version.
- **A customer emails an error report.** Pi matches the error code to an open issue and brings new clues from the email into the conversation where you’re already investigating it.
- **The word `deprecated` appears on a dependency’s changelog page.** Pi checks whether your project uses the affected API. If it does, Pi shows you the exact call sites. Otherwise, it stays quiet.

Connect any event you can listen for, inside or outside Pi, to any action Pi or a script can take. For example, the end of a conversation turn can trigger a script to update your project journal. That edit can trigger another Hook.

**Listening and filtering require no model calls.** The running Pi^n backend receives events, supervises listeners and deduplicates event IDs. A local program can finish the entire task. If it needs Pi, only the target conversation receives the final message. Pi^n doesn't automatically attach the Hook definition, scripts or logs.

**Try it:** Select a project, type `/ambienthook` or `/ambient hook` followed by a space and your request, then send. Describe **what to watch, what to do when it changes, and when to involve you**. To choose a target conversation or **Script only** explicitly, click the **Ambient Hook** radio icon in the composer toolbar to open the dialog.

<p align="center">
  <img src="assets/readme-ambient-hook.png" width="650" alt="Ambient Hook with Follow description selected. A local oasdiff check logs compatible OpenAPI changes without calling a model. Only breaking changes start a Compile to update the frontend and SDK in parallel and run contract tests.">
</p>

The dialog always opens a separate Direct to write the Hook. From a conversation, delivery defaults to continuing the original Direct or Compile. From Home, the default is **Follow description**. The writer can consult the source conversation for context if needed. To change a rule later, find the authoring conversation under **Ambient** in the sidebar and tell Pi what to change.

If you’re signed in to the GitHub CLI (`gh`), try this in a GitHub project:

> `/ambient hook` Check this repo every five minutes with gh. Whenever someone requests my review on a new PR, open a conversation highlighting the changes most worth my attention and any missing tests. Don’t post comments on GitHub.

Use **When triggered** to search for another conversation in the same project. The author can also consult local history as needed. The bundled `history.md` lists only the data locations and the read-only requirement. The card in the authoring conversation shows activation and recent activity. Edit the rule, pause or resume the Hook, or expand the files to copy their paths. **Sent to conversation** confirms delivery, not task completion. Click the link to see the result. [Explore Ambient Hook →](docs/user-guide.md#ambient-hooks)

---

## Quick Start

### 1. Desktop App (Recommended — macOS & Windows)

Download the latest installer from **[GitHub Releases](https://github.com/zhexusun10/pi-n/releases/latest)** and verify its SHA-256 against `SHA256SUMS.txt`:

- **macOS (Apple Silicon):** `Pi-n_<version>_aarch64.dmg`
- **macOS (Intel):** `Pi-n_<version>_x64.dmg`
- **Windows (x64):** `Pi-n_<version>_x64-setup.exe` *(per-user NSIS installer)*

No separate Node.js, npm, Rust, or Git installation required—the bundle ships with the Rust backend, pinned Pi runtime, bundled plugins, private Node.js `22.19.0`, and automatic SHA-256-verified portable Git bootstrap if host Git is missing.

<details>
<summary>Data directory, automatic migration &amp; signed in-app updates</summary>

- **Data storage:** Runtime state lives in your OS app-data directory (`~/Library/Application Support/io.github.zhexusun10.pi-n/data` on macOS; `%APPDATA%\io.github.zhexusun10.pi-n\data` on Windows); provider logins remain shared in `~/.pi-n/pi-agent`.
- **Automatic migration:** On first launch, any existing `.pi-n` store (or `PI_N_LEGACY_DATA_DIR`) is copied atomically under an exclusive lock, leaving the original directory intact.
- **In-app updates:** Signed releases update directly from **Settings → Software Update** (macOS swaps the app bundle in place and relaunches; Windows hands off to the signed NSIS installer).

</details>

### 2. Prebuilt CLI / Browser Archive (macOS, Linux & Windows)

Download `pi-n-*.tar.gz` or `pi-n-windows-x64.zip` from [GitHub Releases](https://github.com/zhexusun10/pi-n/releases/latest), verify `SHA256SUMS.txt`, extract, and run `./start.sh` (macOS/Linux) or `start.bat` (Windows). *(Requires Node.js 22.19+ and Git on `PATH`.)*

### 3. Run or Build from Source

```sh
git clone --recurse-submodules https://github.com/zhexusun10/pi-n.git
cd pi-n
npm run dev
```

`npm run dev` verifies prerequisites, initializes the `pi/` submodule, installs locked dependencies, and builds the Rust backend *(for an existing clone, run `git submodule update --init --recursive` first)*.

- **Browser workbench:** Open <http://127.0.0.1:1420> in dev mode, or run `npm run build && npm start` and open <http://127.0.0.1:1421>.
- **Desktop dev (Tauri v2):** `npm run desktop:dev`
- **Build installers:** `npm run desktop:build` *(supports `--target macos-arm64`, `macos-x64`, or `windows-x64` on the matching OS)*.

### Your First 60 Seconds

1. **Bind & sign in** — Open **Settings** to pick a project folder, sign in to your model provider (OAuth browser/device flow, API key, or `npm run pi`), and choose your default `provider/model`.
2. **Code in Direct mode** — The default plugins are ready from prompt one. Flip between detailed and minimalist views anytime, open **File changes** for inline diffs, or pop open the docked terminal.
3. **Scale to Compile mode** — Switch the composer to **Compile** for multi-stream work, steer any active agent with **`Option+S` / `Alt+S`**, and review published commits right in your repo.

<details>
<summary>System requirements &amp; platform isolation notes</summary>

- **Desktop installers:** Network access and model provider auth only.
- **Archives &amp; source builds:** Node.js 22.19+, Git, and npm; source builds also require stable Rust and native toolchains (macOS Xcode Command Line Tools; Windows MSVC Build Tools).
- **Workspace size &amp; isolation:** Direct mode and unisolated Compile runs have no workspace size limit; isolated Compile runs enforce a 15 GB guard (adjustable via subfolder or by disabling *Isolate parallel node workspaces*). macOS uses Seatbelt sandboxes; Linux requires `bubblewrap` with unprivileged namespaces; Windows workspaces are not filesystem sandboxes.
- **Keep screen on:** On macOS and Windows, turn on **Settings → Desktop → Keep screen on** to prevent idle sleep from pausing agents. Off by default.

</details>

---

## Documentation

| Guide | What it covers |
| --- | --- |
| **[User Guide](docs/user-guide.md)** | Everyday workflow, steering controls, slash commands, workspace isolation, and recovery |
| **[Contributing](CONTRIBUTING.md)** | Development setup and targeted test suites |
| **[Security](SECURITY.md)** | Security boundaries and vulnerability reporting |

## References

- Pan, M. Z., Yang, S., Arabzadeh, N., Chiang, W.-L., Stoica, I., & Zaharia, M. (2026). *Coding Agents Harness Tax* (*HarnessTax: How Much Does Harness Matter for Coding Agents?*). Arena.ai. <https://arena.ai/blog/coding-agents-harness-tax>
- Li, Y., Zhou, Y., Teng, Y. L., Yang, F., Deng, Y., Lyu, Z., Dong, X., Chen, F., & An, B. (2026). *Finding the Right Fit: Model-Harness Interactions across Agent Tasks*. arXiv:2610.00917v1. <https://arxiv.org/html/2610.00917v1>

## License

Original Pi<sup>n</sup> code is licensed under the [MIT License](LICENSE), copyright © 2026 Sun Zhe-xu. The upstream `pi/` submodule is governed by its own [MIT license](pi/LICENSE). Bundled plugins and third-party dependencies retain their respective licenses.
