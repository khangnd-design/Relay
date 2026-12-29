# Relay Rust migration

The approved direction is a Windows beta using Rust and Tauri 2, retaining the existing HTML, CSS and JavaScript interface. The production executable must run without Python. Codex, Antigravity, Muse Bridge and WebView2 remain external dependencies.

Existing conversations, notes, settings, project boards and worktree references remain readable from the current SQLite files under LOCALAPPDATA/RelayAI. The application must back up existing databases before migration and preserve message roles, order and project boundaries.

The frontend request/poll contract is retained through a narrow Tauri adapter. Rust owns storage, process lifecycles, decoding, cancellation, model routing, quota handling, skills, Git operations and orchestration. Remote navigation does not receive the desktop API. CLI keys and host environment context are filtered before child creation.

The current Python application remains a reference implementation during migration. Replacing the UI with native Rust widgets would expand the work to rewriting the interface and was not selected. Keeping Python as a production sidecar would retain its runtime dependency and was not selected.

Verification includes the existing offline Python suite, Rust unit and integration tests, a real hidden WebView2 UI self-test using fixture providers, a release build, a packaged self-test, and comparable startup and idle process-tree measurements. Live paid or subscription model calls are excluded from automated tests.

The first release retains one active task at a time and explicit human approval before applying worktree changes. No new publishing, account sign-in or automatic update service is introduced.
