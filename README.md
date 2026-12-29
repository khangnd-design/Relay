# Relay for Windows

Relay is a Windows AI chat router and project orchestrator. The desktop runtime now uses Rust and Tauri 2 with the existing HTML, CSS and JavaScript interface. The packaged application runs without Python or Node.js.

## Run the application

Open dist/Relay.exe for the portable application, or use dist/Relay-setup.exe for the Windows installer. Microsoft Edge WebView2 Runtime is required. The installer can download it when it is missing.

Relay uses your existing CLI sign-ins by default. For Codex with an API key, open **Cài đặt → Kết nối Codex**. Keep the default OpenAI URL or enter the HTTPS base URL and model name for your Responses-compatible provider. Paste a key issued for that URL and select **Lưu và kiểm tra** to read `GET <base URL>/models`. Select **Chạy thử model** to send one short test through `codex exec` and verify `POST <base URL>/responses`. This requires Codex CLI and may incur provider charges. The API profile is encrypted for the current Windows user. Select **Quay về ChatGPT** to remove it from Relay and reuse the CLI sign-in.

Open **Kiểm tra kết nối** in the sidebar to check Codex, Antigravity and Muse Bridge together, even before opening a project. Relay reads account and local Bridge status without sending a chat prompt. Follow the instruction beside any service and select **Kiểm tra lại** to refresh the result.

~~~powershell
codex login status
agy models
./scripts/Verify-MuseLive.ps1
~~~

If Codex reports that its access token cannot be refreshed, sign in again with codex login. Muse orchestration also requires the local Muse Bridge on 127.0.0.1 port 8787 with its browser signed in. Relay reports unavailable connections and retains completed work.

The optional Muse Spark paid API remains disabled by default. Enabling it requires META_MODEL_API_KEY, a local monthly budget and confirmation in the interface.

## Main workflows

- Direct Chat keeps its own conversation history and requests text-only responses from the selected CLI.
- Project Chat includes notes, saved handoff context, relevant local skills and Git state. Select local editing, read-only analysis or an isolated Git Worktree in the composer.
- Automatic routing starts with the selected provider. It transfers context when an explicit provider quota failure is confirmed. Authentication failures, account restrictions and unfinished tool calls stop execution.
- Opening a project shows its Orchestrator. Neon creates a plan, Muse and Codex exchange implementation and review rounds, then Neon checks the result. You approve each completed task.
- Worktree mode keeps edits on a separate branch. Relay checks for conflicts before applying a patch to the main project. Existing staged changes are preserved.
- A human-decision marker pauses the task until you provide guidance. Completed rounds, task results, recipes and handoff notes are stored locally.
- Automatic skill matching retains the existing Vietnamese and English vocabulary, frontmatter triggers and file-glob matching. Matching skills are loaded with a bounded catalog for further context.

## Existing data

The Rust runtime continues using %LOCALAPPDATA%/RelayAI and the existing SQLite schemas. Before opening an existing database for the first time, it creates a consistent backup with the suffix .before-rust.sqlite3. History, conversations, notes, plans, recipes and paid-API budget records stay in their original stores.

The Python implementation remains in the repository as a migration reference. build-python.ps1 retains its previous build path.

## Build and verify

Use Windows 10 or 11, the stable Rust MSVC toolchain, Visual Studio C++ Build Tools and WebView2. This migration was built with Rust 1.100. Node.js 24 and npm are used for the optional installer tooling.

~~~powershell
cargo test --manifest-path src-tauri/Cargo.toml --locked
cargo run --manifest-path src-tauri/Cargo.toml
./build.ps1
./dist/Verify-Relay.ps1
~~~

To produce the NSIS installer as well, run the following command.

~~~powershell
./build.ps1 -BundleInstaller
~~~

The build creates the portable executable, an allowlisted source ZIP and a checksum verifier under dist. The verifier launches a hidden WebView2 session using isolated temporary data and fixture providers. It exercises actual UI initialization, theme switching, chat approval, history, project selection, automatic orchestration, human task approval and settings.

Live provider verification is separate and uses the signed-in account. It is excluded from the offline suite.

~~~powershell
cargo test --manifest-path src-tauri/Cargo.toml live_codex_text_round_trip -- --ignored --nocapture
~~~

## Source layout

- src-tauri/src/main.rs owns the desktop window and narrow IPC commands.
- app.rs owns state, routing, worker execution and workflow dispatch.
- providers.rs decodes CLI streams and manages provider processes.
- storage.rs, workflow.rs and git.rs preserve local state and worktree behavior.
- skills.rs and skill_scoring.rs load and match local skills.
- muse.rs and spark.rs implement the Bridge and optional budgeted API adapter.
- frontend/transport.js connects the existing frontend contract to Rust.

## Validation and release limits

The offline regression suite includes 113 provider event sequences and 161 skill-scoring cases exported from the Python tests, plus native storage, workflow, Git and process-lifecycle tests. The real WebView2 smoke test uses fixture providers and never spends provider quota.

Performance measurements and their methodology are in [the migration report](docs/rust-migration-report.md). The Windows artifacts are unsigned. Signing, automatic updates and live Muse account setup remain outside this beta build.
