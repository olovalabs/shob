# Oh My Pi in Shob Desktop

**Partial parity.** These results cover native GPUI chat and the bundled desktop worker, not a terminal running OMP. No second agent runtime or TUI is required. The source inventories are the starting point; the changes below supersede their corresponding verdicts. A source match does not mean the workflow passed interactively.

- [Commands and workflows](omp-commands.md): 95 built-ins, aliases, dynamic commands, MCP, dialogs and worker actions.
- [Settings, provider sign-in and model controls](omp-settings.md): 699 keys with upstream source locations.
- [Interaction inventory](omp-interactions.md): shortcuts, editing, status indicators, panels, dialogs and special views.

The reference is the Oh My Pi checkout under `packages/coding-agent/src`, especially `slash-commands`, `modes`, `ui`, `config` and `extensibility`. The vendored `runtime/` is a desktop subset, not the same feature set. Names, queue syntax and configuration semantics come from Oh My Pi. Third-party extensions may add commands, settings and custom interfaces at runtime; their universe is not enumerable from the checkout.

## Changes to the inventories

| Workflow | Desktop path now available | Still partial or missing |
|---|---|---|
| Discovery | Type `/` in the chat composer, or `/help` for the static list. Commands from a connected session can update after initial discovery. | Not every command is a palette action. No universal nested argument picker or preview. The static help is not the dynamic registry. |
| Models and accounts | `/model`, `/models`, `/switch` open the picker with optional search, including `provider/id`. `/switch` labels the choice as chat-only. `/login` and `/logout` open provider management. | Filtering is not OMP selector resolution. Role aliases, scope rotation, persistent role chains, suffix parsing and multi-account management do not have equivalent controls. A change to the shared default can replace a temporary choice; ordinary chats adopt the global model on restart. |
| Reasoning and speed | `/effort` and `/thinking` take an advertised level or `inherit`; `/quick` reduces reasoning. Native `/fast`, `/ultrafast`, `/slow` use worker service tiers. `/sampling`, `/modelpreset`, `/prewalk`, `/skillful`, `/extended-context`, `/computer`, `/ratchet` are discoverable. | No complete effective-tier, pricing, provider cooldown or fallback display. Not all providers implement these controls. ACP retains its own model and effort handling. |
| Global preferences | Native chat inherits OMP defaults and existing configuration. `/settings` opens desktop settings; `/hotkeys` opens shortcuts. | No separate registry editor. Desktop approval policy, telemetry and window presentation remain host-specific. |
| Follow-ups and cancellation | `/queue`, `->` and `=>` split sequential decimal, alphabetic or Roman lists. First item starts when idle. Editable local rows, Alt+Up or Shift+Up, palette action, `/follow-up`, `/steer`, `/stop`. | Plain-text lists only, 16 entries, 64 KiB. No rich-atom splitting, withdrawing a message already accepted by the runtime, or identical compaction/yield semantics. Steering is restricted to eligible active turns. |
| Session management | `/resume` searches Shob threads. `/pin`, `/unpin`, `/rename`, `/move` or `/cd`, `/retry`, `/fork`, `/btw` use desktop actions. `/session delete` uses desktop confirmation. `/fresh` resets provider state. | Shob sidebar state is not the runtime session index. Related threads seed recent context, not a checkpoint DAG. No full tree/branch navigation, timed schedules, rewind, cross-store pin synchronization or arbitrary OMP session import. |
| Context and stream | `/context` opens the inspector, `/export` saves JSON, `/compact` accepts focus instructions. `/shake` and `/handoff` are available through worker dispatch. Explicit submissions return to the live tail after browsing. | Native `/compact` instructions are not a mode selector. No equivalent for every context component, clipboard/export format or model-free handoff workflow. |
| Reports | Multiline command output is visible separately from assistant text, capped at 64 KiB per event. `/session`, `/usage`, `/jobs`, `/tools`, `/todo`, `/dirs`, `/perf`, `/changelog` and `/memory` are discoverable. | Text reports are not live dashboards, job trees or an interactive task editor. Not every report is populated by a desktop build. |
| Tools, providers and extensions | `/skills`, `/plugins`, `/reload-plugins`, `/marketplace`, `/force`, `/forget-approvals`, `/commit`, `/add-dir`, `/remove-dir`, `/browser`, `/ssh` and `/advisor`. Form dialogs support labeled native fields, grouped choices, validation, submission and cancellation. | No arbitrary custom widgets, scripts, remote content, full JavaScript pattern support, secret manager or complete plugin configuration UI. Forms are limited to 512 KiB, 128 fields and 512 choices. Commands passed as ordinary prompts can be recorded in transcripts: do not paste secrets into them. |
| MCP and subagents | `/mcp help` shows worker actions; `/subagents` opens the desktop panel. | No equivalent add-server wizard, secure token-entry flow, full reauthorization UI, worker target picker, revival or complete nested-worker lifecycle. |
| Startup | On Linux x86-64, Settings → Appearance → Prepare new chats opts a trusted folder into initializing one focused empty chat before submit. The speculative slot expires after two minutes without input. Other folders retain deferred activation. Saved sessions are not opened speculatively. | Opt-in can start extensions and MCP servers before a prompt. This is not an improvement to every cold launch. No full prewarm on other platforms. |

