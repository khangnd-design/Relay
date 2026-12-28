# Relay for Windows

**Relay** is a Windows desktop application built around **two core capabilities**:
1. **Context-Preserving AI Model Router**: Automatically switches across **Gemini (`gemini-4-neon-medium`) → Codex → Claude → Muse Spark API (optional paid tier)** when a provider hits its quota limit while preserving conversation history, goals, notes, and Git state — without ever switching mid-flight while a tool call is still running.
2. **Always-On Project Orchestrator (`Neon → Muse ↔ Codex → Neon`)**: Opening a project folder enables the Orchestrator automatically. After a single confirmation, **Neon** creates the plan, **Muse** (via Muse Bridge) and **Codex** collaborate to implement, critique, and refine changes, and **Neon** verifies the result before presenting it for your approval.

**Context-aware automatic skills** stay enabled in both Chat and Orchestrator modes. The manual copy-paste Muse Web view has been removed to keep the workflow streamlined and automated.

## Workspace Layout

- **Left Sidebar**: Create a **New Conversation** (`Ctrl+Shift+N`), **Search** (`Ctrl+K`), **Direct Chat**, **Plan** (`Ctrl+J`, visible when a project is open), recent conversations & projects, **Quota**, and **Settings**. Press **Ctrl+B** to collapse.
- **Orchestration Panel** (`Ctrl+I`, top-right): Displays plan progress (when a project is open), model fallback order, the **Auto Model Switch** toggle, **Auto Skills (Always On)** status, **Lead / Worker** mode, context window usage, and the **Muse Bridge** connection check.
- **Composer**: Attach a project folder, select an execution mode (**Local · Edit Files**, **Local · Read-Only**, **Git Worktree**), type `/` for quick commands (`/new`, `/compact`, `/lead`, `/readonly`, `/worktree`, `/skills`, `/orchestrator`), type `@` to mention files or skills, and switch quick profiles (**Turbo**, **Balanced**, **Manual**, **Read-Only**).

## Direct Chat & Automatic Routing

- Direct Chat is stored separately at `%LOCALAPPDATA%\RelayAI\direct_chat.sqlite3`; projects use `history.sqlite3` (supporting multiple independent threads).
- **Auto** routing prioritizes **Gemini (`gemini-4-neon-medium`) → Codex → Claude → Muse Spark API (optional)**. Supports quick cycling across 17 Gemini models (`Ctrl+Shift+G`), **Lead / Worker** mode (`gemini-4-neon-high` for initial/deep turns, `gemini-4-neon-medium` for routine turns), `/compact` context compression, and **Circuit Breaker + Telemetry**.
- **Auto Skills (Always On)**: Reads frontmatter (`description`, `triggers`, `keywords`, `tags`, `context`, `when`, `globs`) from `~/.gemini/config/skills`, `.agent/skills`, and `.agents/skills`, automatically loading up to 2 safe context-matching skills (with a `_RISK` filter blocking high-risk skills such as publish/deploy/delete).

## Orchestrator (`Neon` → `Muse ↔ Codex` → `Neon`)

1. Opening a project activates **Orchestrator** automatically (you can switch between Orchestrator and project **Chat** at any time).
2. Pick a **Workflow Template** or enter a goal, choose **Neon High / Medium**, and click **Plan & Auto-Execute**.
3. After **one confirmation**, Relay runs sequentially:
   - **Neon** plans the task and breaks down work items.
   - **Muse** (via **Muse Bridge** at `127.0.0.1:8787`) and **Codex** iterate automatically (`Propose → Implement → Critique → Refine`), with **isolated Git Worktrees**, **Stall Inspector**, **Human Gate** (`[CẦN NGƯỜI DÙNG]`), and **CLI Fallback** (`Codex → Claude → Gemini` only when quota is exhausted).
   - **Neon** verifies the output against acceptance criteria and presents it for you to **Approve** or **Redo**.
4. On `429`/`503` errors, quota exhaustion, or Bridge disconnection, Relay halts immediately and preserves progress instead of retrying indefinitely.

## Service Connections

- **Gemini & Claude**: Uses the official Antigravity CLI (`agy`; verify with `agy models`).
- **Codex**: Uses the Codex CLI ChatGPT session (`codex login status`).
- **Muse Bridge (for Orchestrator)**: Uses the local [Muse-Chat-MCP](https://github.com/duclm1x1/Muse-Chat-MCP) bridge listening on `127.0.0.1:8787`. Verify connectivity from the **Muse Bridge** button in the Orchestration Panel or via:
  ```powershell
  .\scripts\Verify-MuseLive.ps1
  .\scripts\Verify-MuseLive.ps1 -SendTest
  ```
- **Muse Spark API (optional paid tier, disabled by default)**: Set the `META_MODEL_API_KEY` environment variable, restart Relay, and configure budget limits under **Settings → Muse Spark API**.

## Testing & Packaging

Requires Windows 10/11 with Microsoft Edge WebView2 Runtime and Python 3.11 when building from source:

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
.\.venv\Scripts\python.exe -B -X utf8 -m unittest discover -v -f
.\.venv\Scripts\python.exe -B -X utf8 smoke_ui.py
.\.venv\Scripts\python.exe -B -X utf8 relay.py --self-test
.\build.ps1 -Python .\.venv\Scripts\python.exe
.\dist\Verify-Relay.ps1
```

`build.ps1` packages `dist\Relay.exe`, `dist\Relay-source.zip` (45 allowlisted source files), and updates SHA-256 checksums in `dist\Verify-Relay.ps1`. Exit code `0` from `Verify-Relay.ps1` confirms matching SHA-256 hashes and a passing WebView2 self-test.
