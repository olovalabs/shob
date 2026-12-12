# Agent workbench

The embedded desktop agent has a `workbench` tool. Its calls use the existing permission gate. Plan Mode blocks it. Python, Node, debuggers, test runners, build scripts and language servers run with your local permissions. Use trusted projects and review each request. The workers are not sandboxes. The CLI, ACP and legacy RPC backend do not expose this desktop tool.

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
| Run x = 39 in a Python cell, then evaluate x + 3 in another cell | `python` |
| Run const x = 39 in JavaScript, then evaluate x + 3 | `javascript` |
| Run sample.py up to line 12 and show the variable total | `debug` |
| Start a build check and continue reviewing files | `build` |
| Test tests/parser.rs in the background | `test` |
| Check the exit status and show the output tail | `status` |
| Cancel job 1 | `cancel` |

Install tools on the desktop process PATH. Python uses python3 on Unix and python on Windows. JavaScript uses node. Cells retain variables in separate, serialized processes per embedded session. A 30-second timeout or a cancelled cell discards that worker. Use an empty code string with reset set to true to clear state. No interactive stdin. Debug runs the script from the beginning and stops at the first matching line or unhandled exception. This is a single Python snapshot, without stepping, resume or native breakpoints.

The native Rust LSP client starts a fresh server per query. It supports rust-analyzer, pyright-langserver, typescript-language-server, gopls and clangd. Locations in the request use one-based lines and UTF-16 columns. Replies retain raw LSP zero-based coordinates. Files must be inside the project and at most 2 MiB. Queries expire after 35 seconds. Cold indexes can return incomplete results.

Two distinct jobs can run at once. Duplicate running commands share one job. Each job has a 15-minute limit. The first applicable root manifest selects the runner. Rust uses cargo check or cargo test with a specific integration target for tests/name.rs. Node uses npm run build or npm test. Python uses pytest when pyproject.toml or pytest.ini exists. Passing a Python module selects tests/test_NAME.py when present. Unsupported test paths fall back to the package suite. Review the actual returned command.

## Subagents

The admission limit stays at 16. Active workers default to the available processor count clamped to 2–8. SHOB_WORKERS overrides this within 1–16. Waiting workers acquire slots in FIFO order and can be cancelled. Existing tool concurrency limits can further reduce throughput.

The Explorer and Reviewer roles request low and high effort respectively, clamped to model support. SHOB_EXPLORER_MODEL and SHOB_REVIEWER_MODEL accept exact model IDs in the current provider's catalog. Missing IDs fall back to the parent model. Other roles retain parent settings. This does not change the main conversation's model.

## Checks

With Rust and desktop dependencies installed, use `cargo test workbench` and `cargo test workbench -- --ignored` for the optional interpreter and mock LSP tests. Use a temporary SHOB_DATA_DIR and SHOB_DISABLE_RESTORE=1 for manual desktop runs.

## CLI comparison

```sh
python3 scripts/agent_benchmark.py --model PROVIDER/MODEL
python3 scripts/agent_benchmark.py --live --model PROVIDER/MODEL --shob /path/to/shob --omp /path/to/omp --repeats 3
```

The first command previews the test plan. The second makes up to 24 agent invocations and can incur provider charges. Run with both CLIs installed and authenticated in an isolated trusted environment. Use matching model, reasoning, provider and permission settings. Temporary repositories isolate fixtures, not agent permissions. The script does not grant approvals. Standard input is closed. Authentication failures and blocked edits can cause failures.

Four synthetic tasks cover import lookup, single-file edits, multi-file edits and search. Order alternates. The JSON lines report wall time, pass count, successful-run median and p95, plus median Shob/OMP time ratio on pairs where both passed. Ratios below 1 favor Shob. Compare correctness first. The CLI test excludes desktop startup, GUI rendering and the embedded workbench. For embedded timing use SHOB_STREAM_TIMINGS=1. No real comparison results are bundled.
