# Shob Desktop runtime parity

The reference is Oh My Pi 19.8.4 (`99c85c3874bc661b025fe9f3bbeb15b1d922f4cd`). Scope is native GPUI chat and its bundled worker, not standalone CLI or TUI. A worker capability is not a desktop workflow; use the inventories to distinguish them.

- [Commands and workflows](runtime-commands.md): 95 upstream built-ins plus 11 declared aliases.
- [Settings and model controls](runtime-settings.md): 715 upstream setting IDs, 713 bundled. Native Runtime settings does not edit credentials or access policy.
- [Interaction inventory](runtime-interactions.md): 102 upstream shortcuts and 29 status segments, with separate native equivalents and gaps.

| Workflow | Native controls | Boundaries |
|---|---|---|
| Model and context | Model picker, `/switch`, effort, Quick reasoning, connected Fast availability, context inspector and explicit compaction | ACP uses its own configuration. Fast depends on the connected model and provider. |
| Review | Plan tab and pending decisions; tool and child-worker approvals; expandable rich results | Extensions use typed native controls, not arbitrary scripts or widgets. |
| History | Checkpoint inspection and separate native branches; HTML/JSON export | The composer’s `/fork` seeds a bounded reference, not an exact native branch. |
| Runtime administration | `/manage`: settings, memory, skills, plugins, MCP and usage | Native auth and operator policy stay in their respective controls. Quota visibility depends on the provider, and plugin import is not UI compatibility. |
| Additional controls | `/goal`, `/live`, `/desktop`; nested worker progress and targeted cancellation | Goals require consent. Voice needs device and provider availability. Supported desktop access does not grant unrestricted input or access to protected surfaces. |

Terminal editing, fullscreen TUI modes and TUI extensions are not part of desktop parity. The inventories also track gaps in native equivalents, including role alias and model rotation controls, collaboration and scheduling, and specialized upstream views.

## Verification at 19.8.4

The Linux x86-64 worker passed isolated loopback tests for non-prompt panel queries, settings save and stale-revision rejection, native checkpoint and rewind persistence, goal consent and pause, nested approval and cancellation, and Plan Mode. The GPUI test harness exercised opening and switching management tabs, approval focus and dismissal, and restoring a branch with an unsent draft. The isolated PDF renderer produced PNG for a valid page and refused invalid pages, overlong requests, and symlinks.

These checks do not cover real microphone or provider connections, billing, MCP OAuth, compositor-specific focus, or macOS and Windows. The SDKs for the latter two were unavailable on the Linux host.

## Earlier verification (19.6.0 comparison)

- Linux x86-64, Xvfb with software Vulkan, isolated HOME, runtime directory, project, Shob data and upstream configuration. Restore disabled. Actual Shob windows received mouse and keyboard input; screenshots, the extension's response files and timing events were inspected. No live credentials or workspaces were used.
- Checked the folder preparation row in Appearance. `/switch bench/fixture` displayed the chat-only picker. `/session` returned a multiline native report and `/mcp help` displayed the command guide.
- A local TypeScript extension opened a form and received `{"data":{"n":42,"enabled":"on"}}`. Dismissing its confirmation returned `false`. The MCP command path added a disposable stdio server, tested the connection, showed `sample_counter`, listed the `study` prompt and a local resource, and issued removal. `/fork` opened a related thread.
- During a fixture stream `/queue second task` showed a pending item. Alt+Up returned it to the composer. `/stop` initially allowed an in-flight line to appear below the stop notice. On the corrected build the last line precedes the stop notice. The regression case covers keeping the partial answer intact, a single marker, and not releasing cancelled work as success.
- `bun scripts/build-desktop-runtime.ts`, the bytecode build of the same desktop entry point, `python scripts/check-desktop-runtime.py <worker>` on both variants, and `cargo build --locked --bin shob` passed. The runtime checks include streaming, resume, credential isolation, skills, configuration inheritance and rejection of TUI/CLI entry points. Focused `cargo test --locked --bin shob` filters for the bridges, preferences, dialogs, commands, model picker, shortcuts, queue, warmup, thread coordination, chat projection and conversations: 120 passed, 1 ignored (manual projection benchmark). Not the full suite.

- With full preparation enabled, a fixture issued a real `write` call in a disposable project. No file existed before the decision. Deny showed a failed tool and left the file absent; Allow once in a fresh run produced the requested `approved sample` content.
- In a separate idle check one initialized RPC worker was present at 3 s, none at 124 s, then one new worker after typing. Process-tree RSS was 519 → 211 → 519 MiB. These are individual observations, not a distribution.

**Not verified end to end:** real provider auth and billing, multiple accounts, priority tiers, project overrides, existing user extension suites, every command and shortcut, every upstream setting, rich form variants and timeouts, remembered grants and revocation, MCP OAuth, worker delegation in a real model run, image turns, compaction with a long history, abrupt process loss and desktop restart with restore enabled. Runtime resume tests are not a full workspace recovery test. No macOS, Windows, Wayland, discrete GPU or release-package validation.

