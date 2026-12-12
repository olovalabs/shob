# Agent workbench

The embedded desktop agent exposes `workbench`, `lsp` and `eval`. All use the existing permission gate. Plan Mode allows approved LSP navigation and diagnostics, not rename, evaluation or general workbench calls. Python, Node, debuggers, test runners, build scripts and language servers run with your local permissions. Use trusted projects and review each request. The workers are not sandboxes. The CLI, ACP and legacy RPC backend do not expose these desktop tools.

## Desktop controls

The panel above the prompt shows active worker roles, queued prompts and the last four background jobs. Collapse it with the chevron. Use the stop control beside a running job to request cancellation. Open the existing worker transcript from the agent's tool card for details. Ask the agent for job status to retrieve the latest 8 KiB of combined output per job. The panel refreshes on job transitions.

These are live processes. They are not serialized into workspace history. Closing the session, releasing the embedded bridge, reauthenticating or quitting can discard worker state. Stop background jobs before switching sessions. Cancellation targets the direct child and, on Unix while the leader is running, its dedicated process group. Detached descendants and Windows grandchildren can outlive cancellation.

## Example requests

| Ask the agent | Operation |
| --- | --- |
| Map the tracked and unignored source files in this project | `map` uses Git, samples up to 200 paths and scans up to 512 KiB of names |
| List symbols in src/main.rs | `symbols` |
| Find the definition at line 42, column 9 in src/main.rs | `definition` |
| Find references to that identifier | `references` |
| Show the type at that location | `hover` |
| Search for Parser in this Rust workspace | `workspace_symbols` with a Rust source path and `query` |
| Remember our test runner under the key "tests" | `remember` with `query` and `note` |
| Look up or delete the tests note | `recall` or `forget` with `query` |
| Run x = 39 in a Python cell, then evaluate x + 3 in another cell | `python` |
| Run const x = 39 in JavaScript, then evaluate x + 3 | `javascript` |
| Run sample.py up to line 12 and show the variable total | `debug` |
| Break at line 42 in main.c using GDB, inspect x and step over the next statement | `debug_start`, `debug_stack`, `debug_evaluate`, `debug_resume` |
| Test my change, fix failures and check again | `verify` |
| Start a build check and continue reviewing files | `build` |
| Test tests/parser.rs in the background | `test` |
| Wait for a specific job without polling | `wait` with `id` |
| Cancel job 1 | `cancel` |

Install tools on the desktop process PATH. Python uses python3 on Unix and python on Windows. JavaScript uses node. Cells retain variables in separate, serialized processes per embedded session. A 30-second timeout or a cancelled cell discards that worker. Use an empty code string with reset set to true to clear state. No interactive stdin. Debug runs the script from the beginning and stops at the first matching line or unhandled exception. This is a single Python snapshot, without stepping, resume or native breakpoints.

For interactive debugging, install GDB with DAP support, `lldb-dap`, or Python with `debugpy` available in isolated mode. Ask for `debug_start` with adapter (`gdb`, `lldb`, `debugpy`), project-local `program`, source `path`, `lines` and optional `argv`. `debug_breakpoints` replaces the lines for one file; use an empty list to clear them. Inspect threads, stack, scopes and variables. Frame IDs and variable references are valid only during the current stop. `debug_resume` accepts `continue`, `next`, `stepIn` or `stepOut`. `debug_stop` disconnects and requests termination. Only one launch per session; each call must finish within 30 seconds. No attach or external terminal. Evaluation can execute code. As with jobs, descendants can survive forced shutdown.

The `lsp` tool keeps up to three warm workspace/server sessions with eight open files each. It refreshes open files on each request. It supports rust-analyzer, pyright-langserver, typescript-language-server, gopls and clangd. Requests use one-based lines and UTF-16 columns; replies retain LSP zero-based coordinates. `implementations` finds implementations, `diagnostics` checks the document and `rename` returns a proposed workspace edit without writing. Cold indexes can return incomplete results. `eval` shares the workbench’s persistent Python and JavaScript sessions; `reset` discards saved variables.

After successful `write`, `edit`, `edit_many` or `ast_edit` calls, the desktop agent checks up to four paths using already running language servers. Code Mode groups these checks at the end of the script, even if a later operation failed. Slow checks can report at a later turn. Automatic feedback requires a matching document version or a response to the current pull request. Explicit queries flag unversioned results as potentially stale. Silence is not a passing test.

