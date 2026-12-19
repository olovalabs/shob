# Runtime command parity in Shob Desktop

**Source audit, not a test report.** The reference is [Oh My Pi 19.8.4 at `99c85c38`](https://github.com/can1357/oh-my-pi/tree/99c85c3874bc661b025fe9f3bbeb15b1d922f4cd/packages/coding-agent/src), compared with native Shob chat and its bundled worker. Running Oh My Pi in a terminal pane, using an external ACP agent, or finding a method in the RPC schema does not establish native desktop support. See [desktop parity results](runtime-parity.md) for separately recorded tests.

- **Supported**: a desktop workflow exists for the stated operation, not necessarily with the same spelling or presentation.
- **Partial**: an operation is available, but the interaction, options, or state synchronization differ. A text report is not a live panel.
- **Missing**: no equivalent native workflow found. This does not mean the slash string is safe to submit.

## Three different inventories

| Surface | Count | What it measures |
| --- | ---: | --- |
| Pinned upstream registry | **95 primaries + 11 declared aliases** | Eight groups in `slash-commands/builtin-registry.ts`, including commands with only an interactive handler. `/fast ultra` is a legacy argument form, not an alias. |
| Bundled worker text registry | **51 primaries + 6 declared aliases** | Seven groups in `runtime/packages/coding-agent/src/slash-commands/builtin-registry.ts`, not all reached through the desktop because the host can intercept a spelling first. |
| Shob static composer | **77 spellings: 29 shared + 48 native-only** | `AGENT_SLASH_COMMANDS` and `NATIVE_CHAT_COMMANDS` in `src/app/05_panechat.rs`. Includes Shob names and aliases as separate entries, not every worker builtin. `/help` lists this same backend-specific static set. |

The counts exclude dynamic commands (including `/init`, `/green`, `/review`, `/annotate`, `/autoresearch`), installed skills, extension commands, MCP prompts, shorthand and environment-dependent commands. Group counts below refer to pinned primaries, not desktop menu entries.

**All pinned aliases:** `/providers` → `/setup`; `/models` → `/model`; `/status` → `/extensions`; `/subagents` → `/hub`; `/rewind` → `/branch`; `/refresh` → `/reload`; `/cd` → `/move`; `/worktree` → `/wt`; `/plugin` → `/plugins`; `/force:` → `/force`; `/q` → `/quit`. The bundled worker retains `/models`, `/refresh`, `/cd`, `/worktree`, `/plugin` and `/force:`. `/force:<tool>` is the colon argument form; it is not a separate picker entry. Only `/subagents`, `/rewind` and `/refresh` are static menu entries under their alias spellings. `/models`, `/cd` and `/plugin` are recognized by Shob even though they are absent from the menu; `/subagents` and `/rewind` do not imply that their upstream primary spellings work.

### How to read the routes

| Route | Evidence and limits |
| --- | --- |
| **Menu** | Discoverable in native chat’s static `/` completion and `/help`. Menu presence does not say whether Shob or the worker handles it. Picking most entries submits immediately; skill names and argument starters such as `/effort`, `/force`, `/computer`, `/ssh`, `/reload` and `/refresh` insert a trailing space instead (`src/app/state/07_on_pane_input_changed.rs`, `accept_completion_at`). The command palette uses `src/shortcuts.rs`, not either slash registry. |
| **Host** | `src/app/state/09_poll_agent_events.rs`, `submit_agent_prompt`, intercepts local actions before starting a turn. Some require an exact bare spelling; do not assume arguments on the worker’s command are accepted by the host action. |
| **Manage** | The native-only, exact bare matches in `src/agent_manage.rs`, `Tab::command`, open Agent tools and use pane-scoped `shob_manage` queries rather than submitting chat text. An initialized bundled worker and operation-specific eligibility may still be required (`src/agent_tools.rs`, `src/agent_bridge_rpc.rs`, bundled `desktop-manage.ts`). Arguments on these spellings follow a separate path. |
| **Worker** | An ordinary native `prompt` can reach the bundled dispatcher (`modes/rpc/rpc-mode.ts`, `dispatchOrderedUserInput` → `slash-commands/acp-builtins.ts`). Input hooks and skills run first. Builtins can consume the prompt, start a turn, or return a residual prompt; unmatched text proceeds to the session. Read-only Plan Mode blocks slash prompts. An idle native chat with a selected model is the reference path; busy input can be queued or rejected. |
| **Worker output** | `src/agent_bridge_rpc.rs`, `decode_event`, presents `command_output` as status text (64 KiB per event), not assistant output. `session_info_update` and `config_update` are not general desktop title/model synchronization; dedicated model and service-tier paths are separate. Do not mistake a receipt for synchronized pane state. |
| **Live menu** | `get_available_commands` and eligible `available_commands_update` frames supply dynamic names. `src/skills.rs`, `Catalog::from_commands`, keeps bounded skill, extension, file, custom and MCP prompt names with descriptions, not builtin entries, aliases, subcommands or operand hints. The static list still takes precedence in completion. |

**Worker primaries omitted from the static menu:** `/dump`, `/security`, `/share`, `/stats`, `/trace`, `/wt` (also `/worktree`). They can be typed, subject to prerequisites. `/models`, `/cd` and `/plugin` are instead examples of manually typed host spellings (bare `/cd` and `/plugin` only); `/force:<tool>` reaches the `/force` worker handler. A primary missing from both registries may still have a non-slash desktop equivalent, identified below.

**Safety:** ordinary native prompts can be saved in conversation history or recovery state (`src/app/state/10_start_agent_turn.rs`). Unhandled slash text can become model input; handled commands can mutate files or account state. Do not put credentials, redirect URLs, collaboration keys or MCP tokens into chat. Native `/session delete` uses the desktop confirmation; it is not a way to directly invoke the bundled session-file deletion handler.

### Exact native management slash routes

These are the matches in `src/agent_manage.rs`, not a list of worker command aliases. Settings, Skills, Memory, MCP, Plugins, History, Usage, Goals, Voice and Desktop can also be selected inside Agent tools.

| Agent tools tab | Static menu | Additional exact typed spelling | What it does not imply |
| --- | --- | --- | --- |
| Memory | `/manage`, `/memory` | — | `/memory <verb>` is a worker text command, not a panel selection. |
| Settings | `/runtime-settings` | — | `/settings` opens Shob preferences; the runtime panel edits available runtime preferences, not desktop appearance or every upstream setting. |
| Skills | — | — | The tab has registry workflows; exact `/skills` opens Shob Settings → Skills instead. |
| Plugins | `/plugins`, `/marketplace` | `/plugin` | The two menu names open the same native tab, not different startup subcommands. |
| MCP servers | `/mcp` | — | `/mcp help` and other arguments can reach the worker; they do not select controls inside the panel. |
| History | `/history`, `/rewind`, `/checkpoints` | `/checkpoint` | Bare `/rewind` opens history rather than immediately restoring anything. `/branch` and `/tree` are not aliases on this route. |
| Usage | `/usage` | — | `/usage show` and `/usage reset …` are distinct worker paths; a report of available credits is not a redemption picker. |
| Voice | `/live`, `/dictation` | — | Open the controls; no automatic call or microphone capture on command submission. |
| Goals | `/goal` | `/goals` | Bare `/goal` opens controls; it is not the upstream toggle or the `/goal <objective>` syntax. |
| Desktop | `/desktop`, `/computer` | — | Bare `/computer` selects the Desktop tab; `/computer on/off` can reach the worker prelude toggle. Choosing `/computer` in completion first leaves a space for arguments. |

## Modes, models and provider setup — 24

Pinned `slash-commands/builtin-modes.ts`; worker counterparts in the same relative file. Desktop plan: `src/app/state/agent_plan.rs`, `src/agent_plan.rs`; provider/model picker: `src/app/state/16_render_agent_auth.rs`.

| Pinned command | Native desktop coverage |
| --- | --- |
| `/security` | **Partial · worker only.** Setting-gated command with text results (`status`, `scans`, `show`, `compare`, `cloud scans/status`) and operations including plan, scan, cancel, import/export, disposition and cloud start/pull. `validate` can return a prompt. No native security operation panel. |
| `/settings` | **Partial · menu → host.** Opens Shob Settings. `/runtime-settings` opens the separate runtime preferences editor; neither is the full pinned settings/appearance surface. |
| `/setup [providers]`, `/providers` | **Partial · equivalent.** `/auth` and Add providers cover sign-in, keys and compatible providers. No `/setup` alias routing or combined provider/web-search wizard. |
| `/plan [on/off/prompt]` | **Partial · menu → host.** Bare toggle, read-only gate, proposal, feedback, implement and skip. No upstream explicit set/on/off or one-submission plan-and-prompt syntax. |
| `/plan-review` | **Partial · equivalent.** Plan card opens, copies and saves the proposal. Not the full reopen/edit/annotate/delete-section/undo/model-selection flow. |
| `/vibe [prompt]` | **Missing.** Persistent read-only orchestration using fast/good worker sessions. |
| `/precise [prompt]` | **Missing.** Quality check and automatic continuation mode. |
| `/goal [objective]`, `set`, `show`, `pause`, `resume`, `drop`, `budget` | **Partial · menu → manage.** Native objective, progress, pause/resume, budget and drop controls are separate from upstream slash verbs and toggle semantics. |
| `/guided-goal [rough objective]` | **Missing.** No interview-to-goal workflow. |
| `/loop [count/duration] [--while/--until condition] [prompt]` | **Missing.** No repeat-on-yield, prompt replacement, one-shot steer, suspend or disable controls. |
| `/queue <message>` | **Partial · menu → host.** `/queue`, `->` and `=>` split sequential numbered, alphabetical or Roman lists; reorder, edit, remove and Send now. Plain text only, 16 pending messages; no rich-atom splitting or withdrawal after runtime acceptance. `/follow-up` and `/steer` have distinct behavior. |
| `/model [selector]`, `/models` | **Partial · menu/typed → host.** Opens model picker with optional search. Provider/id search, effort and favorites are not upstream fuzzy resolution, `@role`/`^`, suffix parsing, role editing or fallback chains. |
| `/switch [selector]` | **Partial · menu → host.** Opens chat-only model picker with optional search. Same selector differences as `/model`; lifetime follows Shob’s model state. |
| `/fast [on/off]` | **Partial · menu → worker.** Native priority service and feedback when supported. `/quick` reduces reasoning instead; on ACP, bare `/fast` remains a reasoning shortcut. |
| `/ultrafast [on/off]`, `/fast ultra` | **Partial · menu → worker.** Highest available tier, with a runtime receipt and possible fallback; not a comprehensive per-provider tier or price display. |
| `/slow [on/off]` | **Partial · menu → worker.** Flex or low-priority service where supported; no comprehensive effective-tier, cooldown and reset controls. |
| `/skillful [on/off/toggle/status]` | **Partial · menu → worker.** Session skill-listing override and text status, separate from invoking skills. No live state control in the composer. |
| `/extended-context [on/off/toggle/status]` | **Partial · menu → worker.** Session preference and text status. Token limit display alone is not the effective large-window control. |
| `/computer [on/off]` | **Partial · menu → manage/worker.** Bare opens native Desktop controls; explicit mode arguments configure the worker prelude where available. Local window access and the Shob browser pane are distinct from upstream computer-use mode. |
| `/ratchet [flow and goal]` | **Partial · menu → worker.** Kickoff can stream an ordinary turn when required capabilities are enabled; no native flow picker/progress board. |
| `/prewalk [into]`, `restart [from] [into]`, `off` | **Partial · menu → worker.** One-shot handoff and text receipt; no role picker or persistent armed-state control. |
| `/modelpreset [list/save/switch/delete/clear]` | **Partial · menu → worker.** Lists and operations in text, without saved-preset picker or general synchronization of a worker model change with Shob’s picker. |
| `/sampling [temperature/top_p/top_k] [value/default]` | **Partial · menu → worker.** Reports, overrides and resets in text; no interactive editor with model-specific guidance. |
| `/effort [level]` | **Partial · menu → host.** Picker or `/effort`/`/thinking` with a model-advertised level or `inherit`. Bare slash gives guidance rather than opening the upstream selector. Shob reapplies its choice before prompts. |

## Collaboration, reports and clipboard — 11

Pinned `slash-commands/builtin-collaboration.ts`; also `modes/controllers/command-controller.ts` and `ui/overlays/pickers/{copy-selector,link-browser}.tsx`.

| Pinned command | Native desktop coverage |
| --- | --- |
| `/advisor [on/off/toggle/status/dump/configure]` | **Partial · menu → worker.** Enable/disable and textual reporting where implemented. No advisor configuration overlay, live model/backlog or multi-advisor UI. |
| `/export [--themes] [path]` | **Partial · menu → host/worker.** Bare opens a JSON or offline HTML save dialog. Explicit worker arguments and theme selection are separate from the native export dialog. |
| `/trace` | **Partial · worker only.** Can start the stats server and report a trace URL; no native open-session-trace action. |
| `/dump [all/anon]` | **Partial · worker only.** Request sidecar and full/anonymized archive paths can be reported. No native transcript-to-clipboard or raw-context review flow. Desktop JSON export is not anonymization. |
| `/share` | **Partial · worker only.** Upload and link receipt can run through the worker; no native sharing review/control. Share latest result to a local thread is different. |
| `/collab [start/view/list/status/stop]` | **Missing.** Relay host, read-only/control invitations, QR link and participant panel. |
| `/join <link>` | **Missing.** Guest replica, restriction gates and attributed guest prompts. |
| `/leave` | **Missing.** Guest disconnect/return. |
| `/browser [headless/hidden/visible/show/headful]` | **Partial · menu → worker.** Worker browser mode and text feedback, separate from the `@browser` desktop mention and pane. |
| `/copy [code/cmd/command/link/url/local]` | **Partial · menu → host.** Bare copies the last nonempty assistant reply; rows have copy actions. No upstream target picker or operand shortcuts. |
| `/open [link/url]` | **Missing.** No last-conversation-link lookup or conversation link browser. General web navigation is not that lookup. |

## Session controls, reports and navigation — 23

Pinned `slash-commands/builtin-session.ts`. Desktop sources include `src/session_context.rs`, `src/conversation_header.rs`, `src/agent_manage/usage.rs` and `src/app/state/sidebar_thread_menu.rs`.

| Pinned command | Native desktop coverage |
| --- | --- |
| `/secrets [list/add/rm]` | **Missing.** No session secret inventory, masked vault add/overwrite, `@s:` completion or deletion. Masked provider-auth and extension inputs are not a vault. |
| `/schedule <duration/time/reset> <prompt>`, `list`, `cancel` | **Missing.** No delayed or quota-reset execution scheduler. Snoozing and queueing are different. |
| `/todo` | **Partial · menu → worker.** Checklist and text reports; supported text operations include export/import, append, start, done, drop and rm. Not the upstream phase editor, clipboard, expand/collapse or guaranteed immediate checklist synchronization on every text mutation. |
| `/session [info/pin/unpin/delete]` | **Partial · menu → worker/host.** Text runtime details and explicit account pin/unpin; no equivalent account picker. Native `delete` is intercepted by Shob thread confirmation rather than the upstream delete-and-start-successor workflow. |
| `/jobs [full]`, `kill <id/all>` | **Partial · menu → worker.** Listing and cancellation in text, plus desktop job controls where applicable; not the complete grouped tree, pipe stream and per-job detail workflow. |
| `/usage [show]`, `reset [provider/account]` | **Partial · menu → manage/worker.** Usage tab provides account/limit summaries, windows, refresh and saved-reset credit information. Explicit text reset can spend a credit; no equivalent native redemption selector. ACP account usage is separate. |
| `/stats [--port/-p <port>] [--host <host>]` | **Partial · worker only.** Can launch a browser dashboard; no native dashboard launch/settings control. |
| `/perf [days]` | **Partial · menu → worker.** CPU/stall report as text, not a native report panel or transport timing plot. |
| `/changelog [full/last [N]]` | **Partial · menu → worker.** Release notes as text, not the upstream quick/full/last-N overlay. |
| `/hotkeys` | **Supported · menu → host.** Opens desktop Keyboard shortcuts; the palette runs those desktop actions. Does not claim identical bindings. |
| `/tools` | **Partial · menu → worker.** Active/available tool report; not a live definition and availability inspector. |
| `/context` | **Partial · menu → host.** Opens context inspector with usage, breakdown where supplied, paged transcript and export. Not every upstream injected component, free buffer or content detail is inspectable. |
| `/extensions`, `/status` | **Missing as a unified control center.** Plugins, Skills, Settings and MCP have separate native surfaces; no equivalent source inspector and controls across rules, hooks, commands, prompts, context and instructions. Neither spelling opens those tabs. |
| `/agents` | **Missing.** No definition hub with source filters, model/pattern, advisor/prewalk overrides or generated definitions saved by scope. Custom bots and live workers are different entities. |
| `/git [revision]` | **Partial · equivalent.** `/diff`, Changes, branch switching and commit affordances, not the full revision argument/split staging workflow. |
| `/local [name]` | **Missing.** No session `local://` artifact picker, path completion and editor handoff. General project files are another scope. |
| `/hub`, `/subagents` | **Partial · host alias in menu.** Opens Subagents and supports reported worker inspection. The primary `/hub` and full upstream hub semantics do not follow from that alias. |
| `/branch`, `/rewind` | **Partial · manage alias in menu.** History provides checkpoint/turn selection and recovery in a separate thread, retaining the original. No primary `/branch`, full branch lane picker, in-place tree navigation or upstream re-answer/undo semantics. |
| `/fork [pane/window/tab]` | **Partial · menu → host.** Bare creates a related thread seeded with recent context. The History tab separately branches a saved native history point; no upstream slash placement choice (`tab` is a value alias for `window`). |
| `/tree` | **Missing.** No general history graph with branch filters, labels, switch, summarize-and-switch and custom summary. History checkpoints and related threads are narrower. |
| `/login [provider/redirect]` | **Partial · menu → host.** Opens provider auth with optional filter. Browser OAuth/manual response uses the provider dialog; do not paste redirect URLs into chat. No literal redirect slash routing. |
| `/logout [provider]` | **Partial · menu → host.** Opens account management with optional filter; not the complete per-account local sign-out versus revoke flow. |
| `/mcp` | **Partial · menu → manage/worker.** Native server management and separate worker verbs; see below. |

## Lifecycle, workspace and maintenance — 27

Pinned `slash-commands/builtin-lifecycle.ts`; includes `/reload`, which is in the lifecycle group, not plugins. A wire command alone does not provide a slash or desktop action.

| Pinned command | Native desktop coverage |
| --- | --- |
| `/ssh` | **Partial · menu → worker.** Help/list and typed add/remove (`rm`) for supported scope/options; no dedicated flow for discovery, review and every upstream option. |
| `/new` | **Supported · menu → host.** Starts a new chat in the project; the old thread stays available. |
| `/fresh` | **Partial · menu → worker.** Resets provider stream state while preserving transcript, with text feedback; no dedicated control for inspecting provider sessions. |
| `/clear` | **Missing.** No equivalent to clearing model context in place while retaining the session. `clear_context` on the wire is not this host action. |
| `/delete` | **Partial · equivalent.** Desktop Delete thread confirmation, also reached through `/session delete`; no literal `/delete` that drops the current upstream session and starts its successor. |
| `/compact [mode] [focus]` | **Partial · menu → host.** Bare and focus instructions use the dedicated native compaction request when the matching worker is active and idle. A mode word is not a native selector for `remote`, `snapcompact`, `handoff`, `spotlight`, `shake`, `smolscan` or `soft`; no equivalent mode/focus validation, savings or deferred-yield selection. |
| `/reload [tree] [keep]`, `/refresh` | **Partial · both in menu → worker.** Reloads context sources, optionally including live subagents or keeping the prompt cache. Not an interactive changed-source review or a guarantee that all extensions/tools hot-reload. |
| `/shake [elide/images/thinking]` | **Partial · menu → worker.** Typed compaction modes with text output rather than native mode selection. |
| `/handoff [focus]`, `--local` | **Partial · menu → worker.** Summary/compaction and model-free brief path via worker where prerequisites hold; no desktop handoff flow that picks up the brief. |
| `/resume [session ID]` | **Partial · menu → host.** Opens Shob thread search; saved native chat may reopen its own runtime session. No upstream current/all-project family selector, direct ID/global fallback or `@claude`, `@codex`, `@agy` imports. |
| `/pin [session ID]` | **Partial · menu → host/worker.** Bare toggles the sidebar pin; explicit worker pin is a different store, not shared resume-list state. |
| `/unpin [session ID]` | **Partial · menu → host/worker.** Bare clears the sidebar pin; explicit worker unpin is distinct. Neither spelling pins a provider account. |
| `/btw [question]` | **Partial · menu → host.** Bare opens a seeded side thread, not a non-steering question overlay with background answer, history, cancel, copy, inject, retry and branch. |
| `/tan <work>` | **Missing.** No slash action launching a persisted tangential agent with the draft and images. |
| `/omfg <complaint>` | **Missing.** No complaint-to-rule generation and review workflow. |
| `/cleanse [request] [--all] [--tests] [-n agents] [-m model]` | **Missing.** No checker picker, parallel repair board or result flow. |
| `/retry` | **Partial · menu → host.** Restores the interrupted prompt to the composer without sending; not the worker’s recovery trigger or full upstream retry semantics. |
| `/debug` | **Missing.** No upstream debug menu (`open-artifacts`, `performance`, `work`, `dump`, `memory`, `logs`, `system`, `terminal`, `protocols`, `request`, `raw-sse`, `remote-debugger`, `transcript`, `clear-cache`). Standalone desktop diagnostics are narrower. |
| `/memory` | **Partial · menu → manage/worker.** Native search, remember, preferences, statistics, queue, consolidation and reviewed clear. Argumentful worker commands are separate; no equivalent for all backend diagnostics and `mm` history/seed/scope operations. |
| `/rename [title]` | **Partial · menu → host/worker.** Bare starts Shob rename, and Conversation actions can regenerate a title. A worker-side title change does not automatically update the Shob thread title via `session_info_update`. |
| `/move [path]`, `/cd` | **Partial · menu/typed → host/worker.** Bare opens a folder picker. Explicit typed path can move the worker, not necessarily rebind Shob’s cwd/resume pointer/catalog as one operation. |
| `/wt [branch]`, `/worktree` | **Partial · worker only + equivalent.** Worker worktree handoff/move and Shob worktree creation/switching are different. No integrated move-with-changes result or rebinding established. |
| `/add-dir <path>` | **Partial · menu → worker.** Session multi-root addition with text receipt; a separate project does not add a root to the same session. |
| `/remove-dir <path>` | **Partial · menu → worker.** Removes a session root with text feedback, not a native membership editor. |
| `/dirs` | **Partial · menu → worker.** Text workspace-directory report. |
| `/exit` | **Supported workflow · equivalent.** Desktop Quit where available (`src/background_tray.rs`); no slash interception. Closing to background is not quitting. |
| `/restart` | **Missing.** No same-flags restart restoring the live runtime session and running subagents. Saved Shob history is narrower. |

## Plugins, skills, commit and controls — 10

Pinned `slash-commands/builtin-{marketplace,skills,commit,control}.ts`. Native plugin and skill sources: `src/agent_manage/{plugins,skills}.rs`, bundled `desktop-plugins.ts` and `desktop-manage.ts`.

| Pinned command | Native desktop coverage |
| --- | --- |
| `/marketplace` | **Partial · menu → manage/worker.** Native source browsing, catalog, install and reviewed source changes. Explicit worker verbs include `add`, `remove`/`rm`, `update`, `install`, `uninstall`, `upgrade`; not every CLI flag or upstream selector has a direct UI equivalent. |
| `/plugins`, `/plugin` | **Partial · menu/typed → manage/worker.** Installed inventory, discovery, scoped enable/disable, features and configuration where exposed. No arbitrary plugin-defined UI; refresh/reload does not imply every running hook has been replaced. |
| `/skills` | **Partial · menu → host; separate Manage tab.** Settings lists local skills. Agent tools → Skills provides registry search, review, install and removal workflows. The pinned `/skills` verb tree (including learned/forget and global/project variants) does not dispatch as such through the bundled text registry. |
| `/commit [instructions]` | **Partial · menu → worker.** Selective draft and prompt for agent-owned changes where enabled; Shob’s generic commit affordance is not that ownership workflow. |
| `/force <tool> [prompt]`, `/force:<tool>` | **Partial · menu/typed → worker.** Next-tool selection or residual prompt in text; no live tool suggestions or armed-state control. |
| `/live` | **Partial · menu → manage.** Voice tab manages live calls and dictation rather than immediately starting the pinned realtime overlay; depends on microphone and provider support. No implication of full upstream call UX. |
| `/record` | **Missing.** No replayable screen recording control. Transcript persistence or microphone capture is not a recording of the interface. |
| `/pause` | **Missing.** No global main/child/advisor pause gate, unsettled-work display and resume panel. Stopping a turn, pausing a queue or pausing a goal are separate. |
| `/forget-approvals` | **Partial · menu → worker.** Clears runtime remembered grants. Not a consolidated control for Shob’s separate host exact-action approvals. |
| `/quit`, `/q` | **Supported workflow · equivalent.** Same desktop Quit as `/exit`; literal slash and bare words are not intercepted. |

## Dynamic names and composer behavior

Pinned and bundled `extensibility/custom-commands/loader.ts`, `extensibility/slash-commands.ts` and `slash-commands/available-commands.ts`; also pinned `modes/controllers/input-controller.ts`. An initialized worker supplies live dynamic completion. User/profile/project extensions are not a fixed denominator.

| Command source or interaction | Native desktop coverage |
| --- | --- |
| `/init` | **Supported.** Embedded repository-instructions prompt, discoverable as a live file command unless shadowed. |
| `/green` | **Supported.** Bundled CI iteration prompt; the command name is not `/ci-green`. |
| `/review [dir] [ref/#PR/!MR] [instructions]` | **Partial.** Bundled review workflow, selectors and editor via generic dialogs, not all argument hints or rich choice metadata; remote dependencies unverified. |
| `/annotate` | **Missing.** The pinned `last`, `session`, `code-review`, path/quoted-text input, inline annotation and paste-without-sending flow is not registered by the bundled loader. Retained utilities do not register a command. |
| `/autoresearch [goal/off/clear]`, `clear --keep-tree/--reset-tree` | **Partial.** Bundled extension start/resume, tools and notify paths; no full experiment dashboard/widget or argument completion. |
| `/skill:<name> [args]`, `/skill:<namespace>/<name>` | **Supported** for discovered invocation and typed arguments; **partial** inline selection/chips, source inspection, hidden-skill visibility and behavior while busy. The Settings list and live worker catalog are different surfaces. |
| Extension and user/project TypeScript commands | **Partial.** Live names/descriptions, manually typed arguments and generic dialogs. No extension argument completer, full source inspector or TUI UI bridge. Choosing the command usually submits the bare name. |
| Markdown commands and prompt templates | **Partial.** Named expansion and supported argument substitution; no complete source metadata, independent template discovery or `side: true` off-transcript dispatch. |
| Argument completion and shorthand | **Missing** upstream contextual operands/subcommands, inline action/draft preservation, frecency and collision-aware alias help. **Missing** bare `exit`/`quit`/`q`, optional bare aliases with repeat-to-confirm, and interactive `!`/`!!` shell and `$ ` / `$$ ` Python drafts with context inclusion/exclusion. Native `/queue`, `/steer`, `/follow-up` and `/stop` are separate host controls. |

## MCP server and prompt workflows

Pinned `modes/controllers/mcp-command-controller.ts`, `ui/overlays/panels/mcp-add-wizard-model.ts`; native `src/agent_manage/servers.rs`, bundled `desktop-mcp.ts` and `slash-commands/helpers/mcp.ts`. ACP integrations do not manage native session MCP servers.

| Pinned workflow | Native desktop coverage |
| --- | --- |
| `/mcp [help/list]` | **Supported core workflow.** Bare opens a scoped server inventory with status and refresh; `help` and `list` have worker text paths. No live server-name operand completion. |
| `add`, `remove`/`rm`, configuration | **Partial.** Native add/edit form, transport, project/user scope, connection details, masked credential controls where supported and reviewed removal; not the complete upstream guided auth/discovery wizard. Avoid token arguments in chat. |
| `test`, `reconnect`, `reauth`, `unauth` | **Partial.** Native Test, Connect/Reconnect, Sign in/Reauthorize, Sign out and disconnect, including browser re-open/cancel where available. Worker text verbs are a distinct subset; text `reconnect` and `unauth` are not substitutes for the tab. Provider-side revocation, manual codes and every auth/transport combination are not established. |
| `enable`, `disable`, `reload` | **Supported core workflow.** Native reviewed controls and live manager reload. Text `reload` can merely refresh command metadata and should not be read as equivalent to the Manage action. |
| `resources`, `prompts`, `notifications` | **Partial.** Scoped resource and prompt catalogs and worker text listings; no complete notifications/subscriptions interface. |
| `/<server>:<prompt> [args]` | **Partial.** Discovered names can execute as live custom commands. No schema-driven argument UI; late changes, name collisions and elicitation need desktop verification. |

## Extension dialogs and focused workers

- **Dialogs:** `src/agent_bridge/worker_host.rs` handles confirm, select, multiline editor, plain and masked input, as well as bounded native forms and targeted cancellation. Select still only carries string labels; arbitrary HTML/scripts, swipe-card UX, uploaded form answers and the full structured `askDialog` bridge are not established. Timeout is distinct from dismissal. Notification/error text is not a severity-aware widget or inspector. General extension status/widgets/header/footer, editor get/set/paste, terminal input, custom overlay shortcuts and theming are not implied by the dialog bridge.
- **Approvals:** native permission modes, tool-scoped dialog decisions, allow once, deny and remembered decisions where offered do not establish parity for every runtime policy/grant scope. Runtime decisions and Shob host grants are distinct stores. Test revoke as well as grant.
- **Workers:** inspect a reported worker from chat or `/subagents`, see progress/transcript/report, and return to the list (`src/subagent_chat.rs`, `src/app/state/17_render_chat_message.rs`). Full upstream all/running/done/parked filters, follow, branch hierarchy and activity filters are not implied. The full focused session command set (including child-targeted model/effort, compaction context/reporting, retry and mutations with restricted verbs) is not exposed merely because the worker subscription/list/steer/cancel RPCs exist. Related-thread fork, side chat and sharing via `@thread:` are desktop workflows, not guest collaboration or native upstream worker focus. Compare pinned `slash-commands/subagent-commands.ts` and `modes/controllers/session-focus-controller.ts`.

## Desktop verification still required

- Compare `/`, `/help`, aliases, typed-only commands, palette and completion acceptance before/after worker startup and catalog changes. Include argumentful versus exact Manage forms, shadowing, hidden skills and malformed input.
- Exercise a host action, Manage query, report, mutation, residual prompt and unknown command. Check visible results, history/recovery, busy/cancel behavior, inadvertent model calls, titles/model/cwd and behavior after restart.
- Use disposable projects, isolated profiles and test credentials for history/fork/rewind, scoped deletion, plugins and skills, approval revocation, forms and MCP auth/late prompt changes. Check desktop and worker stores independently. No runtime checks were run for this inventory.