All other gaps in the three inventories remain open, including guided goals and loops, collaboration, live voice and recording modes, richer plan review, custom status lines, terminal-specific gestures and full-screen applications. Desktop equivalents are preferable to reproducing terminal layout. The existing desktop settings, provider credentials and sessions remain in their existing stores.

## What actually passed

- Linux x86-64, Xvfb with software Vulkan, isolated HOME, runtime directory, project, Shob data and OMP configuration. Restore disabled. Actual Shob windows received mouse and keyboard input; screenshots, the extension's response files and timing events were inspected. No live credentials or workspaces were used.
- Checked the folder preparation row in Appearance. `/switch bench/fixture` displayed the chat-only picker. `/session` returned a multiline native report and `/mcp help` displayed the command guide.
- A local TypeScript extension opened a form and received `{"data":{"n":42,"enabled":"on"}}`. Dismissing its confirmation returned `false`. The MCP command path added a disposable stdio server, tested the connection, showed `sample_counter`, listed the `study` prompt and a local resource, and issued removal. `/fork` opened a related thread.
- During a fixture stream `/queue second task` showed a pending item. Alt+Up returned it to the composer. `/stop` initially allowed an in-flight line to appear below the stop notice. On the corrected build the last line precedes the stop notice. The regression case covers keeping the partial answer intact, a single marker, and not releasing cancelled work as success.
- `bun scripts/build-desktop-runtime.ts`, the bytecode build of the same desktop entry point, `python scripts/check-desktop-runtime.py <worker>` on both variants, and `cargo build --locked --bin shob` passed. The runtime checks include streaming, resume, credential isolation, skills, configuration inheritance and rejection of TUI/CLI entry points. Focused `cargo test --locked --bin shob` filters for the bridges, preferences, dialogs, commands, model picker, shortcuts, queue, warmup, thread coordination, chat projection and conversations: 120 passed, 1 ignored (manual projection benchmark). Not the full suite.

- With full preparation enabled, a fixture issued a real `write` call in a disposable project. No file existed before the decision. Deny showed a failed tool and left the file absent; Allow once in a fresh run produced the requested `approved sample` content.
- In a separate idle check one initialized RPC worker was present at 3 s, none at 124 s, then one new worker after typing. Process-tree RSS was 519 → 211 → 519 MiB. These are individual observations, not a distribution.

**Not verified end to end:** real provider auth and billing, multiple accounts, priority tiers, project overrides, existing user extension suites, every command and shortcut, every OMP setting, rich form variants and timeouts, remembered grants and revocation, MCP OAuth, worker delegation in a real model run, image turns, compaction with a long history, abrupt process loss and desktop restart with restore enabled. Runtime resume tests are not a full workspace recovery test. No macOS, Windows, Wayland, discrete GPU or release-package validation.

## Local measurements

Same machine, `bench/fixture`, `Write a sample.`, empty conversation then the same prompt again after the same answer. A loopback OpenAI-compatible SSE fixture sent 80 chunks at 25 ms intervals, beginning with `ZEBRAMARK` three times. The system prompts, tool schemas and auxiliary requests differ by host. The repeated turn uses the same user/assistant history, not identical wire JSON. Each app was launched separately. OMP 19.6.0 was the installed native executable; Shob before and after were local debug builds with bytecode workers. These are not optimized release comparisons.