## Historical local measurements (19.6.0 comparison)

Same machine, `bench/fixture`, `Write a sample.`, empty conversation then the same prompt again after the same answer. A loopback OpenAI-compatible SSE fixture sent 80 chunks at 25 ms intervals, beginning with `ZEBRAMARK` three times. The system prompts, tool schemas and auxiliary requests differ by host. The repeated turn uses the same user/assistant history, not identical wire JSON. Each app was launched separately. upstream 19.6.0 was the installed native executable; Shob before and after were local debug builds with bytecode workers. These are not optimized release comparisons.

Numbers are median / nearest-rank p95. With three to six trials p95 is the maximum; small differences are not significant. A cold submit means no intentional delay on the first usable chat, not a flushed disk cache. upstream starts its session before reporting idle, so there is no separate upstream worker activation. Waiting 1.5 s in Shob compares the existing parked worker to **opt-in** full initialization. The default still parks. No provider round-trip over the internet is included.

| Instrumented metric | upstream | Shob before | Shob after |
|---|---:|---:|---:|
| Launch to ready signal, ms (6) | 1093 / 1132 | 562 / 806 | 278 / 1134 |
| Immediate submit to first output, ms (3) | 128 / 131 | 1143 / 1298 | 920 / 1301 |
| Waited submit to first output, ms (3) | 124 / 126 | 766 / 1201 | 77 / 122 |
| Reused, no scroll, ms (6 upstream, 4 Shob) | 124 / 125 | 59 / 73 | 41 / 68 |
| Idle process-tree RSS after wait, MiB (3) | 335 / 340 | 355 / 361 | 488 / 488 |
| Executable bytes | 325777584 | 314747152 | 315408024 |
| Compressed executable, zstd -3, bytes | 152281308 | 165636613 | 166277041 |

Ready means an idle OSC signal on a 120×42 PTY for upstream, and the rendered welcome screen detected on X11 followed by a successful composer submit for Shob. First output here means marker bytes at the PTY vs `SHOB_STREAM_TIMINGS=1` answer send-to-paint. The two endpoints differ; use the independent on-screen comparison below for perceived latency. The first after launch includes worker-cache installation. Timing runs preceded the final cancellation-order correction. RSS sums resident pages including shared pages and is not private memory. Compressed sizes are local single-file download proxies; actual published downloads were not measured.

The parked-to-integration handshake alone took 608 / 951 ms before. Moving initialization before submit removes that wait for trusted folders but costs 133 MiB additional median idle RSS. It does not eliminate cold initialization. In six scrolled runs before the change, there was no second-answer paint sample with the viewport left behind. Explicit submission returned to the tail on all six after runs (44 / 80 ms to reused paint). The table instead uses paired no-scroll runs for reuse.

### Independent screen measurement

The final build was also compared directly with the saved before binary and upstream in xterm. The same X11 sampler watched all three, reading a 350-pixel-wide answer strip every ~7 ms plus capture time. Two raster rows of the first `ZEBRAMARK` glyph sequence were matched at multiple grayscale thresholds, calibrated against OCR. The timer starts immediately before issuing Return via xdotool. All 36 replies matched. No scrolling during this pass. upstream in xterm was allowed 1.7 s for startup before the first input; Shob used its welcome-screen signal. upstream's first column of submit measurements therefore describes an already initialized agent, not a newly spawned worker.

| Return to visible text, ms | upstream in xterm | Shob before | Shob after |
|---|---:|---:|---:|
| First submit, no additional wait (3) | 128 / 134 | 1027 / 1053 | 1073 / 1074 |
| First submit, 1.5 s additional wait (3) | 136 / 158 | 782 / 822 | 105 / 164 |
| Reused session (6) | 126.5 / 202 | 80 / 123 | 83 / 118 |

The clear gain is the **waited first turn**. The cold worker still takes about a second. Reuse was already fast. Prewarmed p95 did not beat upstream on this sample.

During streaming, five wheel-up and seven wheel-down events were sent at 55 ms spacing. Over nine Shob timing windows the median of `ui.render_chat` p50 / p95 went from 26 / 39 µs to 21 / 36 µs. This measures chat element construction, not frame presentation. Separately, a sampled X11 viewport changed at intervals of 31.6 / 39.8 ms for upstream in xterm (19 intervals), 60.6 / 70.6 ms for Shob before (38), 60.8 / 80.5 ms after (38), across three runs each. This is a region-change proxy, not input-to-photon or FPS: output may stop changing when scrolled away, and xterm owns terminal scrollback. The first run of each included a screenshot. No demonstrated scrolling improvement or full performance parity.
