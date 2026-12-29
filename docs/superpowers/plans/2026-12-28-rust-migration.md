# Relay Rust migration implementation plan

> For agentic workers, implement the approved design in this session and verify each deliverable before reporting completion.

**Goal** — Ship a working Windows Rust executable preserving Relay behavior and local data.

**Architecture** — Tauri hosts the existing bundled frontend. Rust modules implement the request/poll contract and own worker lifecycles.

**Tech Stack** — Rust, Tauri 2, rusqlite, reqwest, WebView2.

**Spec** — [approved design](../specs/2026-12-28-rust-migration-design.md)

## Global constraints

- Runtime requires no Python.
- Keep existing database schemas readable and back up before migrations.
- Preserve one active operation and cancellation of the full child process tree.
- Keep direct chat isolated and execution mode explicit.
- Keep production source and historical data intact throughout verification.

## Review focus

- Non-ASCII Windows paths and malformed CLI event shapes.
- Provider error classification and unfinished tools during handoff.
- Cancellation, restart and saved partial responses.
- Changed Git branches, dirty files and linked worktree validation.
- Old SQLite data and concurrent conversation switching.

## Tasks

- [x] Build and measure the Python reference without sending model prompts.
- [x] Implement Tauri host and frontend transport in src-tauri and frontend/transport.js.
- [x] Implement storage.rs, git.rs and skills.rs with compatibility and isolation tests.
- [x] Implement providers.rs and muse.rs with streaming, quota, cancellation and HTTP tests.
- [x] Implement workflow.rs and app.rs with persistent boards and recovery tests.
- [x] Exercise existing UI through hidden real WebView2 with fixture workers.
- [x] Update build scripts and documentation, build release executable and installer.
- [x] Measure the Rust release using the same conditions and document results and limits.

## Validation notes

The final release was built and its hidden WebView2 checks passed. Live Codex returned an expired refresh-token error. Muse Bridge is unavailable on this machine. These connection limits are documented in the migration report. No Git commit or push was performed.