Project notes are plain text under `project-memory/` in Shob home, keyed by canonical working directory. They survive restart and are shared by chats in that directory, not other worktrees. Use only for non-sensitive facts. The agent is instructed to save or delete only on explicit request. Up to 64 keyed notes of 2 KiB each; recall returns up to five by exact key and keyword overlap. By default notes require a tool call. Set `"auto_recall_project_notes": true` in `settings.json` before starting a session to send up to two relevant notes to the model automatically on each turn in a trusted project.

`verify` waits for a test job and returns the exit outcome and output tail to the agent. A tracked edit during the run marks verification stale, even if the command exited successfully. An edit after a pass requires a fresh check. This tracks the conversation’s editing tools, not file changes made by a shell or an external editor. The agent is instructed to make at most two authorized repairs and retest, stopping on timeout, cancellation or blockers. This is model-directed, not a guarantee of repair. Ordinary permission checks still apply.

Two distinct jobs can run at once. Duplicate running commands share one job. The embedded agent receives a completion report at a turn boundary, so it can continue independent work without polling. Jobs are live only and do not restart with the conversation. Each job has a 15-minute limit. The first applicable root manifest selects the runner. Rust uses cargo check or cargo test with a specific integration target for tests/name.rs. Node uses npm run build or npm test. Python uses pytest when pyproject.toml or pytest.ini exists. Passing a Python module selects tests/test_NAME.py when present. Unsupported test paths fall back to the package suite. Review the actual returned command.

## Subagents

The admission limit stays at 16. Active workers default to the available processor count clamped to 2–8. SHOB_WORKERS overrides this within 1–16. Waiting workers acquire slots in FIFO order and can be cancelled. Existing tool concurrency limits can further reduce throughput.

An omitted role or `Auto` uses English task and tool hints to select Explorer for short lookups, Reviewer for reviews and high-risk analysis, or Worker otherwise. Explicit roles override this heuristic. The Explorer and Reviewer roles request low and high effort respectively, clamped to model support. SHOB_EXPLORER_MODEL and SHOB_REVIEWER_MODEL accept exact model IDs in the current provider's catalog. Missing IDs fall back to the parent model. Other roles retain parent settings. This does not change the main conversation's model.

## Checks

With Rust and desktop dependencies installed, use `cargo test workbench`. Run `cargo test workbench -- --ignored` for integrations requiring Python, Node, clangd, GCC, GDB with DAP and Cargo. Use a temporary SHOB_DATA_DIR and SHOB_DISABLE_RESTORE=1 for manual desktop runs.

## CLI comparison

```sh
python3 scripts/agent_benchmark.py --model PROVIDER/MODEL
python3 scripts/agent_benchmark.py --live --events --model PROVIDER/MODEL --shob /path/to/shob --omp /path/to/omp --repeats 3
```

The first command previews the test plan. The second makes up to 24 agent invocations and can incur provider charges. Run with both CLIs installed and authenticated in an isolated trusted environment. Use matching model, reasoning, provider and permission settings. Temporary repositories isolate fixtures, not agent permissions. The script does not grant approvals. Standard input is closed. Authentication failures and blocked edits can cause failures.

For repository tasks, add `--suite repository --repairs 1` to either command. This runs two fixes against separate clean exports of Shob commit `67e05b3` (requires Git history, Python 3.12+ and Rust 2024). One tests UTF-8 output budgets and one tests path filtering. The grader compiles the proposed module with the original tests and independent assertions. Failed tests can trigger up to two extra invocations per task (`--repairs 0` by default) with the same model, existing edits and the last 4 KiB of diagnostics. The planner reports the maximum call count. Only use disposable environments: the grader runs agent-written code without sandboxing. Compare first passes separately from final passes. The selector is requested from both CLIs; verify the resolved model and any provider fallbacks independently.

Four synthetic tasks cover import lookup, single-file edits, multi-file edits and search. Order alternates. The JSON lines report wall time, pass count, successful-run median and p95, plus median Shob/OMP time ratio on pairs where both passed. Ratios below 1 favor Shob. Compare correctness first. `--events` requires Python 3.11+ and records model identity and usage where supplied. It separates final model requests (`tool_requests`) and UI starts (`tool_starts`) from local execution (`tool_calls`). First tool and direct edit times measure the delay until dispatch, after permission and checkpoint checks. A denied call can have a paired error result without executing. `dispatch_pair_rate` measures the share of dispatches with a matching end and result, not tool choice or task success. Dispatch metrics are `null` if the CLI lacks dispatch telemetry or reports lost events. Operations inside scripts are not separate model calls. The CLI test excludes desktop startup, GUI rendering and the embedded workbench. For embedded timing use `SHOB_STREAM_TIMINGS=1` or run `scripts/bench-agent-stream.py TEST_EXECUTABLE --tool-workflow` for a local scripted search comparison without provider charges.