Numbers are median / nearest-rank p95. With three to six trials p95 is the maximum; small differences are not significant. A cold submit means no intentional delay on the first usable chat, not a flushed disk cache. OMP starts its session before reporting idle, so there is no separate OMP worker activation. Waiting 1.5 s in Shob compares the existing parked worker to **opt-in** full initialization. The default still parks. No provider round-trip over the internet is included.

| Instrumented metric | OMP | Shob before | Shob after |
|---|---:|---:|---:|
| Launch to ready signal, ms (6) | 1093 / 1132 | 562 / 806 | 278 / 1134 |
| Immediate submit to first output, ms (3) | 128 / 131 | 1143 / 1298 | 920 / 1301 |
| Waited submit to first output, ms (3) | 124 / 126 | 766 / 1201 | 77 / 122 |
| Reused, no scroll, ms (6 OMP, 4 Shob) | 124 / 125 | 59 / 73 | 41 / 68 |
| Idle process-tree RSS after wait, MiB (3) | 335 / 340 | 355 / 361 | 488 / 488 |
| Executable bytes | 325777584 | 314747152 | 315408024 |
| Compressed executable, zstd -3, bytes | 152281308 | 165636613 | 166277041 |

Ready means an idle OSC signal on a 120×42 PTY for OMP, and the rendered welcome screen detected on X11 followed by a successful composer submit for Shob. First output here means marker bytes at the PTY vs `SHOB_STREAM_TIMINGS=1` answer send-to-paint. The two endpoints differ; use the independent on-screen comparison below for perceived latency. The first after launch includes worker-cache installation. Timing runs preceded the final cancellation-order correction. RSS sums resident pages including shared pages and is not private memory. Compressed sizes are local single-file download proxies; actual published downloads were not measured.

The parked-to-integration handshake alone took 608 / 951 ms before. Moving initialization before submit removes that wait for trusted folders but costs 133 MiB additional median idle RSS. It does not eliminate cold initialization. In six scrolled runs before the change, there was no second-answer paint sample with the viewport left behind. Explicit submission returned to the tail on all six after runs (44 / 80 ms to reused paint). The table instead uses paired no-scroll runs for reuse.

### Independent screen measurement

The final build was also compared directly with the saved before binary and OMP in xterm. The same X11 sampler watched all three, reading a 350-pixel-wide answer strip every ~7 ms plus capture time. Two raster rows of the first `ZEBRAMARK` glyph sequence were matched at multiple grayscale thresholds, calibrated against OCR. The timer starts immediately before issuing Return via xdotool. All 36 replies matched. No scrolling during this pass. OMP in xterm was allowed 1.7 s for startup before the first input; Shob used its welcome-screen signal. OMP's first column of submit measurements therefore describes an already initialized agent, not a newly spawned worker.

| Return to visible text, ms | OMP in xterm | Shob before | Shob after |
|---|---:|---:|---:|
| First submit, no additional wait (3) | 128 / 134 | 1027 / 1053 | 1073 / 1074 |
| First submit, 1.5 s additional wait (3) | 136 / 158 | 782 / 822 | 105 / 164 |
| Reused session (6) | 126.5 / 202 | 80 / 123 | 83 / 118 |

The clear gain is the **waited first turn**. The cold worker still takes about a second. Reuse was already fast. Prewarmed p95 did not beat OMP on this sample.

During streaming, five wheel-up and seven wheel-down events were sent at 55 ms spacing. Over nine Shob timing windows the median of `ui.render_chat` p50 / p95 went from 26 / 39 µs to 21 / 36 µs. This measures chat element construction, not frame presentation. Separately, a sampled X11 viewport changed at intervals of 31.6 / 39.8 ms for OMP in xterm (19 intervals), 60.6 / 70.6 ms for Shob before (38), 60.8 / 80.5 ms after (38), across three runs each. This is a region-change proxy, not input-to-photon or FPS: output may stop changing when scrolled away, and xterm owns terminal scrollback. The first run of each included a screenshot. No demonstrated scrolling improvement or full performance parity.
