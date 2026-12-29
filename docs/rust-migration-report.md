# Rust migration validation report

The Windows runtime uses Rust and Tauri 2. The existing HTML, CSS and JavaScript interface is retained. Python source remains available for comparison and rollback development.

## Functional evidence

- The original Python offline suite passes all 194 tests.
- The Rust offline suite passes 47 tests. One live-account test is excluded from the default run. Strict Clippy and formatting checks also pass.
- Rust tests cover SQLite migration, Unicode paths, conversation boundaries, durable task boards, worktree isolation, dirty-file conflict rejection, staged-index preservation, approval gates and process-tree cancellation.
- Two regression corpora replay 113 provider event sequences and 161 skill-scoring cases exported from the original offline tests. Expected provider outcomes and skill scores match the reference.
- A hidden real WebView2 test uses temporary data and fixture providers. It exercises UI initialization, theme switching, chat approval and persistence, project selection, automatic planning and implementation, Neon review, human approval and settings.
- The live Codex test was attempted separately. The CLI rejected its expired refresh token. A successful live response has not been verified on this machine.
- Muse Bridge is unavailable on the test machine. End-to-end Muse orchestration was verified with fixtures. No live paid API request was made.

## Local data and process behavior

Existing SQLite databases are backed up consistently before migration. Backups use temporary files and are renamed only after a successful SQLite VACUUM INTO operation. Existing schema and Unicode history fixtures remain readable after restarting the Rust runtime.

Windows Job Objects own provider process trees. Cancellation stops the worker and its descendants. The test suite also checks cleanup when the immediate parent exits before a descendant.

Worktree changes are applied only after confirmation and a successful Git conflict check. Patch construction uses a temporary Git index. A human must approve each task before it reaches the completed state.

## Performance methodology

Measurements launch a fresh process, disable quota refresh, wait until at least two owned WebView2 processes are observed, then wait ten seconds before reading idle memory. The script sums the application process and its descendants. No model task is running.

Startup values measure discovery of WebView2 child processes. They do not measure first render or time until the interface accepts input. Working set totals can count shared pages more than once. Private memory is reported separately. Results depend on the machine, WebView2 version, cached assets and background activity.

Three interleaved launches were measured for each executable. The following values are medians. Raw samples are retained in [rust-performance.json](rust-performance.json).

| Metric | Python reference | Rust release | Reduction |
| --- | --- | --- | --- |
| Executable bytes | 14,620,081.00 | 11,454,464.00 | 21.7% |
| Startup observation in milliseconds | 1,126.00 | 166.00 | 85.3% |
| Idle process count | 8.00 | 7.00 | 12.5% |
| Idle working set in MiB | 448.35 | 369.50 | 17.6% |
| Idle private memory in MiB | 289.65 | 212.87 | 26.5% |

The portable Rust executable is approximately 10.92 MiB. The NSIS installer is approximately 3.32 MiB. Idle memory still includes WebView2. These measurements support a reduction on this machine and do not establish a fixed memory budget for other environments.


## Distribution limits

The portable executable and NSIS installer are unsigned. The installer has been built. Installation into the user's normal profile is not part of validation. The packaged executable is verified through its real WebView2 self-test.

CLI applications, account sign-ins and Muse Bridge remain external dependencies. A provider authentication error stops routing and preserves progress. Users with an expired Codex refresh token need to sign in again. Automatic updates and account provisioning are not included in this beta.
