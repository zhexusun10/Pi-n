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

Both READMEs show macOS screenshots. The opening caption links to the [English](../assets/windows/README.md) or [Chinese](../assets/windows/README.zh-CN.md) Windows gallery. Each picture uses a dark WebP source for dark color schemes and a light WebP fallback. The token measurements below are separate recordings.

After installing dependencies, put `cwebp` on your PATH (`brew install webp` on macOS). Use installed Edge on Windows or Playwright Chromium (`npx playwright install chromium`), or select a browser with `PI_N_BROWSER_CHANNEL`. Use a font with Simplified Chinese coverage.

Run both commands from the repository root with the updated workbench UI. The script uses demo data and simulated Tauri and terminal responses. It captures both languages and switches themes on the same screen.

```sh
node scripts/readme-screenshots.mjs
node scripts/readme-screenshots.mjs --platform windows
```

Review [macOS](../assets/macos/) and [Windows](../assets/windows/) at README width. The full windows use a 1408 × 792 viewport at 2× scale. Their frames keep the 16:9 aspect ratio. Detail crops follow the size of each menu or dialog. Playwright captures the frontend, and `scripts/fixtures/readme-desktop.mjs` adds the native window controls on macOS or a sampled Mica tint on Windows.

To re-capture the two Pi^n context screenshots, run `node scripts/readme-token-usage.mjs <recording.json>` with local metadata containing the original `dataPath` and `runId`. This opens `events.sqlite` read-only, checks the published GPT-6 Luna `Hi` measurement and replays the recorded output through the same Windows UI. Do not commit the metadata, database or logs. This is not a new measurement and does not replace the original Codex screenshot. The shared `assets/readme-context.svg` uses the two displayed token counts, not the percentages of different context windows. Keep its labels, bar lengths and both READMEs in sync if the measurements change.

Maintainer checks belong in development documentation or issue tracking, not the product README.
