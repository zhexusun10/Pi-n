# Repository homepage settings

GitHub About fields are remote repository settings; committing Markdown does not update them. A maintainer with permission can edit **About → settings** on the repository page.

## Description

```text
Pi^n — Direct with one Pi. Compile into many. A local Pi coding workbench with five default plugins, a deterministic Rust multi-agent runtime, and event-driven Ambient Hooks.
```

## Homepage

Until an actual documentation site or hosted demo exists, link to installation:

```text
https://github.com/zhexusun10/pi-n#quick-start
```

This is not a hosted application. Do not use a localhost address or an undeployed GitHub Pages URL.

## Topics

```text
coding-agent
multi-agent
agentic-ai
llm
rust
git
local-first
developer-tools
task-graph
deterministic-runtime
```

## Optional GitHub CLI update

Confirm the CLI is authenticated and you have permission. Inspect existing fields before changing remote settings:

```sh
gh repo view zhexusun10/pi-n --json description,homepageUrl,repositoryTopics

gh repo edit zhexusun10/pi-n \
  --description "Pi^n — Direct with one Pi. Compile into many. A local Pi coding workbench with five default plugins, a deterministic Rust multi-agent runtime, and event-driven Ambient Hooks." \
  --homepage "https://github.com/zhexusun10/pi-n#quick-start" \
  --add-topic coding-agent,multi-agent,agentic-ai,llm,rust,git,local-first,developer-tools,task-graph,deterministic-runtime

gh repo view zhexusun10/pi-n --json description,homepageUrl,repositoryTopics
```

## Documentation and assets

- [English product homepage](../README.md)
- [Chinese product homepage](../README.zh-CN.md)

The English and Simplified Chinese screenshots use the Windows desktop UI, including the app’s caption buttons, Windows workspace paths and a PowerShell terminal. Each language has five full windows (Home, Direct, collapsed cards with diffs, terminal, Compile) and six detail crops (the `/goal` prompt, branching and sidebar sections, enabled extensions, composer settings, appearance, Ambient Hook). The opening Home capture and the `/goal` close-up in Quick Start use the same task as the Direct conversation.

Run `node scripts/readme-screenshots.mjs` from the repository root after installing dependencies. Windows uses installed Microsoft Edge by default. On other hosts, install Playwright Chromium (`npx playwright install chromium`) or select a browser with `PI_N_BROWSER_CHANNEL`. Use a font with Simplified Chinese coverage. The script mocks Tauri and the API; no backend, real project or credentials are needed. Review `assets/readme-*.png` in both languages and keep the README captions aligned.

Both capture scripts use `scripts/fixtures/readme-windows.mjs`. Playwright cannot capture the native desktop compositor, so the helper places a recorded light Mica color sample behind the transparent Windows titlebar and slightly enhances its saturation. It does not capture the desktop at runtime. A thin outline and shadow sit in transparent padding around each image. Full windows retain the original 2592 × 1458 content at 1.5× scale inside a 2688 × 1512 PNG. Detail crops have their own edges and no titlebar.

To re-capture the two Pi^n context screenshots, run `node scripts/readme-token-usage.mjs <recording.json>` with local metadata containing the original `dataPath` and `runId`. This opens `events.sqlite` read-only, checks the published GPT-6 Luna `Hi` measurement and replays the recorded output through the same Windows UI. Do not commit the metadata, database or logs. This is not a new measurement and does not replace the original Codex screenshot. The shared `assets/readme-context.svg` uses the two displayed token counts, not the percentages of different context windows. Keep its labels, bar lengths and both READMEs in sync if the measurements change.

Maintainer checks belong in development documentation or issue tracking, not the product README.
