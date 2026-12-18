# Shob Desktop runtime settings parity

Shob uses upstream’s own defaults and configuration layers. The inventory below tracks desktop controls, not whether a setting works when loaded from configuration.

**Source audit, not an interactive pass.** At the baseline inspected, Shob has a native model picker, an Integrations panel and its own settings, but no editor for the upstream settings registry. Of **699 registered keys**, **11** have narrower desktop controls and **688** have no corresponding preference. None has a confirmed complete desktop equivalent at the registry level. Individual actions such as entering an API key are assessed separately below. A missing preference does not mean the runtime ignores a config file or that the underlying action is impossible.

- **Supported**: a discoverable GPUI path reaches the stated action in source, not proof it passed a desktop test. **Partial**: some control over that behavior, but different scope, persistence, options or coverage. **Missing**: no corresponding native control found; fixed behavior, a runtime command, editing files, or asking the agent do not count.
- Paths in the upstream columns are relative to `/home/sera/Desktop/oh-my-pi/packages/coding-agent/src/`. **C** = `modes/controllers/selector-controller.ts`; **W** = `ui/overlays/settings/settings.tsx`. Shob paths are checkout-relative; **S** = `src/app/state/`, **R** = `runtime/packages/coding-agent/src/`. `runtime/UPSTREAM` identifies the bundled fork; the upstream working tree, not that pin alone, is the reference. Line numbers locate the inspected source, not a UI test result.
- The count covers setting IDs, not runtime-selected provider names, individual array values, arbitrary extension keys, or nested `models.yml` fields. The latter and the non-registry dialogs have separate checklists below. Terminal-specific preferences remain in scope for inventory; “Missing” does not imply that GPUI should emulate a terminal.

| upstream surface | Keys | Supported | Partial | Missing |
|---|---:|---:|---:|---:|
| Appearance | 60 | 0 | 4 | 56 |
| Model | 63 | 0 | 2 | 61 |
| Interaction | 73 | 0 | 3 | 70 |
| Context | 32 | 0 | 0 | 32 |
| Memory | 34 | 0 | 0 | 34 |
| Files | 27 | 0 | 0 | 27 |
| Shell | 14 | 0 | 0 | 14 |
| Tools | 90 | 0 | 0 | 90 |
| Tasks | 45 | 0 | 1 | 44 |
| Providers | 50 | 0 | 0 | 50 |
| Metadata without an editor | 38 | 0 | 0 | 38 |
| No panel metadata | 173 | 0 | 1 | 172 |
| Total | 699 | 0 | 11 | 688 |

## How to read the inventory

upstream registers domains in `config/all-settings.ts:1–141`. The inventory expands `modes/settings.ts:1788–1800` using `modes/magic-keywords.ts` (five IDs, including `workflow` for the word `workflowz`) and the five saved-reset settings from `session/settings.ts:1631–1745`. Declaration locations for the latter point to calls, not the shared factory. `config/settings-ui.ts:26–100` builds the host. `config/settings-defs.ts:1–76,194–296` determines which definitions actually produce a row; `W:314–346,416–448` supplies dynamic choices and filters conditions. Therefore **526** keys have UI metadata, but only **488** have a possible settings row before visibility conditions; **38** number/array definitions lack a supported editor and **173** have no panel metadata. Non-panel keys may still have a dedicated selector, a command or config-file use. `cli/config-cli.ts:102–237` lists, reads, sets and resets settings independently of the panel.

A condition name in the control column is the upstream visibility predicate (platform, active feature, or layer guard), not a desktop affordance. “credential” means the declaration marks the value sensitive, “risk” is an explicit warning and “RPC” means the runtime calls `pinDefault` **only if unconfigured** (`R/desktop-rpc.ts:72–82`, `R/config/registry.ts:832–841`). It does not override an existing configured value. The bundled domain files differ in `R/modes/settings.ts` (no inline-image dimension settings or tight-layout effect) and `R/telemetry-settings.ts` (OTLP export defaults off without panel metadata). The existence of a definition does not establish that its terminal effects run on desktop.

### Shob evidence for the key rows

A bare **Missing** in a key table uses the GPUI inventory boundary below. More specific verdicts use these anchors:

- **Settings**: sidebar Settings (`S/22_render_sidebar_thread_card.rs:949–957`) or the settings shortcut (`src/shortcuts.rs:54–55`, `S/shortcuts.rs:283–293`) opens `S/settings_navigation.rs:10–119,208–291,934–990`. Its content dispatch is Appearance, Themes, Voice, Keyboard shortcuts, Updates, Session restore, Archived threads, Local storage, ACP Agents, Skills and Browser. `src/settings.rs:210–288,418–551` stores Shob preferences, not arbitrary upstream setting IDs. `src/app/05_panechat.rs:965–1033` and `S/09_poll_agent_events.rs:812–1037` list and dispatch native composer actions, without an upstream settings window. Worker command discovery verifies the host hook and supplies skills (`src/agent_bridge_rpc.rs:874–896`); it is not a settings UI.
- **Appearance, Restore, Updates**: `S/23_render_settings_page.rs`; `S/24_toggle_restore_option.rs:159–237`. System/light/dark plus a single palette scheme; opening/reloading `settings.json` is theme-specific. Restore sessions and Save agent history are independent switches. Update controls concern Shob releases.
- **Cards**: `src/app/02_chat_output_expander.rs:1343–1406` and `src/app/03_chat_tool_card.rs:320–441,765–766` expose individual tool/thought expansion, not rendering defaults. **Plan**: `S/agent_plan.rs:9–25,326–497` toggles planning and offers manual save. **Permissions**: `S/15_render_agent_permission.rs:12–41`, `S/08_update_chat_mode.rs:288–305`, `src/agent_bridge.rs:11–27` and `src/agent_bridge/worker_host.rs:141–178` implement Ask for approval, Approve for me (existing workspace edits), Full access and exact-call session grants. They do not configure upstream’s four modes, per-tool map or folder list.
- **Voice**: `S/voice_models.rs:106–153,208–291,443–471,644–880` and `S/voice_dictation.rs:403–455,862–894` select local speech models/devices and expose the mic. **Skills**: `S/skills.rs:44–129` and `R/desktop-skills.ts:12–26` load and display skills, not editable discovery rules. **Browser**: `S/23_render_settings_page.rs:293–368` and `src/agent_bridge.rs:29–57` cover desktop browser support and `@browser`. **Usage**: `S/settings_navigation.rs:447–566,602–671` is ACP Agents usage, not the native upstream account dashboard.
- **Models**, **Effort** and **Auth** are the composer and Integrations routes traced below. `R/desktop-rpc.ts:66–107,142–147` initializes and watches settings for the worker cwd, reads model scope and additional directories, disables runtime auto-titles and disallows settings approvals. The RPC operations at `R/modes/rpc/rpc-mode.ts:2750–2772,2970–3085,3200–3295` include service tiers, picker data, queue modes, automatic compaction/retry, cache warming and account-specific logout. Their mere availability is **not** credited to GPUI.

## Settings dialogs and configuration workflows

| upstream action | Shob status and gap | upstream source |
|---|---|---|
| Open, navigate and close preferences | Partial — native Settings pages with a Workspace return action, not the ten upstream tabs and plugin page. | `slash-commands/builtin-modes.ts:309–313`; C:494–568; W:794–829 |
| Search across keys, labels, current values, warnings, descriptions and choices; jump between sections/results | Partial — Settings searches page title, description and group, and Enter opens the first match. | W:232–244,461–494,829–898; `S/settings_navigation.rs:20–36,208–247` |
| Display default, changed state and per-page counts; reset a setting | Missing — no upstream diff/reset view. | W:191–209,398–445,1068–1081,1137–1204 |
| Show applicable rows only; re-evaluate dependent settings; preserve project-provided lists | Missing — no schema conditions or project-layer guards in native Settings. | `config/settings-ui.ts:26–55`; W:416–448 |
| Toggle, cycle, select a filtered menu or step numeric choices | Missing for upstream keys — analogous widgets for unrelated app preferences do not bind these rows. | W:199–228,631–646,678–767,1156–1189 |
| Edit text/JSON arrays/maps, validate, retain errors, blank to unset, cancel edits | Missing — no general upstream value editor. | W:594–630,670–720,767–781; `ui/overlays/settings/line-edit.ts:78–98` |
| Mask credentials, show active environment note without copying a secret into config; warn on risky choices | Missing in settings — masked login fields are separate. | `config/settings-ui.ts:57–100`; `config/settings-defs.ts:232–258`; W:711–716,1179–1186 |
| Toggle multiple choices; reorder ordered lists | Missing — including compaction strategies and image URL backends. | W:716–719,782–791,1125–1130,1188–1202 |
| Load model-specific thinking, themes, extension composer shapes and deferred todo backends; sync active session | Partial — Effort choices only; no host registration or backend list in Settings. | C:494–545,871–894; W:314–341 |
| Preview a theme and restore on cancel | Partial — native palette cards, not upstream theme selection and rollback. | W:575–594; C:544–549 |
| Preview composer shape, status line presets/separators/context and snapcompact samples | Missing. | W:86–107,283–302,564–593,1303–1358 |
| Set a provider concurrency cap; show plan ceiling, validate positive input, clear one/all | Missing — no per-provider limits pane. | `ui/overlays/settings/provider-limits.tsx:20–158`; `session/settings.ts:216–255` |
| Inspect layered config, origin, paths and raw project/global values; overlay reads, XDG initialization | Missing — opening Shob’s app data folder is not a layer inspector. | `commands/config.ts:10–55`; `cli/config-cli.ts:102–237` |
| Persist or unset global settings while retaining higher layers and preset edits | Missing — upstream reads runtime/overlay/project/global/default and separately handles environment values and session presets. | `config/registry.ts:606–617,789–825`; `config/settings.ts:1369–1400,2296–2322` |
| Approve an agent’s `cfg://` write, including timeout denial | Missing — `R/desktop-rpc.ts:104` sets `settingsApproval: false`; ordinary tool approvals are not this flow. | `sdk.ts:1167–1171,2938`; `modes/settings.ts` (`ask.timeout`) |
| Plugins: inventory, installed scope/version, project shadowing, enable/disable npm and marketplace plugins | Missing — Skills is not the plugin manager. | `modes/view-model/overlays/plugin-settings.ts:13–74`; `ui/overlays/plugins/settings.tsx:450–615` |
| Plugins: feature switches, manifest string/number/boolean/enum or masked fields, refresh commands and skills | Missing — plugin keys are supplied by installed manifests, not fixed registry entries. | `ui/overlays/plugins/settings.tsx:620–754`; C:550–557 |
| Advisor editor: project/user WATCHDOG files, add/delete/enable, shared settings, name, model/effort, review cadence, backlog, tools, instructions, stats, quota, save/reload | Missing. | C:665–752; `ui/overlays/advisor-config/advisor-config.tsx:457–606` |
| Versioned setup wizard, skip/continue, glyph, composer, theme and color accessibility, update choice, sign-ins and default model | Partial — separate Appearance, Integrations and Models paths, no guided versioned setup. upstream itself skips renderer-specific scenes on native hosts. | `modes/setup.ts:52–175,197–247`; `ui/setup/wizard.tsx:29–50,106–135` |
| Reopen provider-only setup without marking onboarding complete | Partial — `/auth` or the picker’s Add providers button goes directly to Integrations, not the multi-step sign-in sheet. | `slash-commands/builtin-modes.ts:316–329`; `modes/setup.ts:239–247`; `ui/setup/scenes/sign-in.tsx:66–159` |

## Models and reasoning

**Models route:** Select model and effort in native chat (`S/13_render_shob_input_bar.rs:252–299`), `/model`, or the Choose model shortcut opens `S/08_update_chat_mode.rs:50–175`. `S/14_render_agent_auth_layer.rs:259–378,429–507,638–744` takes a matching worker’s availability snapshot or falls back to the main catalog. It filters ready providers and searches IDs/names by substring. `src/agent_auth.rs:175–226,244–284` keeps per-project availability separate from global auth/effort metadata. The UI uses `get_available_models` (`src/agent_bridge_rpc.rs:266–282,582`), not upstream’s richer `get_model_picker`.

**Selection scope matters.** `S/08_update_chat_mode.rs:306–402` updates all non-origin native panes and `default_agent_model` for an ordinary native choice; origin threads and transitions involving ACP have separate branches. Even the custom bot model row says “Choose the workspace model” (`S/custom_bots.rs:487–552`). An idle same-provider worker can receive `set_model`; otherwise the next launch can pass `--model` (`src/app/05_panechat.rs:286–357`, `src/agent_bridge_rpc.rs:435–471,664–696`). The RPC path does not request upstream role persistence (`R/modes/rpc/rpc-mode.ts:2970–2978`, `R/session/model-controls.ts:276–312`).

**Effort route:** `S/14_render_agent_auth_layer.rs:847–1116` renders a slider, fast control and reset; `S/07_on_pane_input_changed.rs:763–838` and `S/09_poll_agent_events.rs:971–1034` set the override. `src/app/05_panechat.rs:270–285` prefers live levels; `src/agent_bridge/worker_host.rs:85–99` accepts inherit/off/minimal/low/medium/high/xhigh/max, and `src/agent_bridge_rpc.rs:488–513,990–1030` coordinates the worker. `R/modes/rpc/rpc-mode.ts:3007–3029` does not advertise auto/inherit through the Pi-compatible level list. Inherit clears a local override, not upstream’s automatic effort algorithm. `R/session/model-controls.ts:616–668` distinguishes live changes from persistent defaults.

| upstream control | Shob assessment | upstream source |
|---|---|---|
| Open picker, browse connected models, highlight current choice, pick a concrete model | Supported — model pill, keyboard or `/model`; see Models route. | C:900–906,983–1041; `ui/overlays/pickers/model-picker.tsx:171–246` |
| Scope to a connected provider and search by ID/name | Supported — provider tabs, text filter, Tab/Shift-Tab and arrows/Enter. Shob also has stars and numbered selection. | `ui/overlays/pickers/model-picker.tsx:224–248,547–561` |
| Session-only switch and scoped subagent target without changing defaults | Partial — ordinary picks propagate to other panes; origin-thread exceptions are not an explicit temporary switch. | C:933–981,1035–1064 |
| Fuzzy match, `provider/model` prefix, `@role` search, `:level` / `:speed` and direct selector arguments | Partial — substring filtering only; no native selector parser or role scope. | `slash-commands/builtin-modes.ts:460–534`; `modes/view-model/overlays/model-browser.ts:729–803,875–985` |
| Recent/MRU, provider affinity and role ranking, all/chat/kinds filters, locked providers | Missing — stars are manually selected, not usage history or role sorting. | `ui/overlays/pickers/model-hub.tsx:73–138,550–622`; `modes/view-model/overlays/model-browser.ts:185–222,430–505` |
| Copyable selector, held/automatic roles, kind and capability badges; context, max output, costs, tiered speed/TTFT and samples | Missing as a model comparison view — the selected model’s effort control is not this preview. | `ui/overlays/pickers/model-browser.tsx:176–315` |
| Warn when current history exceeds target context; preview compaction and show its source | Missing from the picker. Worker maintenance is not a warning. | `ui/overlays/pickers/model-browser.tsx:90–123,209–221,265–279`; C:949–966 |
| Per-model compaction base, fixed trigger, percentage, preview, confirmation and reset | Missing — `/compact` runs an operation, not policy editing. | C:1355–1390; `modes/view-model/overlays/model-hub.ts:80–102` |
| Manually refresh a provider and inspect idle/cached/empty/offline/auth failures | Partial — picker re-queries a live catalog and Integrations has discovery retry; no per-provider online refresh or diagnostic state. | `ui/overlays/pickers/model-hub-state.ts:603–625,2139–2149`; `cli/models-cli.ts:265–299` |
| Provider login from hub and return to the same provider | Partial — picker’s plus button opens Integrations; no locked-row login-and-reopen target. | C:1334–1344,1498–1503 |
| Open provider’s access management page | Missing. | C:1338; `ui/overlays/pickers/model-hub-state.ts:2146` |
| Choose a provider mark, built-in logo, picture file or reset | Missing — static icons are not configurable provider marks. | C:1451–1494; `ui/overlays/pickers/provider-icon-selector.tsx:90–120,344–390` |
| Assign or clear default role and its thinking level, with explicit project/global scope | Partial — Shob workspace default; no layered assignment, clear-to-auto or shadow indicator. | C:1132–1237; `config/settings.ts:2296–2359` |
| Assign chat roles `smol`, `slow`, `vision`, `plan`, `commit`, `tiny`, `memory`, `task`, `advisor`, `widget` | Missing for each role. | `config/model-roles.ts:56–67`; C:1132–1237 |
| Assign kind roles `image`, `web`, `speech`, `dictation`, `judge` | Missing for each role — selecting a Shob speech model is separate. | `config/model-roles.ts:68–91` |
| Create custom roles, set or clear them, configure role tags, colors and visibility | Missing. | `config/model-roles.ts:126–165`; `ui/overlays/pickers/model-hub-state.ts:1815–1909` |
| Quick-role cycle, add/remove and reorder stops, select by role | Missing — model favorites do not set `cycleOrder`. | C:1040–1051,1344–1354; `ui/overlays/pickers/model-hub.tsx:209–245` |
| Set session-only Task override or persistent per-agent models, tiers, effort ceilings, compaction, caches and account pools | Missing — not equivalent to a Shob bot’s workspace model. | C:1051–1064; `task/settings.ts`; `config/account-pools.ts:9–72` |
| Create, reorder, edit effort and clear fallback chains by role, model or provider wildcard | Missing. | C:1319–1332; `ui/overlays/pickers/model-hub-state.ts:1369–1390,1841–1890` |
| List, save, switch, cycle, clear and delete presets; retain session-only preset edits on resume | Missing for each operation. | C:1391–1416; `slash-commands/builtin-modes.ts:888–930`; `config/settings.ts:2504–2618` |
| Pick an advertised conventional effort, reset to inherited behavior, cycle via a configurable shortcut | Supported — slider and `/thinking` for available levels; cycle is unbound by default (`src/shortcuts.rs:84–87`; `S/shortcuts.rs:418–422,448–483`). | C:2936–2950; `slash-commands/builtin-modes.ts:816–864` |
| Auto effort, automatic ceiling, provider-specific nonstandard levels, frozen slider reason and role-level clamps | Missing as controls — the host has a fixed accepted vocabulary and hides an off-only ladder. | `modes/view-model/overlays/model-picker.ts:78–128`; `session/model-controls.ts:616–668` |
| Adjust effort while previewing a prospective model and preserve it when closing on the current row | Partial — Shob’s slider edits the selected model, not an uncommitted highlighted row. | C:1065–1071; `modes/view-model/overlays/model-picker.ts:17–44` |
| Priority `/fast`, `/ultrafast`, flex or lower-priority `/slow` and family-specific service tiers | Missing — Shob’s identically named Fast option selects low reasoning, not priority billing/service. | `slash-commands/builtin-modes.ts:535–546`; C:933–945 |
| Inspect, set and reset session temperature, top-p and top-k | Missing for all three parameters. | `slash-commands/builtin-modes.ts:776–815` |

## Providers, credential ownership and accounts

**Auth route:** `/auth` or Models → Add providers → Integrations (`S/09_poll_agent_events.rs:949–960`, `S/14_render_agent_auth_layer.rs:638–661`). `S/16_render_agent_auth.rs:84–161,266–348,506–681` renders the searchable list, credential actions and input. `S/08_update_chat_mode.rs:50–78,430–493,588–692` handles masked entry, submission and invalidation. `src/agent_auth/client.rs:15–131,149–266` starts the bundled `providers` helper in an isolated temporary cwd, not the open project. `R/desktop-providers.ts:27–124,323–356` builds method/availability rows and uses the discovered upstream auth storage. `S/09_poll_agent_events.rs:118–155` handles browser, output, prompt and completion events. This is distinct from the more granular account RPC.

| upstream action | Shob assessment | upstream source |
|---|---|---|
| Browse and filter providers by ID/name; distinguish configured services | Supported — Connected and Services groups, name/ID search and retry. | `ui/overlays/pickers/oauth-selector.tsx:112–175` |
| Group login methods and aliases, honor disabled-provider visibility, show unavailable reason | Partial — method flags and ready state; desktop grouping is by connection rather than upstream login group. | `ui/overlays/pickers/oauth-selector.tsx:123–162,255–288` |
| Show source (including exact environment variable), check each credential’s validity, surface pending/invalid | Partial — stored versus external and stored-unavailable messaging, no per-entry validity probe or exact source display. | C:2743–2784; `ui/overlays/pickers/oauth-selector.tsx:255–286` |
| Connect or replace a literal single-line API key where offered | Supported — masked input, optional setup prompts, upstream credential store. Desktop rejects commands and environment references resolving to values. | C:2549–2596; `R/desktop-providers.ts:70–107` |
| Configure credential via environment, executable source or structured config | Missing as direct editing; already configured external sources may be detected. | `config/models-config-schema-bundle.ts:442–459`; `session/auth-broker-config.ts:170–188` |
| Initiate OAuth or reauthenticate; open an HTTP(S) URL and answer provider questions | Supported for the browser/ordinary prompt path — submitted lines go to the active helper. Individual provider success is unverified. | C:2549–2578; `ui/setup/scenes/sign-in.tsx:118–145` |
| Device instructions, interactive setup, risk acknowledgement and progress | Partial — text and response field only, no specialized device sheet or code-copy action. | `ui/overlays/panels/login-dialog.tsx:145–278,412–458` |
| Copy full sign-in link, separate local launch link, browser-session capture and redirect paste racing a callback | Missing as dedicated flows — helper sends `url` and ordinary prompts, not `launchUrl`, `onBrowserSession` or `onManualCodeInput`. A generic reply only works when prompted. | C:2567–2595; `slash-commands/builtin-session.ts:814–840` |
| Cancel login and return to editor | Partial — closing drops the login task and kill-on-drop helper (`S/08_update_chat_mode.rs:201–219`); not the upstream abort signal and explicit decline/cancel outcome. | C:2544–2566,2620–2636 |
| Refresh catalog after login and adopt a default when none was selected | Partial — online provider refresh except offline, catalog/worker invalidation, but no matching post-login default adoption in the completion handler. | C:2596–2603; `R/desktop-providers.ts:108–117` |
| Confirm account identity, organization, follow-up actions and storage destination | Missing — generic completion, not an identity summary. | C:2597–2620 |
| Disconnect stored credentials | Partial — **Disconnect iterates every stored credential for that provider**, not a single selected account (`R/desktop-providers.ts:119–124`). An externally configured source may still supply credentials. | C:2638–2723; `slash-commands/helpers/logout.ts:135–185` |
| Choose one account, local sign-out versus remote disconnect, open connection manager, report remaining source or revocation errors | Missing — no account chooser or separate operation. | `modes/view-model/overlays/logout-account-selector.ts:1–14`; C:2641–2723 |
| Pin, inspect or unpin an OAuth account for a session | Missing — unrelated to pinning a conversation. | C:2790–2841; `slash-commands/builtin-session.ts:221–236,475–545` |
| Native provider usage, active identities, unavailable accounts, limits/history heatmap, detail refresh | Missing — Usage in ACP Agents is a separate data source. | C:590–661; `ui/overlays/panels/usage-dashboard-model.ts:454–475` |
| Choose an eligible account and spend a saved usage reset; configure consent by window/provider | Missing — no native reset selector or consent policy editor. | C:2843–2914; `slash-commands/builtin-session.ts:581–606`; `session/settings.ts:1631–1787` |
| Pause opt-in with reason, account policy/reserves, broker URL/token, vault encryption and usage polling | Missing as GPUI controls — broker discovery is not management. | `config/model-settings.ts:55–151`; `session/auth-broker-config.ts:198–229,318–327` |
| Export/import an upstream auth bundle, inspect conflicts | Missing — legacy import is automatic and narrower, not a transfer dialog. | `commands/auth.ts:65–214` |
| Broker serve/token/login/logout/import/migrate/status/list; gateway serve/stdio/token/status/check | Missing for each operation — CLI-only upstream administration. | `cli/auth-broker-cli.ts:58–92,774–795`; `cli/auth-gateway-cli.ts:61–92,619–635` |

**Compatibility caveat:** `src/agent_auth.rs:49–91` canonicalizes older selectors and maps old native “auto” effort entries to inherit. `R/desktop-providers.ts:241–322` has a guarded one-time import of selected legacy literal keys and simple compatible routes. It skips profiles/overrides and broker configurations, avoids overwriting existing sources and does not migrate OAuth refresh tokens. This is not evidence that a particular existing installation retained every sign-in. No credentials were read or changed for this audit.

## Separate file: `models.yml` field checklist

**Custom provider route:** Integrations → Add OpenAI-compatible provider, or a custom provider → Edit model capabilities / Remove provider and models. `S/16_render_agent_auth.rs:408–505,574–596` renders inputs; `S/08_update_chat_mode.rs:496–584,635–643` submits them. `src/agent_auth/config.rs:7–193` validates ID, display name, endpoint, literal key, exact model IDs, image support, reasoning, per-level provider values and format. The name on the form is the provider display name, not a model name. `R/desktop-providers.ts:126–239,323–347` stages and validates YAML, checks the original before replacement, and uses the credential store. Removal also signs out stored credentials. Capability updates require known IDs with the compatible API and can leave an input/effort category unchanged. The form is not a general YAML editor.

The line column refers to **`config/models-config-schema-bundle.ts`** (also present under R). `P` = `providers.<id>`, `M` = `P.models[]`. Nested groups below are relative to M unless qualified. Positive statuses are **only for custom OpenAI Chat Completions entries**; no corresponding control was found for provider-level compat, built-in overrides, or other APIs. These are schema fields, not additional registry keys or necessarily upstream TUI rows.

| Field | Shob | upstream line |
|---|---|---:|
| `providers` | Partial — add/remove custom OpenAI-compatible routes; not arbitrary engine definitions. | 497 |
| `providerIcons` | Missing — no icon sheet. | 505 |
| `fallbackImageCountBudget` | Missing | 511 |
| `P.type` | Missing | 449 |
| `P.baseUrl` | Partial — create with HTTP(S) URL; not an endpoint editor for existing routes. | 450 |
| `P.apiKey` | Missing — key entry goes to the credential store, not a config field. | 451 |
| `P.api` | Missing — fixed to openai-completions. | 452 |
| `P.headers` | Missing | 453 |
| `P.compat` | Missing | 454 |
| `P.remoteCompaction` | Missing | 455 |
| `P.authHeader` | Missing — fixed on. | 456 |
| `P.auth` | Missing — fixed to oauth for storage lookup. | 457 |
| `P.discovery` | Missing | 458 |
| `P.models` | Partial — exact IDs on create; existing capability edits are not list editing. | 459 |
| `P.modelOverrides` | Missing — built-in/provider override maps have no editor. | 460 |
| `P.disableStrictTools` | Missing | 461 |
| `P.guardrailIdentifier` | Missing | 467 |
| `P.guardrailVersion` | Missing | 469 |
| `P.guardrailTrace` | Missing | 471 |
| `P.requestMetadata` | Missing | 476 |
| `P.transport` | Missing | 485 |
| `P.discovery.type` | Missing | 397 |
| `P.discovery.timeoutMs` | Missing | 398 |
| `P.discovery.injectV1` | Missing | 406 |
| `P.discovery.advertisedReasoning` | Missing | 419 |
| `M.id` | Partial — exact IDs on creation and selection for capability changes, no rename. | 276 |
| `M.name` | Missing | 277 |
| `M.api` | Missing | 278 |
| `M.kind` | Missing | 279 |
| `M.baseUrl` | Missing | 280 |
| `M.reasoning` | Supported — turn reasoning on/off for the selected custom IDs. | 281 |
| `M.thinking` | Partial — effort mode only. | 282 |
| `M.input` | Partial — text with optional image input, not arbitrary modalities. | 283 |
| `M.imageInputDecoder` | Missing | 284 |
| `M.imageCountBudget` | Missing | 285 |
| `M.snapcompactShape` | Missing | 286 |
| `M.tokenizer` | Missing | 287 |
| `M.supportsTools` | Missing | 288 |
| `M.cost` | Missing | 289 |
| `M.promptCache` | Missing | 295 |
| `M.premiumMultiplier` | Missing | 299 |
| `M.voice` | Missing | 300 |
| `M.speechFormats` | Missing | 301 |
| `M.contextWindow` | Missing | 302 |
| `M.maxContextWindow` | Missing | 303 |
| `M.maxTokens` | Missing | 304 |
| `M.omitMaxOutputTokens` | Missing | 305 |
| `M.preferWebsockets` | Missing | 306 |
| `M.headers` | Missing | 307 |
| `M.compat` | Partial — selected reasoning options only. | 308 |
| `M.contextPromotionTarget` | Missing | 309 |
| `M.compactionModel` | Missing | 310 |
| `M.remoteCompaction` | Missing | 311 |
| `cost.input` | Missing | 290 |
| `cost.output` | Missing | 291 |
| `cost.cacheRead` | Missing | 292 |
| `cost.cacheWrite` | Missing | 293 |
| `promptCache.short` | Missing | 296 |
| `promptCache.long` | Missing | 297 |
| `snapcompactShape.variant` | Missing | 236 |
| `snapcompactShape.frameSize` | Missing | 237 |
| `remoteCompaction.enabled` | Missing | 248 |
| `remoteCompaction.api` | Missing | 249 |
| `remoteCompaction.endpoint` | Missing | 250 |
| `remoteCompaction.model` | Missing | 251 |
| `remoteCompaction.v2StreamingEnabled` | Missing | 252 |
| `remoteCompaction.v2Endpoint` | Missing | 253 |
| `remoteCompaction.streamingEndpoint` | Missing | 254 |
| `thinking.mode` | Missing — fixed to effort when reasoning is enabled. | 198 |
| `thinking.efforts` | Partial — the six positive standard choices; no persistent effort. | 199 |
| `thinking.defaultLevel` | Missing | 200 |
| `thinking.effortMap` | Supported — set wire values for standard levels. | 201 |
| `thinking.supportsDisplay` | Missing | 202 |
| `thinking.requiresEffort` | Supported — inverse of enabling Off. | 203 |
| `thinking.minLevel` | Missing | 205 |
| `thinking.maxLevel` | Missing | 206 |
| `thinking.levels` | Missing | 207 |
| `thinking.effortMap.minimal` | Supported — wire value per enabled level. | 84 |
| `thinking.effortMap.low` | Supported — wire value per enabled level. | 85 |
| `thinking.effortMap.medium` | Supported — wire value per enabled level. | 86 |
| `thinking.effortMap.high` | Supported — wire value per enabled level. | 87 |
| `thinking.effortMap.xhigh` | Supported — wire value per enabled level. | 88 |
| `thinking.effortMap.max` | Supported — wire value per enabled level. | 89 |
| `compat.supportsStore` | Missing | 93 |
| `compat.supportsDeveloperRole` | Missing | 94 |
| `compat.supportsMultipleSystemMessages` | Missing | 95 |
| `compat.supportsReasoningEffort` | Missing — derived for some formats, not separately editable. | 96 |
| `compat.reasoningEffortMap` | Missing — form writes thinking.effortMap instead. | 97 |
| `compat.maxTokensField` | Missing | 98 |
| `compat.supportsUsageInStreaming` | Missing | 99 |
| `compat.requiresToolResultName` | Missing | 100 |
| `compat.requiresMistralToolIds` | Missing | 101 |
| `compat.requiresAssistantAfterToolResult` | Missing | 102 |
| `compat.requiresThinkingAsText` | Missing | 103 |
| `compat.reasoningContentField` | Missing | 104 |
| `compat.requiresReasoningContentForToolCalls` | Missing | 105 |
| `compat.allowsSyntheticReasoningContentForToolCalls` | Missing | 106 |
| `compat.requiresAssistantContentForToolCalls` | Missing | 107 |
| `compat.supportsToolChoice` | Missing | 108 |
| `compat.supportsForcedToolChoice` | Missing | 109 |
| `compat.disableReasoningOnForcedToolChoice` | Missing | 110 |
| `compat.disableReasoningOnToolChoice` | Missing | 111 |
| `compat.disableReasoningWithTools` | Missing | 112 |
| `compat.thinkingFormat` | Partial — only accepted Chat Completions formats. | 113 |
| `compat.reasoningDisableMode` | Partial — Off mapping for accepted modes. | 114 |
| `compat.qwenTemplateReasoningEffort` | Missing | 115 |
| `compat.openRouterRouting` | Missing | 116 |
| `compat.vercelGatewayRouting` | Missing | 117 |
| `compat.extraBody` | Missing | 118 |
| `compat.cacheControlFormat` | Missing | 119 |
| `compat.promptCacheSessionHeader` | Missing | 120 |
| `compat.sessionHeader` | Missing | 121 |
| `compat.supportsStrictMode` | Missing | 122 |
| `compat.toolStrictMode` | Missing | 123 |
| `compat.streamIdleTimeoutMs` | Missing | 124 |
| `compat.streamMarkupHealingPattern` | Missing | 125 |
| `compat.supportsPromptCacheBreakpoints` | Missing | 126 |
| `compat.supportsLongPromptCacheRetention` | Missing | 127 |
| `compat.supportsReasoningParams` | Missing | 128 |
| `compat.supportsReasoningSummary` | Missing | 129 |
| `compat.statefulResponses` | Missing | 130 |
| `compat.alwaysSendMaxTokens` | Missing | 131 |
| `compat.strictResponsesPairing` | Missing | 132 |
| `compat.supportsImageDetailOriginal` | Missing | 133 |
| `compat.supportsConfigurationUpdate` | Missing | 134 |
| `compat.supportsSteering` | Missing | 135 |
| `compat.uncachedInstructions` | Missing | 136 |
| `compat.stripImageInput` | Missing | 137 |
| `compat.neutralizeDeepseekSpecialTokens` | Missing | 138 |
| `compat.supportsContextManagement` | Missing | 140 |
| `compat.supportsNoneToolChoice` | Missing | 141 |
| `compat.supportsEagerToolInputStreaming` | Missing | 142 |
| `compat.allowAnthropicHeaderOverrides` | Missing | 143 |
| `compat.requiresToolResultId` | Missing | 144 |
| `compat.replayUnsignedThinking` | Missing | 145 |
| `compat.bedrockMessagesApi` | Missing | 146 |
| `compat.requiresThinkingPresence` | Missing | 147 |
| `compat.whenThinking` | Missing | 154 |
| `compat.openRouterRouting.only` | Missing | 74 |
| `compat.openRouterRouting.order` | Missing | 75 |
| `compat.vercelGatewayRouting.only` | Missing | 79 |
| `compat.vercelGatewayRouting.order` | Missing | 80 |
| `compat (Bedrock).promptCacheMode` | Missing | 158 |
| `compat (Bedrock).supportsLongPromptCacheRetention` | Missing | 159 |
| `compat (Bedrock).promptCacheMinimumTokens` | Missing | 160 |
| `compat (Bedrock).promptCacheMaximumCheckpoints` | Missing | 161 |
| `compat (Bedrock).supportsThinkingBindingControls` | Missing | 162 |

- **Missing for every `P.modelOverrides.<id>` member** (`config/models-config-schema-bundle.ts:340–393`): `name`, `api`, `kind`, `reasoning`, `thinking`, `input`, `imageInputDecoder`, `imageCountBudget`, `snapcompactShape`, `tokenizer`, `supportsTools`, `cost`, `promptCache`, `premiumMultiplier`, `voice`, `speechFormats`, `contextWindow`, `maxContextWindow`, `maxTokens`, `omitMaxOutputTokens`, `preferWebsockets`, `headers`, `compat`, `contextPromotionTarget`, `compactionModel`, `remoteCompaction`. The nested structures above also lack override editors.
- **Missing for every `compat.whenThinking` child**: it reuses the OpenAI compatibility fields on lines 93–147; no conditional editor. `compat.reasoningEffortMap` and its six level entries have no separate editor; the newer `thinking.effortMap` is what Shob writes.
- **Missing for all discovery engine choices** (`config/models-config-schema-bundle.ts:396–441`): Ollama, llama.cpp, LM Studio, OpenAI model list, proxy, LiteLLM, OpenRouter and Apple Foundation Models. A discovered model can still appear without an editable discovery rule.

## Registered keys

### Appearance (60)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `theme.dark` | Theme / Dark Theme | live menu | Partial — Appearance: one shared palette, not a dark-slot upstream theme. | `modes/settings.ts:77` |
| `theme.light` | Theme / Light Theme | live menu | Partial — Appearance: one shared palette, not a light-slot upstream theme. | `modes/settings.ts:92` |
| `symbolPreset` | Theme / Symbol Preset | menu | Missing | `modes/settings.ts:107` |
| `colorBlindMode` | Theme / Color-Blind Mode | toggle | Missing | `modes/settings.ts:131` |
| `composer.shape` | Composer / Composer Shape | live menu | Missing | `modes/settings.ts:146` |
| `composer.tokenRate` | Composer / Generation Rate | toggle | Missing | `modes/settings.ts:160` |
| `composer.providerIcon` | Composer / Provider Icon | toggle | Missing | `modes/settings.ts:173` |
| `statusLine.preset` | Status Line / Status Line Preset | menu | Missing — No configurable status strip. | `modes/settings.ts:187` |
| `statusLine.separator` | Status Line / Status Line Separator | menu | Missing | `modes/settings.ts:209` |
| `statusLine.contextLine` | Status Line / Context-Reactive Line | menu | Missing | `modes/settings.ts:232` |
| `statusLine.sessionAccent` | Status Line / Session Accent | toggle | Missing | `modes/settings.ts:263` |
| `statusLine.transparent` | Status Line / Transparent Status Line | toggle | Missing | `modes/settings.ts:275` |
| `statusLine.compactThinkingLevel` | Status Line / Compact Thinking Level | toggle | Missing | `modes/settings.ts:288` |
| `statusLine.showHookStatus` | Status Line / Show Hook Status | toggle | Missing | `modes/settings.ts:301` |
| `tui.resizeScrollback` | Display / Resize Scrollback | menu | Missing | `modes/settings.ts:398` |
| `tui.screen` | Display / Screen | menu | Missing | `modes/settings.ts:429` |
| `tui.copyOnSelect` | Display / Fullscreen Copy on Select | toggle | Missing | `modes/settings.ts:458` |
| `tui.fullscreenMouse` | Display / Fullscreen Mouse | toggle | Missing | `modes/settings.ts:482` |
| `tui.exitTranscript` | Display / Fullscreen Exit Transcript | toggle | Missing | `modes/settings.ts:495` |
| `tui.scrollbar` | Display / Fullscreen Scrollbar | toggle | Missing | `modes/settings.ts:508` |
| `terminal.showProgress` | Display / Native Terminal Progress | toggle | Missing | `modes/settings.ts:520` |
| `terminal.programStatus` | Display / Program Status (OSC 7501) | toggle | Missing | `modes/settings.ts:533` |
| `tui.textSizing` | Display / Large Headings (Kitty) | toggle | Missing | `modes/settings.ts:546` |
| `tui.colorfulMarkdown` | Display / Colorful Markdown | toggle | Missing | `modes/settings.ts:559` |
| `tui.renderMermaid` | Display / Render Mermaid Diagrams | toggle | Missing — No renderer preference. | `modes/settings.ts:572` |
| `tui.codeFrame` | Display / Frame Code Blocks | toggle | Missing | `modes/settings.ts:584` |
| `tui.renderSvg` | Display / Render SVG Figures | toggle | Missing | `modes/settings.ts:597` |
| `tui.renderEmbeds` | Display / Render Embedded Images and Pages | toggle | Missing | `modes/settings.ts:610` |
| `tui.autoGraph` | Display / Auto-Graph Tables | menu | Missing | `modes/settings.ts:623` |
| `tui.reactions` | Display / Agent Reactions | toggle | Missing | `modes/settings.ts:656` |
| `tui.codexResetFireworks` | Display / Codex Reset Fireworks | toggle | Missing | `modes/settings.ts:668` |
| `tui.titleState` | Display / Terminal Title Run State | toggle | Missing | `modes/settings.ts:682` |
| `tui.titlePrefix` | Display / Terminal Title Prefix | text | Missing | `modes/settings.ts:695` |
| `tui.titleSpinner` | Display / Terminal Title Spinner | menu | Missing | `modes/settings.ts:708` |
| `tui.spinnerInterval` | Display / Spinner Interval (ms) | number choices | Missing | `modes/settings.ts:733` |
| `tui.maxFps` | Display / Max Frames Per Second | number choices | Missing | `modes/settings.ts:758` |
| `tui.showLinkUrl` | Display / Link URLs | toggle | Missing | `modes/settings.ts:782` |
| `tui.hyperlinks` | Display / Terminal Hyperlinks | enum | Missing | `modes/settings.ts:795` |
| `tui.mouse` | Display / Mouse Click-to-Focus | toggle | Missing | `modes/settings.ts:809` |
| `tui.tight` | Display / Tight Layout | toggle | Missing — No tight-layout effect in bundled mode settings. | `modes/settings.ts:825` |
| `display.shimmer` | Display / Shimmer | menu | Missing | `modes/settings.ts:840` |
| `tui.motion` | Display / Motion | menu | Missing | `modes/settings.ts:858` |
| `display.pinnedAgents` | Display / Pinned Agents | menu | Missing | `modes/settings.ts:900` |
| `display.subagentLivePreview` | Display / Subagent Live Preview | toggle | Missing | `modes/settings.ts:919` |
| `display.smoothStreaming` | Display / Smooth Streaming | toggle | Missing | `modes/settings.ts:931` |
| `display.toolActivity` | Display / Tool Activity | menu | Partial — Cards: expand individual calls, no global mode. | `modes/settings.ts:947` |
| `display.usage.enabled` | Display / Usage Lines | toggle | Missing | `modes/settings.ts:973` |
| `display.usage.items` | Display / Usage Items | checklist · usageLinesShown | Missing | `modes/settings.ts:985` |
| `display.stepSummaries` | Display / Step Summaries | toggle · requestUsageShown | Missing | `modes/settings.ts:1019` |
| `display.cacheMissMarker` | Display / Cache Miss Marker | toggle | Missing | `modes/settings.ts:1033` |
| `display.shellVisualization` | Display / Shell Visualization | toggle | Missing | `modes/settings.ts:1045` |
| `display.advisorCollapsedLines` | Display / Advisor Collapsed Lines | number choices | Missing | `modes/settings.ts:1057` |
| `display.collapseCompacted` | Display / Collapse Compacted History | toggle | Missing | `modes/settings.ts:1077` |
| `showHardwareCursor` | Display / Show Hardware Cursor | toggle | Missing | `modes/settings.ts:1090` |
| `tui.imeSafeCursor` | Display / IME-Safe Prompt Layout | toggle | Missing | `modes/settings.ts:1102` |
| `task.showResolvedModelBadge` | Display / Show Resolved Model Badge | toggle | Missing | `task/settings.ts:863` |
| `title.icons` | Display / Title Icons | menu | Missing | `utils/title-settings.ts:13` |
| `terminal.showImages` | Images / Show Inline Images | toggle · hasImageProtocol | Missing — Images: attachment sending is not a display preference. | `modes/settings.ts:334` |
| `images.noAutoResize` | Images / Keep Original Image Size | toggle | Missing | `modes/settings.ts:347` |
| `images.blockImages` | Images / Block Images | toggle | Missing — native chat sends attached PNG/JPEG data automatically. | `modes/settings.ts:360` |

### Model (63)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `defaultThinkingLevel` | Thinking / Thinking Level | live menu | Partial — Effort: per-model override; not the upstream default or auto. | `session/settings.ts:282` |
| `hideThinkingBlock` | Thinking / Hide Thinking Blocks | toggle | Missing — Cards: folding is not suppression. | `session/settings.ts:296` |
| `expandThinkingBlocks` | Thinking / Expand Thinking Blocks | toggle · nativeRendering | Partial — Cards: expand a thought, no keep-expanded preference. | `session/settings.ts:308` |
| `proseOnlyThinking` | Thinking / Prose Only Thinking | toggle | Missing | `session/settings.ts:321` |
| `omitThinking` | Thinking / Omit Thinking summaries | toggle | Missing | `session/settings.ts:333` |
| `thinkingProgressUpdates` | Thinking / Progress updates instead of summaries | toggle | Missing | `session/settings.ts:345` |
| `externalThinking` | Thinking / External Thinking | toggle · risk | Missing | `session/settings.ts:358` |
| `model.loopGuard.enabled` | Thinking / Loop Guard | toggle | Missing | `session/settings.ts:371` |
| `model.loopGuard.checkAssistantContent` | Thinking / Loop Guard Scan Prose | toggle | Missing | `session/settings.ts:385` |
| `model.loopGuard.toolCallReminder` | Thinking / Loop Guard Tool-Call Reminder | toggle | Missing | `session/settings.ts:397` |
| `model.toolCallLoopGuard.enabled` | Thinking / Tool-Call Loop Guard | toggle | Missing | `session/settings.ts:410` |
| `providers.autoThinkingMaxEffort` | Thinking / Auto Thinking Ceiling | menu · autoThinkingActive | Missing — Effort: no auto ceiling. | `session/settings.ts:1232` |
| `temperature` | Sampling / Temperature | number choices | Missing | `session/settings.ts:593` |
| `topP` | Sampling / Top P | number choices | Missing | `session/settings.ts:613` |
| `topK` | Sampling / Top K | number choices | Missing | `session/settings.ts:633` |
| `minP` | Sampling / Min P | number choices | Missing | `session/settings.ts:652` |
| `presencePenalty` | Sampling / Presence Penalty | number choices | Missing | `session/settings.ts:670` |
| `repetitionPenalty` | Sampling / Repetition Penalty | number choices | Missing | `session/settings.ts:689` |
| `textVerbosity` | Sampling / Text Verbosity | menu | Missing | `session/settings.ts:733` |
| `tier.openai` | Sampling / Service Tier — OpenAI | menu | Missing — Effort: /fast does not select a service tier. | `session/settings.ts:751` |
| `tier.anthropic` | Sampling / Service Tier — Anthropic | menu | Missing — Effort: /fast does not select a service tier. | `session/settings.ts:766` |
| `tier.google` | Sampling / Service Tier — Google | menu | Missing — Effort: /fast does not select a service tier. | `session/settings.ts:781` |
| `tier.devin` | Sampling / Service Tier — Devin | menu | Missing — Effort: /fast does not select a service tier. | `session/settings.ts:796` |
| `tier.subagent` | Sampling / Service Tier — Subagent | menu | Missing | `session/settings.ts:817` |
| `tier.advisor` | Sampling / Service Tier — Advisor | menu · advisorEnabled · RPC | Missing | `session/settings.ts:832` |
| `inlineToolDescriptors` | Prompt / Inline Tool Descriptors | menu | Missing | `session/settings.ts:447` |
| `includeModelInPrompt` | Prompt / Include Model in Prompt | toggle | Missing | `session/settings.ts:470` |
| `includeWorkspaceTree` | Prompt / Include Workspace Tree | toggle | Missing | `session/settings.ts:532` |
| `skillful` | Prompt / List Skills in Prompt | toggle | Missing | `session/settings.ts:545` |
| `personality` | Prompt / Personality | menu | Missing | `session/settings.ts:561` |
| `modelRoleStorage` | Prompt / Model Role Storage | menu | Missing — Models: no global/project selector. | `config/model-settings.ts:167` |
| `retry.maxRetries` | Retry & Fallback / Retry Attempts | number choices | Missing | `session/settings.ts:852` |
| `retry.waitForUsageReset` | Retry & Fallback / Wait For Usage Reset | toggle | Missing | `session/settings.ts:886` |
| `retry.modelFallback` | Retry & Fallback / Retry Model Fallback | toggle | Missing | `session/settings.ts:900` |
| `retry.fallbackOn` | Retry & Fallback / Fallback Trigger | menu | Missing | `session/settings.ts:913` |
| `retry.rateLimitWalksChain` | Retry & Fallback / Rate Limit Walks Chain | toggle | Missing | `session/settings.ts:939` |
| `retry.usageAwareFallback` | Retry & Fallback / Usage-Aware Fallback | toggle | Missing | `session/settings.ts:952` |
| `retry.usageReservePct` | Retry & Fallback / Reserve Margin | number choices · usageAwareFallbackEnabled | Missing | `session/settings.ts:965` |
| `retry.usageReservePolicy` | Retry & Fallback / Reserve Policy | menu · usageAwareFallbackEnabled | Missing | `session/settings.ts:986` |
| `retry.fallbackChains` | Retry & Fallback / Retry Fallback Chains | JSON map | Missing | `session/settings.ts:1017` |
| `retry.fallbackRevertPolicy` | Retry & Fallback / Fallback Revert Policy | menu | Missing | `session/settings.ts:1030` |
| `providers.anthropic.serverSideFallback` | Retry & Fallback / Anthropic Server-Side Fallback (Fable 5) | toggle | Missing | `session/settings.ts:1069` |
| `providers.anthropic.cacheKeepalive` | Retry & Fallback / Anthropic Cache Keepalive | toggle | Missing | `session/settings.ts:1095` |
| `advisor.enabled` | Advisor / Enable Advisor | toggle · RPC | Missing | `advisor/settings.ts:12` |
| `advisor.syncBacklog` | Advisor / Advisor Sync Backlog | enum · advisorEnabled · RPC | Missing | `advisor/settings.ts:26` |
| `advisor.immuneTurns` | Advisor / Advisor Immune Turns | number choices · advisorEnabled · RPC | Missing | `advisor/settings.ts:42` |
| `advisor.continueSeverity` | Advisor / Advisor Continue Severity | menu · advisorEnabled · RPC | Missing | `advisor/settings.ts:65` |
| `advisor.reviewMode` | Advisor / Advisor Review Mode | menu · advisorEnabled · RPC | Missing | `advisor/settings.ts:86` |
| `advisor.reviewInterval` | Advisor / Advisor Review Interval | number choices · advisorEnabled · RPC | Missing | `advisor/settings.ts:106` |
| `advisor.maxNotesPerUpdate` | Advisor / Advisor Max Notes Per Update | number choices · advisorEnabled · RPC | Missing | `advisor/settings.ts:128` |
| `advisor.evictStaleResults` | Advisor / Advisor Evict Stale Results | toggle · advisorEnabled · RPC | Missing | `advisor/settings.ts:150` |
| `prewalk.enabled` | Prewalk / Enable Prewalk | toggle | Missing | `session/settings.ts:101` |
| `prewalk.from` | Prewalk / Prewalk planning model | text | Missing | `session/settings.ts:114` |
| `prewalk.into` | Prewalk / Prewalk target | text | Missing | `session/settings.ts:127` |
| `prewalk.auto` | Prewalk / Auto Prewalk | menu | Missing | `session/settings.ts:140` |
| `prewalk.autoTarget` | Prewalk / Auto-prewalk target | text | Missing | `session/settings.ts:175` |
| `images.describeForTextModels` | Vision / Describe Images for Text Models | toggle | Missing | `session/settings.ts:264` |
| `images.urls.enabled` | Vision / Serve Images as URLs | toggle | Missing | `blob-broker/settings.ts:25` |
| `images.urls.backends` | Vision / Image URL Backends | ordered list | Missing | `blob-broker/settings.ts:38` |
| `images.urls.command` | Vision / Image Upload Command | text | Missing | `blob-broker/settings.ts:65` |
| `images.urls.publicBaseUrl` | Vision / Image URL Public Base | text | Missing | `blob-broker/settings.ts:78` |
| `images.urls.bindHost` | Vision / Image URL Bind Host | text | Missing | `blob-broker/settings.ts:103` |
| `images.urls.sshTarget` | Vision / Image URL SSH Target | text | Missing | `blob-broker/settings.ts:115` |

### Interaction (73)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `steeringMode` | Input / Steering Mode | enum | Missing — Sending a steer does not set queue policy. | `modes/settings.ts:1121` |
| `followUpMode` | Input / Follow-Up Mode | enum | Missing — Enqueue is not drain policy. | `modes/settings.ts:1134` |
| `interruptMode` | Input / Interrupt Mode | enum | Missing — Stopping a turn does not set steer policy. | `modes/settings.ts:1147` |
| `btw.inject` | Input / /btw Steering Inject | toggle | Missing | `modes/settings.ts:1160` |
| `tui.vimMode` | Input / Vim Editing Mode | toggle | Missing — Terminal vi binding is not a modal prompt editor. | `modes/settings.ts:1173` |
| `tui.vimModeDisplay` | Input / Vim Mode Indicator | menu · vimModeEnabled | Missing | `modes/settings.ts:1188` |
| `tui.vimShowCommand` | Input / Vim Show Command | toggle · vimModeEnabled | Missing | `modes/settings.ts:1211` |
| `tui.vimYankToClipboard` | Input / Vim Yanks Copy to Clipboard | toggle · vimModeEnabled | Missing | `modes/settings.ts:1225` |
| `tui.vimStartMode` | Input / Vim Start Mode | menu · vimModeEnabled | Missing | `modes/settings.ts:1239` |
| `loop.mode` | Input / Loop Mode | menu | Missing | `modes/settings.ts:1257` |
| `loop.conditionTimeoutMs` | Input / Loop Condition Timeout (ms) | number choices | Missing | `modes/settings.ts:1283` |
| `composer.recallClearedDrafts` | Input / Recall Cleared Drafts | toggle | Missing | `modes/settings.ts:1303` |
| `doubleEscapeAction` | Input / Double-Escape Action | enum | Missing | `modes/settings.ts:1317` |
| `input.bareExitOnEmptySession` | Input / Bare Exit on Empty Session | toggle | Missing | `modes/settings.ts:1332` |
| `input.confirmExit` | Input / Exit Confirmation | enum | Missing | `modes/settings.ts:1345` |
| `input.confirmClear` | Input / Clear Confirmation | enum | Missing | `modes/settings.ts:1360` |
| `input.confirmInterrupt` | Input / Confirm Stopping a Turn | toggle | Missing | `modes/settings.ts:1375` |
| `input.bareSlashCommands` | Input / Bare Slash Commands | toggle | Missing | `modes/settings.ts:1389` |
| `input.continueShortcuts` | Input / Continue Shortcuts | checklist | Missing | `modes/settings.ts:1405` |
| `treeFilterMode` | Input / Session Tree Filter | enum | Missing | `modes/settings.ts:1437` |
| `autocompleteMaxVisible` | Input / Autocomplete Items | number choices | Missing | `modes/settings.ts:1450` |
| `spelling.typoDetection` | Input / Typo Detection (macOS) | toggle · macOS | Missing | `modes/settings.ts:1471` |
| `spelling.autocomplete` | Input / Word Autocomplete | menu | Missing | `modes/settings.ts:1484` |
| `composer.predictions` | Input / Composer Predictions | toggle | Missing | `modes/settings.ts:1516` |
| `composer.predictionAlternatives` | Input / Prediction Alternatives | toggle · composerPredictionsEnabled | Missing | `modes/settings.ts:1530` |
| `composer.predictionTimeoutMs` | Input / Prediction Timeout | number choices · composerPredictionsEnabled | Missing | `modes/settings.ts:1563` |
| `spelling.autocorrect` | Input / Autocorrect (macOS) | toggle · macOS | Missing | `modes/settings.ts:1585` |
| `emojiAutocomplete` | Input / Emoji Autocomplete | toggle | Missing | `modes/settings.ts:1598` |
| `paste.largeMenuThreshold` | Input / Large Paste Menu | number choices | Missing | `modes/settings.ts:1610` |
| `tools.approval` | Approvals / Tool Approval Policies | JSON map | Missing — Permissions: no allow/prompt/deny map. | `tools/settings.ts:432` |
| `tools.approvalMode` | Approvals / Tool Approval | menu | Partial — Permissions: three host modes; no cached file/folder mode. | `tools/settings.ts:451` |
| `tools.approvalKeys` | Approvals / Approval Keys | menu | Missing — No strict approval-key policy. | `tools/settings.ts:494` |
| `tools.restrictedFolders` | Approvals / Restricted Folders | JSON array · restrictedFoldersNotProject | Missing — Permissions: no restricted path list. | `tools/settings.ts:523` |
| `toolInterceptor.enabled` | Approvals / Tool Interceptor | toggle | Missing | `tools/settings.ts:545` |
| `completion.notify` | Notifications / Completion Notification | enum | Missing | `modes/settings.ts:1802` |
| `error.notify` | Notifications / Error Notification | enum | Missing | `modes/settings.ts:1815` |
| `ask.timeout` | Notifications / Ask Timeout | number choices | Missing | `modes/settings.ts:1828` |
| `ask.notify` | Notifications / Ask Notification | enum | Missing | `modes/settings.ts:1858` |
| `pty.notify` | Notifications / Console Notification | enum | Missing | `modes/settings.ts:1871` |
| `recap.enabled` | Notifications / Idle Recap | toggle | Missing | `modes/settings.ts:1884` |
| `recap.idleSeconds` | Notifications / Idle Recap Delay | number choices | Missing | `modes/settings.ts:1896` |
| `stt.enabled` | Speech / Speech-to-Text | toggle | Partial — Voice: select a local dictation model to expose the mic. | `stt/settings.ts:9` |
| `stt.submitTrigger` | Speech / Speech-to-Text Submit Trigger | menu | Missing — Voice: no upstream submit rule. | `stt/settings.ts:24` |
| `collab.relayUrl` | Collab / Relay URL | text | Missing | `collab/settings.ts:9` |
| `collab.webUrl` | Collab / Web UI URL | text | Missing | `collab/settings.ts:21` |
| `collab.displayName` | Collab / Display Name | text | Missing | `collab/settings.ts:34` |
| `collab.autoStart` | Collab / Auto Start | menu | Missing | `collab/settings.ts:46` |
| `share.serverUrl` | Collab / Share Server | text | Missing | `commands/settings.ts:8` |
| `share.store` | Collab / Share Store | menu | Missing | `commands/settings.ts:21` |
| `share.redactSecrets` | Collab / Share Secret Redaction | toggle | Missing | `commands/settings.ts:46` |
| `stream.serverUrl` | Stream / Stream Server | text | Missing | `stream/settings.ts:11` |
| `magicKeywords.enabled` | Magic Keywords / Magic Keywords | toggle | Missing | `modes/settings.ts:1776` |
| `magicKeywords.ultrathink` | Magic Keywords / Ultrathink Keyword | toggle | Missing | `modes/settings.ts:1792` |
| `magicKeywords.chillax` | Magic Keywords / Chillax Keyword | toggle | Missing | `modes/settings.ts:1792` |
| `magicKeywords.orchestrate` | Magic Keywords / Orchestrate Keyword | toggle | Missing | `modes/settings.ts:1792` |
| `magicKeywords.workflow` | Magic Keywords / Workflow Keyword | toggle | Missing | `modes/settings.ts:1792` |
| `magicKeywords.jevify` | Magic Keywords / Jevify Keyword | toggle | Missing | `modes/settings.ts:1792` |
| `autoResume` | Startup & Updates / Auto Resume | toggle | Partial — Restore: workspace + agent history; not newest session by cwd. | `modes/settings.ts:33` |
| `startup.quiet` | Startup & Updates / Quiet Startup | toggle | Missing | `modes/settings.ts:1630` |
| `startup.modelScopeNotice` | Startup & Updates / Model Scope Notice | toggle | Missing | `modes/settings.ts:1643` |
| `startup.showSplash` | Startup & Updates / Show Startup Splash | toggle | Missing | `modes/settings.ts:1656` |
| `startup.setupWizard` | Startup & Updates / Setup Wizard | toggle | Missing | `modes/settings.ts:1669` |
| `startup.checkUpdate` | Startup & Updates / Check for Updates | toggle | Missing — Updates: no startup-check preference. | `modes/settings.ts:1681` |
| `update.channel` | Startup & Updates / Update Channel | menu | Missing — Updates: no channel chooser. | `modes/settings.ts:1693` |
| `update.auto` | Startup & Updates / Auto Update | toggle | Missing — Updates: no automatic-install preference. | `modes/settings.ts:1716` |
| `marketplace.autoUpdate` | Startup & Updates / Marketplace Auto-Update | menu | Missing | `modes/settings.ts:1728` |
| `startup.changelogMode` | Startup & Updates / Startup Changelog | menu | Missing | `modes/settings.ts:1746` |
| `session.worktreeScope` | Startup & Updates / Resume Worktree Scope | menu | Missing | `session/settings.ts:45` |
| `power.sleepPrevention` | Power / Sleep Prevention | menu | Missing | `session/settings.ts:64` |
| `features.unexpectedStopDetection` | Agent / Unexpected Stops | menu | Missing | `session/settings.ts:1251` |
| `git.enabled` | Git / Enable Git Integration | toggle | Missing | `modes/settings.ts:46` |
| `git.childRepoDiscovery` | Git / Discover Child Repository | toggle | Missing | `modes/settings.ts:59` |
| `skills.registryUrl` | Skills / Skill Registry | text | Missing | `extensibility/settings.ts:38` |

### Context (32)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `contextFiles.extra` | General / Extra Context Files | JSON array · contextFilesExtraNotProject | Missing | `session/context-settings.ts:50` |
| `contextPromotion.enabled` | General / Auto-Promote Context | toggle | Missing | `session/context-settings.ts:78` |
| `extendedContext` | General / Extended Context | toggle | Missing | `session/context-settings.ts:94` |
| `branchSummary.enabled` | General / Branch Summaries | toggle | Missing | `session/context-settings.ts:683` |
| `compaction.enabled` | Compaction / Auto-Compact | toggle | Missing — Manual /compact only; no auto toggle. | `session/context-settings.ts:108` |
| `compaction.experimentalContextManagement` | Compaction / Notes-backed context windows (experimental) | toggle | Missing | `session/context-settings.ts:120` |
| `compaction.midTurnEnabled` | Compaction / Mid-Turn Compaction | toggle | Missing | `session/context-settings.ts:132` |
| `compaction.methodOrder` | Compaction / Compaction Method Order | ordered list | Missing | `session/context-settings.ts:145` |
| `compaction.thresholdPercent` | Compaction / Compaction Threshold | number choices | Missing | `session/context-settings.ts:160` |
| `compaction.thresholdTokens` | Compaction / Compaction Token Limit | number choices | Missing | `session/context-settings.ts:187` |
| `compaction.handoffSaveToDisk` | Compaction / Save Handoff Docs | toggle | Missing | `session/context-settings.ts:237` |
| `compaction.handoffTimeoutSeconds` | Compaction / Handoff Timeout | number choices | Missing | `session/context-settings.ts:255` |
| `compaction.remoteStreamingV2Enabled` | Compaction / Remote Compaction V2 | toggle | Missing | `session/context-settings.ts:274` |
| `compaction.asyncEnabled` | Compaction / Async Compaction | toggle | Missing | `session/context-settings.ts:286` |
| `compaction.idleEnabled` | Compaction / Idle Compaction | toggle | Missing | `session/context-settings.ts:338` |
| `compaction.idleMethodOrder` | Compaction / Idle Compaction Method Order | ordered list | Missing | `session/context-settings.ts:351` |
| `compaction.idleThresholdTokens` | Compaction / Idle Compaction Threshold | number choices | Missing | `session/context-settings.ts:366` |
| `compaction.idleTimeoutSeconds` | Compaction / Idle Compaction Delay | number choices | Missing | `session/context-settings.ts:389` |
| `compaction.supersedeReads` | Compaction / Supersede Stale Reads | toggle | Missing | `session/context-settings.ts:410` |
| `compaction.dropUseless` | Compaction / Elide Uneventful Results | toggle | Missing | `session/context-settings.ts:422` |
| `compaction.spotlightTargetTokens` | Compaction / Spotlight Target Tokens | number choices | Missing | `session/context-settings.ts:435` |
| `ttsr.enabled` | Rules (TTSR) / TTSR | toggle | Missing | `export/ttsr-settings.ts:8` |
| `ttsr.judge` | Rules (TTSR) / Judged Rules | menu | Missing | `export/ttsr-settings.ts:20` |
| `ttsr.contextMode` | Rules (TTSR) / TTSR Context Mode | enum | Missing | `export/ttsr-settings.ts:43` |
| `ttsr.interruptMode` | Rules (TTSR) / TTSR Interrupt Mode | menu | Missing | `export/ttsr-settings.ts:56` |
| `ttsr.repeatMode` | Rules (TTSR) / TTSR Repeat Mode | enum | Missing | `export/ttsr-settings.ts:75` |
| `ttsr.repeatGap` | Rules (TTSR) / TTSR Repeat Gap | number choices | Missing | `export/ttsr-settings.ts:88` |
| `ttsr.builtinRules` | Rules (TTSR) / Built-in Rules | toggle | Missing | `export/ttsr-settings.ts:107` |
| `snapcompact.systemPrompt` | Experimental / Snapcompact System Prompt | menu | Missing | `session/context-settings.ts:489` |
| `snapcompact.toolResults` | Experimental / Snapcompact Tool Results | toggle | Missing | `session/context-settings.ts:516` |
| `tools.format` | Experimental / Tool Calling Mode | menu | Missing | `session/context-settings.ts:529` |
| `snapcompact.shape` | Experimental / Snapcompact Frame Layout | menu | Missing | `session/context-settings.ts:576` |

### Memory (34)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `memory.backend` | General / Memory Backend | menu · RPC | Missing | `memory-backend/settings.ts:12` |
| `autolearn.enabled` | Auto-Learn / Auto-Learn (experimental) | toggle | Missing | `autolearn/settings.ts:10` |
| `autolearn.autoContinue` | Auto-Learn / Auto-run capture at stop | toggle · autolearnActive | Missing | `autolearn/settings.ts:23` |
| `mnemopi.dbPath` | Mnemopi / Mnemopi DB Path | text · mnemopiActive | Missing | `mnemopi/settings.ts:8` |
| `mnemopi.bank` | Mnemopi / Mnemopi Bank | text · mnemopiActive | Missing | `mnemopi/settings.ts:22` |
| `mnemopi.scoping` | Mnemopi / Mnemopi Scoping | menu · mnemopiActive | Missing | `mnemopi/settings.ts:35` |
| `mnemopi.embeddingVariant` | Mnemopi / Embedding variant | menu · mnemopiActive | Missing | `mnemopi/settings.ts:67` |
| `mnemopi.autoRecall` | Mnemopi / Mnemopi Auto Recall | toggle · mnemopiActive | Missing | `mnemopi/settings.ts:94` |
| `mnemopi.recallRelevance` | Mnemopi / Mnemopi Recall Relevance | menu · mnemopiActive | Missing | `mnemopi/settings.ts:107` |
| `mnemopi.autoRetain` | Mnemopi / Mnemopi Auto Retain | toggle · mnemopiActive | Missing | `mnemopi/settings.ts:136` |
| `mnemopi.polyphonicRecall` | Mnemopi / Mnemopi Polyphonic Recall | toggle · mnemopiActive | Missing | `mnemopi/settings.ts:149` |
| `mnemopi.enhancedRecall` | Mnemopi / Mnemopi Enhanced Recall | toggle · mnemopiActive | Missing | `mnemopi/settings.ts:163` |
| `mnemopi.proactiveLinking` | Mnemopi / Mnemopi Proactive Linking | toggle · mnemopiActive | Missing | `mnemopi/settings.ts:177` |
| `mnemopi.noEmbeddings` | Mnemopi / Mnemopi Disable Embeddings | toggle · mnemopiActive | Missing | `mnemopi/settings.ts:191` |
| `mnemopi.embeddingModel` | Mnemopi / Mnemopi Embedding Model | text · mnemopiActive | Missing | `mnemopi/settings.ts:204` |
| `mnemopi.embeddingApiUrl` | Mnemopi / Mnemopi Embedding API URL | text · mnemopiActive | Missing | `mnemopi/settings.ts:220` |
| `mnemopi.embeddingApiKey` | Mnemopi / Mnemopi Embedding API Key | text · mnemopiActive · credential | Missing | `mnemopi/settings.ts:233` |
| `mnemopi.embeddingQueryPrefix` | Mnemopi / Mnemopi Embedding Query Prefix | text · mnemopiActive | Missing | `mnemopi/settings.ts:247` |
| `mnemopi.embeddingInputType` | Mnemopi / Mnemopi Embedding Input Type | toggle · mnemopiActive | Missing | `mnemopi/settings.ts:261` |
| `mnemopi.llmMode` | Mnemopi / Mnemopi LLM Mode | menu · mnemopiActive | Missing | `mnemopi/settings.ts:285` |
| `mnemopi.llmBaseUrl` | Mnemopi / Mnemopi LLM Base URL | text · mnemopiActive | Missing | `mnemopi/settings.ts:309` |
| `mnemopi.llmApiKey` | Mnemopi / Mnemopi LLM API Key | text · mnemopiActive · credential | Missing | `mnemopi/settings.ts:322` |
| `mnemopi.llmModel` | Mnemopi / Mnemopi LLM Model | text · mnemopiActive | Missing | `mnemopi/settings.ts:336` |
| `hindsight.apiUrl` | Hindsight / Hindsight API URL | text · hindsightActive | Missing | `hindsight/settings.ts:17` |
| `hindsight.apiToken` | Hindsight / Hindsight API Token | text · hindsightActive · credential | Missing | `hindsight/settings.ts:31` |
| `hindsight.bankId` | Hindsight / Hindsight Bank ID | text · hindsightActive | Missing | `hindsight/settings.ts:46` |
| `hindsight.scoping` | Hindsight / Hindsight Scoping | menu · hindsightActive | Missing | `hindsight/settings.ts:62` |
| `hindsight.globalScope` | Hindsight / Hindsight Global Scope | toggle · hindsightActive | Missing | `hindsight/settings.ts:96` |
| `hindsight.autoRecall` | Hindsight / Hindsight Auto Recall | toggle · hindsightActive | Missing | `hindsight/settings.ts:123` |
| `hindsight.autoRetain` | Hindsight / Hindsight Auto Retain | toggle · hindsightActive | Missing | `hindsight/settings.ts:137` |
| `hindsight.retainMode` | Hindsight / Hindsight Retain Mode | menu · hindsightActive | Missing | `hindsight/settings.ts:151` |
| `hindsight.mentalModelsEnabled` | Hindsight / Hindsight Mental Models | toggle · hindsightActive | Missing | `hindsight/settings.ts:265` |
| `hindsight.mentalModelAutoSeed` | Hindsight / Hindsight Mental Model Auto-Seed | toggle · hindsightActive | Missing | `hindsight/settings.ts:279` |
| `sharpshooter.model` | Sharpshooter / Sharpshooter Model | text | Missing | `sharpshooter/settings.ts:7` |

### Files (27)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `edit.mode` | Editing / Edit Mode | enum | Missing | `edit/settings.ts:44` |
| `edit.magic.model` | Editing / Magic Edit Model | text | Missing | `edit/settings.ts:61` |
| `edit.fuzzyMatch` | Editing / Fuzzy Match | toggle | Missing | `edit/settings.ts:86` |
| `edit.fuzzyThreshold` | Editing / Fuzzy Match Threshold | number choices | Missing | `edit/settings.ts:99` |
| `edit.streamingAbort` | Editing / Abort on Failed Preview | toggle | Missing | `edit/settings.ts:124` |
| `edit.recoverInlineEdits` | Editing / Recover Inline Edit Payloads | toggle | Missing | `edit/settings.ts:136` |
| `edit.blockAutoGenerated` | Editing / Block Auto-Generated Files | toggle | Missing | `edit/settings.ts:148` |
| `edit.enforceSeenLines` | Editing / Enforce Seen-Line Guard | toggle | Missing | `edit/settings.ts:160` |
| `edit.blackbox.enabled` | Editing / Record Parse Regressions | toggle | Missing | `edit/settings.ts:172` |
| `edit.autoRepair.enabled` | Editing / Auto-Repair Parse Regressions | toggle | Missing | `edit/settings.ts:184` |
| `readLineNumbers` | Reading / Line Numbers | toggle | Missing | `tools/settings.ts:286` |
| `read.defaultLimit` | Reading / Default Read Limit | number choices | Missing | `tools/settings.ts:298` |
| `read.renderMarkdown` | Reading / Markdown Previews | toggle | Missing | `tools/settings.ts:317` |
| `read.toolResultPreview` | Reading / Inline Read Previews | toggle | Missing | `tools/settings.ts:415` |
| `read.summarize.enabled` | Read Summaries / Read Summaries | toggle | Missing | `tools/settings.ts:329` |
| `read.summarize.prose` | Read Summaries / Prose Summaries | toggle | Missing | `tools/settings.ts:341` |
| `lsp.enabled` | LSP / LSP | toggle | Missing | `lsp/settings.ts:8` |
| `lsp.lazy` | LSP / Lazy LSP Startup | toggle | Missing | `lsp/settings.ts:21` |
| `lsp.shared` | LSP / Shared Language Servers | toggle | Missing | `lsp/settings.ts:34` |
| `lsp.projectConfig` | LSP / Project LSP Config | toggle · lspProjectConfigNotProject | Missing | `lsp/settings.ts:47` |
| `lsp.localBinaries` | LSP / Project-Local LSP Binaries | toggle · lspLocalBinariesNotProject | Missing | `lsp/settings.ts:62` |
| `lsp.workspaceDiagnostics` | LSP / Workspace Diagnostics | toggle · lspWorkspaceDiagnosticsNotProject | Missing | `lsp/settings.ts:76` |
| `lsp.formatOnWrite` | LSP / Format on Write | toggle | Missing | `lsp/settings.ts:98` |
| `lsp.diagnosticsOnWrite` | LSP / Diagnostics on Write | toggle | Missing | `lsp/settings.ts:110` |
| `lsp.diagnosticsOnEdit` | LSP / Diagnostics on Edit | toggle | Missing | `lsp/settings.ts:122` |
| `lsp.diagnosticsDeduplicate` | LSP / Deduplicate Diagnostics | toggle | Missing | `lsp/settings.ts:134` |
| `lsp.requestTimeout` | LSP / Request Timeout | number choices | Missing | `lsp/settings.ts:146` |

### Shell (14)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `bash.enabled` | Bash / Bash | toggle | Missing | `exec/settings.ts:119` |
| `bash.allowCompoundCommands` | Bash / Allow Compound Commands | toggle | Missing | `exec/settings.ts:131` |
| `bash.gitGuard` | Bash / Git Guard | toggle | Missing | `exec/settings.ts:144` |
| `bashInterceptor.enabled` | Bash / Bash Interceptor | toggle | Missing | `exec/settings.ts:186` |
| `bash.direnv` | Bash / direnv Auto-Load | enum | Missing | `exec/settings.ts:206` |
| `shellMinimizer.enabled` | Bash / Shell Minimizer | toggle | Missing | `exec/settings.ts:234` |
| `shellMinimizer.sourceOutlineLevel` | Bash / Shell Minimizer Source Outline | enum | Missing | `exec/settings.ts:270` |
| `eval.py` | Eval & Runtimes / Python Eval Backend | toggle | Missing | `eval/settings.ts:10` |
| `eval.js` | Eval & Runtimes / JavaScript Eval Backend | toggle | Missing | `eval/settings.ts:23` |
| `eval.autoProvision` | Eval & Runtimes / Eval Environment Provisioning | toggle | Missing | `eval/settings.ts:36` |
| `eval.tools.enabled` | Eval & Runtimes / Eval-Defined Tools | toggle | Missing | `eval/settings.ts:48` |
| `eval.workpool.freshAgents` | Eval & Runtimes / Fresh Workpool Agents | toggle | Missing | `eval/settings.ts:61` |
| `python.kernelMode` | Eval & Runtimes / Python Kernel Mode | enum | Missing | `eval/settings.ts:98` |
| `python.interpreter` | Eval & Runtimes / Python Interpreter | text | Missing | `eval/settings.ts:111` |

### Tools (90)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `todo.enabled` | Available Tools / Todos | toggle | Missing | `tools/settings.ts:578` |
| `glob.enabled` | Available Tools / Glob | toggle | Missing | `tools/settings.ts:708` |
| `grep.enabled` | Available Tools / Grep | toggle | Missing | `tools/settings.ts:720` |
| `astGrep.enabled` | Available Tools / AST Grep | toggle | Missing | `tools/settings.ts:771` |
| `astEdit.enabled` | Available Tools / AST Edit | toggle | Missing | `tools/settings.ts:783` |
| `find.enabled` | Available Tools / Find (semantic grep) | menu | Missing | `tools/settings.ts:808` |
| `act.enabled` | Available Tools / Act (judge-picked clicks) | menu | Missing | `tools/settings.ts:831` |
| `debug.enabled` | Available Tools / Debug | toggle | Missing | `tools/settings.ts:911` |
| `launch.enabled` | Available Tools / Services | toggle | Missing | `tools/settings.ts:923` |
| `speechgen.enabled` | Available Tools / Speech Generation | toggle | Missing | `tools/settings.ts:954` |
| `generate_image.enabled` | Available Tools / Generate Image | toggle | Missing | `tools/settings.ts:966` |
| `computer.enabled` | Available Tools / Computer | toggle | Missing | `tools/settings.ts:979` |
| `ratchet.enabled` | Available Tools / Ratchet | toggle | Missing | `tools/settings.ts:991` |
| `archive.enabled` | Available Tools / Archive | toggle | Missing | `tools/settings.ts:1003` |
| `commit.enabled` | Available Tools / Selective commit | toggle | Missing | `tools/settings.ts:1016` |
| `checkpoint.enabled` | Available Tools / Checkpoint/Rewind | toggle | Missing | `tools/settings.ts:1151` |
| `fetch.enabled` | Available Tools / Read URLs | toggle | Missing | `tools/settings.ts:1164` |
| `vault.enabled` | Available Tools / Obsidian Vault | toggle | Missing | `tools/settings.ts:1176` |
| `github.enabled` | Available Tools / GitHub CLI | toggle | Missing | `tools/settings.ts:1189` |
| `gitlab.enabled` | Available Tools / GitLab CLI | toggle | Missing | `tools/settings.ts:1202` |
| `web_search.enabled` | Available Tools / Web Search | toggle | Missing | `tools/settings.ts:1252` |
| `security.enabled` | Available Tools / Security | toggle | Missing | `tools/settings.ts:1264` |
| `ask.enabled` | Available Tools / Ask | toggle | Missing | `tools/settings.ts:1277` |
| `out.enabled` | Available Tools / Out | toggle | Missing | `tools/settings.ts:1289` |
| `browser.enabled` | Available Tools / Browser | toggle | Missing — Browser: not the eval/URL-read fallback toggle. | `tools/browser/settings.ts:7` |
| `disassembler.backend` | Available Tools / Disassembler | menu | Missing | `disasm/settings.ts:4` |
| `todo.reminders` | Todos / Todo Reminders | toggle | Missing | `tools/settings.ts:590` |
| `todo.remindersMax` | Todos / Todo Reminder Limit | number choices | Missing | `tools/settings.ts:602` |
| `todo.midRunNudges` | Todos / Mid-Run Todo Nudges | menu | Missing | `tools/settings.ts:620` |
| `todo.eager` | Todos / Create Todos Automatically | menu | Missing | `tools/settings.ts:648` |
| `todo.backend` | Todos / Todo Backend | live menu | Missing | `tools/settings.ts:673` |
| `tasks.todoClearDelay` | Todos / Todo Auto-Clear Delay | number choices | Missing | `tools/settings.ts:686` |
| `grep.contextBefore` | Grep & Browser / Grep Context Before | number choices | Missing | `tools/settings.ts:732` |
| `grep.contextAfter` | Grep & Browser / Grep Context After | number choices | Missing | `tools/settings.ts:751` |
| `browser.cdpUrl` | Grep & Browser / Browser CDP URL | text | Missing | `tools/browser/settings.ts:19` |
| `browser.relay` | Grep & Browser / Browser Relay | toggle | Missing | `tools/browser/settings.ts:32` |
| `browser.relayUrl` | Grep & Browser / Browser Relay URL | text | Missing | `tools/browser/settings.ts:45` |
| `browser.relayBrowser` | Grep & Browser / Browser Relay Browser | menu | Missing | `tools/browser/settings.ts:75` |
| `browser.headless` | Grep & Browser / Headless Browser | toggle | Missing | `tools/browser/settings.ts:99` |
| `browser.cmux` | Grep & Browser / cmux Browser | toggle | Missing | `tools/browser/settings.ts:112` |
| `browser.tern` | Grep & Browser / Tern Browser | toggle | Missing | `tools/browser/settings.ts:125` |
| `browser.webkit` | Grep & Browser / WebKit Browser | toggle | Missing | `tools/browser/settings.ts:138` |
| `browser.webkitPath` | Grep & Browser / Browser WebKit Path | text | Missing | `tools/browser/settings.ts:151` |
| `browser.freezeOnTurnEnd` | Grep & Browser / Freeze Browser Tabs On Turn End | toggle | Missing | `tools/browser/settings.ts:164` |
| `browser.idleCloseSec` | Grep & Browser / Browser Idle Close Timeout | number choices | Missing | `tools/browser/settings.ts:177` |
| `browser.screenshotDir` | Grep & Browser / Screenshot Directory | text | Missing | `tools/browser/settings.ts:196` |
| `find.verifyModel` | Find / Find Verification Model | text | Missing | `tools/settings.ts:795` |
| `find.timeoutMs` | Find / Find Timeout | number choices | Missing | `tools/settings.ts:880` |
| `computer.display` | Computer / Computer Display | text | Missing | `tools/settings.ts:1029` |
| `computer.takeover` | Computer / Computer Takeover | menu | Missing | `tools/settings.ts:1065` |
| `disassembler.maxOpen` | Disassembler / Max Open Databases | number choices | Missing | `disasm/settings.ts:44` |
| `disassembler.idleCloseSec` | Disassembler / Idle Close Timeout | number choices | Missing | `disasm/settings.ts:64` |
| `ida.python` | IDA Pro / IDA Python | text | Missing | `ida/settings.ts:8` |
| `ida.installDir` | IDA Pro / IDA Install Dir | text | Missing | `ida/settings.ts:21` |
| `ghidra.installDir` | Ghidra / Ghidra Install Dir | text | Missing | `ghidra/settings.ts:4` |
| `ghidra.python` | Ghidra / Ghidra Python | text | Missing | `ghidra/settings.ts:18` |
| `binja.installDir` | Binary Ninja / Binary Ninja Install Dir | text | Missing | `binja/settings.ts:8` |
| `binja.python` | Binary Ninja / Binary Ninja Python | text | Missing | `binja/settings.ts:22` |
| `github.cache.enabled` | GitHub / GitHub View Cache | toggle | Missing | `tools/settings.ts:1215` |
| `tools.artifactSpillThreshold` | Output Limits / Artifact Spill Threshold (KB) | number choices | Missing | `tools/settings.ts:150` |
| `tools.artifactTailBytes` | Output Limits / Artifact Tail Size (KB) | number choices | Missing | `tools/settings.ts:176` |
| `tools.artifactHeadBytes` | Output Limits / Artifact Head Size (KB) | number choices | Missing | `tools/settings.ts:198` |
| `tools.outputMaxColumns` | Output Limits / Output Column Cap | number choices | Missing | `tools/settings.ts:222` |
| `tools.artifactTailLines` | Output Limits / Artifact Tail Lines | number choices | Missing | `tools/settings.ts:244` |
| `tools.artifactMaxBytes` | Output Limits / Artifact File Cap (MB) | number choices | Missing | `tools/settings.ts:265` |
| `images.questionTimeoutMs` | Execution / Image Question Timeout | number choices | Missing | `tools/settings.ts:1105` |
| `images.questionRouting` | Execution / Image Question Routing | menu | Missing | `tools/settings.ts:1125` |
| `tools.intentTracing` | Execution / Intent Tracing | toggle | Missing | `tools/settings.ts:1303` |
| `tools.abortOnFabricatedResult` | Execution / Abort On Fabricated Tool Result | toggle | Missing | `tools/settings.ts:1317` |
| `tools.maxTimeout` | Execution / Max Tool Timeout | number choices | Missing | `tools/settings.ts:1330` |
| `async.printWake` | Execution / Wake Print Mode on Job Results | toggle | Missing | `tools/settings.ts:1361` |
| `async.widgets` | Execution / Live Job Widgets | toggle | Missing | `tools/settings.ts:1374` |
| `wait.idleTimeout` | Execution / Wait Idle Timeout | menu | Missing | `tools/settings.ts:1408` |
| `ssh.multiplexing` | Execution / SSH Multiplexing | toggle | Missing | `ssh/settings.ts:7` |
| `tools.commands` | Discovery & MCP / Tool Commands | toggle | Missing | `tools/settings.ts:1439` |
| `tools.commandDocs` | Discovery & MCP / Tool Command Prompt Docs | menu | Missing | `tools/settings.ts:1452` |
| `tools.commandNotices` | Discovery & MCP / Tool Command Mount Notices | toggle | Missing | `tools/settings.ts:1488` |
| `mcp.enableProjectConfig` | Discovery & MCP / MCP Project Config | toggle | Missing | `mcp/settings.ts:8` |
| `mcp.shared` | Discovery & MCP / Shared MCP Servers | toggle | Missing | `mcp/settings.ts:55` |
| `mcp.evalNamespaces` | Discovery & MCP / MCP Eval Namespaces | toggle | Missing | `mcp/settings.ts:80` |
| `mcp.builtinTransforms` | Discovery & MCP / MCP Built-in Transforms | toggle | Missing | `mcp/settings.ts:93` |
| `mcp.renderMarkdownResults` | Discovery & MCP / MCP Markdown Results | toggle | Missing | `mcp/settings.ts:106` |
| `mcp.notifications` | Discovery & MCP / MCP Update Injection | toggle | Missing | `mcp/settings.ts:118` |
| `extensionHandlers.modeControl` | Extensions / Extension Mode Control | toggle | Missing | `extensibility/settings.ts:165` |
| `extensionRenderers.assistantText` | Extensions / Extension Reply Renderers | toggle | Missing | `extensibility/settings.ts:178` |
| `extensionRenderers.transcriptPresenters` | Extensions / Extension Transcript Presenters | toggle | Missing | `extensibility/settings.ts:191` |
| `dev.autoqa` | Developer / Auto QA | toggle | Missing | `tools/settings.ts:1501` |
| `dev.autoqaPush.endpoint` | Developer / Auto QA Push Endpoint | text | Missing | `tools/settings.ts:1515` |
| `spotlight.experiment.enabled` | Developer / Spotlight Experiment | toggle | Missing | `spotlight/settings.ts:9` |
| `dev.perfSampling` | Developer / Background CPU Sampling | toggle | Missing | `perf/settings.ts:8` |

### Tasks (45)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `plan.enabled` | Modes / Plan Mode | toggle | Partial — Plan: toggle a chat, not feature availability. | `plan-mode/settings.ts:12` |
| `plan.defaultOnStartup` | Modes / Start in Plan Mode | toggle · planModeEnabled | Missing | `plan-mode/settings.ts:24` |
| `plan.autosave` | Modes / Autosave Plans | toggle · planModeEnabled | Missing — Plan: manual save only. | `plan-mode/settings.ts:37` |
| `plan.autosaveDir` | Modes / Autosave Directory | text · planAutosaveEnabled | Missing — Plan: manual destination only. | `plan-mode/settings.ts:50` |
| `goal.enabled` | Modes / Goal Mode | toggle | Missing | `goals/settings.ts:3` |
| `goal.statusInFooter` | Modes / Goal Status in Footer | toggle | Missing | `goals/settings.ts:15` |
| `title.generator` | Modes / Title Generator | menu | Missing — Desktop RPC disables automatic titles. | `utils/title-settings.ts:35` |
| `title.refreshOnReplan` | Modes / Refresh Title on Replan | toggle | Missing — Desktop RPC disables automatic titles. | `utils/title-settings.ts:57` |
| `title.refreshAfterPrompts` | Modes / Refresh Title After Prompts | number choices | Missing — Desktop RPC disables automatic titles. | `utils/title-settings.ts:69` |
| `task.eager` | Subagents / Prefer Task Delegation | menu · RPC | Missing | `task/settings.ts:261` |
| `task.autoParallel` | Subagents / Auto Parallel | menu · RPC | Missing | `task/settings.ts:284` |
| `task.batch` | Subagents / Batch Task Calls | toggle · RPC | Missing | `task/settings.ts:312` |
| `task.steps` | Subagents / Sequential Task Steps | toggle · RPC | Missing | `task/settings.ts:326` |
| `task.structured` | Subagents / Structured Task Results | toggle | Missing | `task/settings.ts:340` |
| `task.speculativeLaunch` | Subagents / Speculative Task Launch | toggle | Missing | `task/settings.ts:353` |
| `task.enableEffort` | Subagents / Per-Task Effort | toggle | Missing | `task/settings.ts:366` |
| `task.perCallModel` | Subagents / Per-Call Model | menu | Missing | `task/settings.ts:379` |
| `task.perCallModelAllow` | Subagents / Per-Call Model Allowlist | JSON array · perCallModelAllowNotProject | Missing | `task/settings.ts:429` |
| `task.maxConcurrency` | Subagents / Max Concurrent Tasks | number choices · RPC | Missing | `task/settings.ts:446` |
| `task.workerThreads` | Subagents / Subagent Worker Threads | number choices · RPC | Missing | `task/settings.ts:480` |
| `task.enableLsp` | Subagents / LSP Edit Checks in Subagents | toggle | Missing | `task/settings.ts:502` |
| `task.crossInstance` | Subagents / Cross-Instance Agent Messaging | toggle | Missing | `task/settings.ts:516` |
| `task.peerMessaging` | Subagents / Subagent Messaging | toggle | Missing | `task/settings.ts:529` |
| `task.maxRecursionDepth` | Subagents / Max Task Recursion | number choices · RPC | Missing | `task/settings.ts:542` |
| `task.maxRuntimeMs` | Subagents / Max Subagent Runtime | number choices | Missing | `task/settings.ts:563` |
| `task.pendingJobs` | Subagents / Subagent Pending Jobs | menu | Missing | `task/settings.ts:587` |
| `task.completionProbe` | Subagents / Subagent Completion Probe | toggle | Missing | `task/settings.ts:614` |
| `task.softRequestBudget` | Subagents / Soft Subagent Request Budget | number choices | Missing | `task/settings.ts:653` |
| `task.softRequestBudgetNotice` | Subagents / Soft Request Budget Notice | toggle | Missing | `task/settings.ts:700` |
| `task.maxEffort` | Subagents / Maximum Per-Spawn Effort | menu | Missing | `task/settings.ts:713` |
| `task.prewalk` | Subagents / Generic Task Prewalk | toggle | Missing | `task/settings.ts:850` |
| `task.isolation.enabled` | Isolation / Allow Isolated Subagents | toggle · RPC | Missing | `task/settings.ts:31` |
| `isolation.backend` | Isolation / Isolation Backend | menu · RPC | Missing | `task/settings.ts:44` |
| `worktree.clone` | Isolation / Clone Checkout into Worktrees | toggle · RPC | Missing | `task/settings.ts:86` |
| `worktree.cleanSource` | Isolation / Clean Source Checkout on /wt | toggle · RPC | Missing | `task/settings.ts:100` |
| `worktree.onStart` | Isolation / Worktree on Start | menu · RPC | Missing | `task/settings.ts:114` |
| `worktree.onExit` | Isolation / Worktree on Exit | menu · RPC | Missing | `task/settings.ts:133` |
| `task.isolation.apply` | Isolation / Apply Isolated Changes | toggle · RPC | Missing | `task/settings.ts:163` |
| `ovnfs.path` | Isolation / ovnfs Binary | text | Missing | `task/settings.ts:177` |
| `task.isolation.merge` | Isolation / Isolation Merge Strategy | menu · RPC | Missing | `task/settings.ts:204` |
| `task.isolation.commits` | Isolation / Isolation Commit Style | menu · RPC | Missing | `task/settings.ts:222` |
| `worktree.base` | Isolation / Worktree Base Directory | text | Missing | `task/settings.ts:240` |
| `skills.enableSkillCommands` | Commands & Skills / Skill Commands | toggle | Missing — Skills: slash completion, no toggle. | `extensibility/settings.ts:54` |
| `commands.enableClaudeProject` | Commands & Skills / Claude Project Commands | toggle | Missing | `extensibility/settings.ts:128` |
| `commands.enableOpencodeProject` | Commands & Skills / OpenCode Project Commands | toggle | Missing | `extensibility/settings.ts:140` |

### Providers (50)

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `providers.maxInFlightRequests` | Services / Max In-Flight Requests | limits | Missing — No per-provider cap editor. | `session/settings.ts:242` |
| `providers.webSearchTimeoutSeconds` | Services / Web Search Timeout | number choices | Missing | `session/settings.ts:1135` |
| `providers.openaiExternalWebAccess` | Services / OpenAI Live Web Search | toggle | Missing | `session/settings.ts:1159` |
| `providers.fetch` | Services / Fetch Provider | menu | Missing | `session/settings.ts:1567` |
| `providers.webSearchProviderChoice` | Services / Model Picks Search Engine | toggle | Missing | `session/settings.ts:1596` |
| `providers.webKeyless` | Services / Keyless Web Services | toggle | Missing | `session/settings.ts:1614` |
| `codexResets.autoRedeem5h` | Services / Codex Auto-Redeem Saved Resets (5h) | menu | Missing | `session/settings.ts:1651` |
| `codexResets.autoRedeemWeekly` | Services / Codex Auto-Redeem Saved Resets (Weekly) | menu | Missing | `session/settings.ts:1657` |
| `claudeResets.autoRedeem5h` | Services / Claude Auto-Redeem Saved Resets (5h) | menu | Missing | `session/settings.ts:1729` |
| `claudeResets.autoRedeemWeekly` | Services / Claude Auto-Redeem Saved Resets (Weekly) | menu | Missing | `session/settings.ts:1735` |
| `claudeResets.autoRedeemFable` | Services / Claude Auto-Redeem Fable Resets | menu | Missing | `session/settings.ts:1741` |
| `codexResets.expirySalvage` | Services / Codex Reset Expiry Salvage | toggle | Missing | `session/settings.ts:1702` |
| `auth.unpausedProviders` | Services / Unpaused Providers | checklist · unpausedProvidersNotProject | Missing — Auth: no risk opt-in list. | `config/model-settings.ts:106` |
| `usage.refreshInterval` | Services / Usage Refresh | menu | Missing — Usage: no native polling control. | `config/model-settings.ts:126` |
| `exa.enabled` | Services / Exa | toggle | Missing | `web/settings.ts:8` |
| `exa.searchMode` | Services / Exa Search Mode | menu | Missing | `web/settings.ts:20` |
| `searxng.endpoint` | Services / SearXNG Endpoint | text | Missing | `web/settings.ts:58` |
| `tts.localVoice` | Services / Local TTS Voice | menu | Missing | `tts/settings.ts:14` |
| `tts.localSpeed` | Services / Local TTS Speed | number choices | Missing | `tts/settings.ts:28` |
| `speech.enabled` | Services / Speech Vocalization | toggle | Missing | `tts/settings.ts:41` |
| `speech.cloud` | Services / Cloud Speech Vocalization | toggle | Missing | `tts/settings.ts:53` |
| `speech.mode` | Services / Speech Vocalization Mode | menu | Missing | `tts/settings.ts:66` |
| `speech.enhanced` | Services / Enhanced Speech Rewriting | toggle | Missing | `tts/settings.ts:85` |
| `speech.voice` | Services / Speech Vocalization Voice | menu | Missing | `tts/settings.ts:98` |
| `speech.speed` | Services / Speech Vocalization Speed | number choices | Missing | `tts/settings.ts:112` |
| `live.voice` | Services / Live Voice | menu | Missing | `live/settings.ts:8` |
| `live.endpoint` | Services / Live Endpoint | text | Missing | `live/settings.ts:34` |
| `live.apiKey` | Services / Live Endpoint API Key | text · credential | Missing | `live/settings.ts:48` |
| `live.sleepPrevention` | Services / Live Sleep Prevention | menu | Missing | `live/settings.ts:61` |
| `providers.fireworksTier` | Fireworks / Fireworks Tier | menu | Missing | `session/settings.ts:1172` |
| `providers.tinyModelDevice` | Tiny Model / Tiny Model Device | menu | Missing | `session/settings.ts:1194` |
| `providers.tinyModelDtype` | Tiny Model / Tiny Model Precision | menu | Missing | `session/settings.ts:1213` |
| `providers.kimiApiFormat` | Protocol / Kimi API Format | menu | Missing | `session/settings.ts:1278` |
| `providers.openaiWebsockets` | Protocol / OpenAI Codex WebSockets | menu | Missing | `session/settings.ts:1296` |
| `providers.openaiResponsesWebsockets` | Protocol / OpenAI Responses WebSockets | toggle | Missing | `session/settings.ts:1314` |
| `providers.openaiLiveSteering` | Protocol / OpenAI Live Steering | toggle | Missing | `session/settings.ts:1326` |
| `providers.muse-code.storeResponses` | Protocol / Muse Code Stored Responses | toggle | Missing | `session/settings.ts:1339` |
| `providers.openai-codex.daybreak` | Protocol / Codex Daybreak Blue | toggle | Missing | `session/settings.ts:1356` |
| `providers.cacheRetention` | Protocol / Prompt Cache Retention | menu | Missing | `session/settings.ts:1372` |
| `providers.cacheWarming` | Protocol / Cache Warming | menu | Missing | `session/settings.ts:1406` |
| `providers.cacheWarmingStrategy` | Protocol / Cache Warming Strategy | menu | Missing | `session/settings.ts:1434` |
| `providers.cacheWarmingCompactPercent` | Protocol / Cache Bridge Compaction Percent | number choices | Missing | `session/settings.ts:1462` |
| `providers.cacheWarmingCompactTokens` | Protocol / Cache Bridge Compaction Tokens | number choices | Missing | `session/settings.ts:1482` |
| `providers.openrouterVariant` | Protocol / OpenRouter Routing | menu | Missing | `session/settings.ts:1542` |
| `provider.appendOnlyContext` | Protocol / Append-Only Context | menu | Missing | `session/settings.ts:1821` |
| `providers.streamFirstEventTimeoutSeconds` | Timeouts / Stream First Event Timeout | number choices | Missing | `session/settings.ts:1502` |
| `providers.streamIdleTimeoutSeconds` | Timeouts / Stream Idle Timeout | number choices | Missing | `session/settings.ts:1522` |
| `providers.anthropic.dumpRefusals` | Privacy / Save Refused Requests | toggle | Missing | `session/settings.ts:1082` |
| `secrets.enabled` | Privacy / Hide Secrets | enum | Missing | `secrets/settings.ts:23` |
| `telemetry.otlpExportEnabled` | Privacy / OTLP Telemetry Export | toggle | Missing — Bundle defaults off, no UI metadata. | `telemetry-settings.ts:8` |

### Metadata without an editor (38)

These labels have metadata but no row under the conversion rules: numbers without choices, or arrays without a JSON editor or choices. The third column is the schema type.

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `tui.wheelLines` | Display / Fullscreen Wheel Lines | number | Missing | `modes/settings.ts:470` |
| `prewalk.escalateTimeoutMs` | Prewalk / Escalate judge timeout | number | Missing | `session/settings.ts:189` |
| `model.toolCallLoopGuard.threshold` | Thinking / Tool-Call Loop Threshold | number | Missing | `session/settings.ts:422` |
| `model.toolCallLoopGuard.exemptTools` | Thinking / Tool-Call Loop Exempt Tools | array | Missing | `session/settings.ts:434` |
| `retry.maxDelayMs` | Retry & Fallback / Max Retry Delay | number | Missing | `session/settings.ts:873` |
| `providers.ollama-cloud.maxConcurrency` | Services / Ollama Cloud Max Concurrency | number | Missing | `session/settings.ts:1123` |
| `codexResets.minBlockedMinutes` | Services / Codex Auto-Redeem Min Block | number | Missing | `session/settings.ts:1663` |
| `codexResets.keepCredits` | Services / Codex Auto-Redeem Reserve | number | Missing | `session/settings.ts:1676` |
| `codexResets.salvageHorizonHours` | Services / Codex Reset Salvage Horizon | number | Missing | `session/settings.ts:1689` |
| `claudeResets.minBlockedMinutes` | Services / Claude Auto-Redeem Min Block | number | Missing | `session/settings.ts:1747` |
| `claudeResets.keepCredits` | Services / Claude Auto-Redeem Reserve | number | Missing | `session/settings.ts:1760` |
| `claudeResets.salvageHorizonHours` | Services / Claude Reset Salvage Horizon | number | Missing | `session/settings.ts:1773` |
| `workspace.additionalDirectories` | General / Additional Workspace Dirs | array | Missing | `session/context-settings.ts:16` |
| `ttsr.disabledRules` | Rules (TTSR) / Disabled Rules | array | Missing | `export/ttsr-settings.ts:119` |
| `read.summarize.minBodyLines` | Read Summaries / Read Summary Body Lines | number | Missing | `tools/settings.ts:353` |
| `read.summarize.minCommentLines` | Read Summaries / Read Summary Comment Lines | number | Missing | `tools/settings.ts:365` |
| `read.summarize.minTotalLines` | Read Summaries / Read Summary Minimum File Length | number | Missing | `tools/settings.ts:377` |
| `read.summarize.unfoldUntil` | Read Summaries / Read Summary Unfold Target | number | Missing | `tools/settings.ts:389` |
| `read.summarize.unfoldLimit` | Read Summaries / Read Summary Unfold Ceiling | number | Missing | `tools/settings.ts:402` |
| `computer.maxWidth` | Computer / Computer Screenshot Width | number | Missing | `tools/settings.ts:1041` |
| `computer.maxHeight` | Computer / Computer Screenshot Height | number | Missing | `tools/settings.ts:1053` |
| `github.cache.softTtlSec` | GitHub / GitHub Cache Soft TTL | number | Missing | `tools/settings.ts:1227` |
| `github.cache.hardTtlSec` | GitHub / GitHub Cache Hard TTL | number | Missing | `tools/settings.ts:1240` |
| `tools.commandInline` | Discovery & MCP / Tool Command Inline Help | array | Missing | `tools/settings.ts:1475` |
| `bash.patterns` | Bash / Bash Approval Patterns | array | Missing | `exec/settings.ts:157` |
| `bash.allowedEnvVars` | Bash / Bash Allowed Environment Variables | array | Missing | `exec/settings.ts:172` |
| `bash.direnvLoadTimeoutMs` | Bash / direnv Load Timeout (ms) | number | Missing | `exec/settings.ts:220` |
| `task.agentIdleTtlMs` | Subagents / Agent Idle TTL | number | Missing | `task/settings.ts:627` |
| `task.maxIdleAgents` | Subagents / Max Idle Agents | number | Missing | `task/settings.ts:640` |
| `goal.continuationModes` | Modes / Goal Continuation Modes | array | Missing | `goals/settings.ts:29` |
| `extensionHandlers.toolCallTimeoutMs` | Extensions / Tool Call Handler Timeout (ms) | number | Missing | `extensibility/settings.ts:152` |
| `exa.searchDelayMs` | Services / Exa Search Delay | number | Missing | `web/settings.ts:45` |
| `mcp.startupTimeoutMs` | Discovery & MCP / MCP Startup Window | number | Missing | `mcp/settings.ts:43` |
| `mcp.idleStopMinutes` | Discovery & MCP / MCP Idle Stop | number | Missing | `mcp/settings.ts:68` |
| `mcp.notificationDebounceMs` | Discovery & MCP / MCP Notification Debounce | number | Missing | `mcp/settings.ts:130` |
| `images.urls.ttlHours` | Vision / Image URL Lifetime (hours) | number | Missing | `blob-broker/settings.ts:90` |
| `images.urls.sshRemotePort` | Vision / Image URL SSH Remote Port | number | Missing | `blob-broker/settings.ts:127` |
| `stream.redactPatterns` | Stream / Extra Redaction Patterns | array | Missing | `stream/settings.ts:24` |

### No panel metadata (173)

The third column is the declared type. Dedicated role, preset, auth and other workflows are evaluated above; absence from the settings panel alone does not decide the desktop verdict.

| upstream key | Section / label | Control / flags | Shob | upstream declaration |
|---|---|---|---|---|
| `setupVersion` | — | number | Missing — No versioned onboarding. | `modes/settings.ts:31` |
| `statusLine.leftSegments` | — | array | Missing | `modes/settings.ts:313` |
| `statusLine.rightSegments` | — | array | Missing | `modes/settings.ts:320` |
| `statusLine.segmentOptions` | — | record | Missing | `modes/settings.ts:327` |
| `tui.maxInlineImageColumns` | — | number | Missing — Declaration removed from bundle. | `modes/settings.ts:373` |
| `tui.maxInlineImageRows` | — | number | Missing — Declaration removed from bundle. | `modes/settings.ts:381` |
| `tui.maxInlineImages` | — | number | Missing | `modes/settings.ts:390` |
| `systemPromptTemplates` | — | record | Missing | `session/settings.ts:519` |
| `retry.enabled` | — | boolean | Missing — Observing a retry is not an auto-retry switch. | `session/settings.ts:850` |
| `retry.baseDelayMs` | — | number | Missing | `session/settings.ts:871` |
| `providers.anthropic.slowMode` | — | enum | Missing | `session/settings.ts:1115` |
| `thinkingBudgets.minimal` | — | number | Missing | `session/settings.ts:1840` |
| `thinkingBudgets.low` | — | number | Missing | `session/settings.ts:1842` |
| `thinkingBudgets.medium` | — | number | Missing | `session/settings.ts:1844` |
| `thinkingBudgets.high` | — | number | Missing | `session/settings.ts:1846` |
| `thinkingBudgets.xhigh` | — | number | Missing | `session/settings.ts:1848` |
| `thinkingBudgets.max` | — | number | Missing | `session/settings.ts:1850` |
| `session.warnCost` | — | number | Missing | `session/settings.ts:1871` |
| `session.maxCost` | — | number | Missing | `session/settings.ts:1879` |
| `auth.broker.url` | — | string | Missing | `config/model-settings.ts:61` |
| `auth.broker.token` | — | string · credential | Missing | `config/model-settings.ts:68` |
| `auth.encrypt` | — | boolean | Missing | `config/model-settings.ts:83` |
| `auth.accountPolicies` | — | array | Missing | `config/model-settings.ts:90` |
| `enabledModels` | — | array | Missing — Models: stars filter the list, not the available scope. | `config/model-settings.ts:153` |
| `disabledProviders` | — | array | Missing — Auth: disconnect is not disable. | `config/model-settings.ts:160` |
| `modelRoles` | — | record | Partial — Models: Shob workspace default only; not upstream role assignments. | `config/model-settings.ts:192` |
| `judgment.attemptTimeoutMs` | — | number | Missing | `config/model-settings.ts:195` |
| `modelPresets` | — | record | Missing | `config/model-settings.ts:208` |
| `modelPreset` | — | string | Missing — Models: no initial preset. | `config/model-settings.ts:215` |
| `modelTags` | — | record | Missing | `config/model-settings.ts:217` |
| `modelProviderOrder` | — | array | Missing | `config/model-settings.ts:219` |
| `cycleOrder` | — | array | Missing | `config/model-settings.ts:221` |
| `compaction.modelThresholds` | — | record | Missing | `session/context-settings.ts:219` |
| `compaction.modelThresholdsEnabled` | — | boolean | Missing | `session/context-settings.ts:231` |
| `compaction.reserveTokens` | — | number | Missing | `session/context-settings.ts:303` |
| `compaction.summaryMaxTokens` | — | number | Missing | `session/context-settings.ts:311` |
| `compaction.keepRecentTokens` | — | number | Missing | `session/context-settings.ts:317` |
| `compaction.autoContinue` | — | boolean | Missing | `session/context-settings.ts:323` |
| `compaction.remoteEndpoint` | — | string | Missing | `session/context-settings.ts:325` |
| `compaction.v2RetainedMessageBudget` | — | number | Missing | `session/context-settings.ts:331` |
| `branchSummary.reserveTokens` | — | number | Missing | `session/context-settings.ts:695` |
| `memories.enabled` | — | boolean · RPC | Missing | `memories/settings.ts:10` |
| `memories.maxRolloutsPerStartup` | — | number | Missing | `memories/settings.ts:17` |
| `memories.maxRolloutAgeDays` | — | number | Missing | `memories/settings.ts:23` |
| `memories.minRolloutIdleHours` | — | number | Missing | `memories/settings.ts:25` |
| `memories.threadScanLimit` | — | number | Missing | `memories/settings.ts:31` |
| `memories.maxRawMemoriesForGlobal` | — | number | Missing | `memories/settings.ts:33` |
| `memories.stage1Concurrency` | — | number | Missing | `memories/settings.ts:39` |
| `memories.stage1LeaseSeconds` | — | number | Missing | `memories/settings.ts:41` |
| `memories.stage1RetryDelaySeconds` | — | number | Missing | `memories/settings.ts:47` |
| `memories.phase2LeaseSeconds` | — | number | Missing | `memories/settings.ts:53` |
| `memories.phase2RetryDelaySeconds` | — | number | Missing | `memories/settings.ts:59` |
| `memories.phase2HeartbeatSeconds` | — | number | Missing | `memories/settings.ts:65` |
| `memories.rolloutPayloadPercent` | — | number | Missing | `memories/settings.ts:71` |
| `memories.phase1InputTokenLimit` | — | number | Missing | `memories/settings.ts:77` |
| `memories.fallbackTokenLimit` | — | number | Missing | `memories/settings.ts:83` |
| `memories.summaryInjectionTokenLimit` | — | number | Missing | `memories/settings.ts:89` |
| `sharpshooter.minPromptLength` | — | number | Missing | `sharpshooter/settings.ts:19` |
| `sharpshooter.intervalMinutes` | — | number | Missing | `sharpshooter/settings.ts:25` |
| `sharpshooter.injectionTokenLimit` | — | number | Missing | `sharpshooter/settings.ts:31` |
| `autolearn.minToolCalls` | — | number | Missing | `autolearn/settings.ts:38` |
| `autolearn.maxTurns` | — | number | Missing | `autolearn/settings.ts:40` |
| `mnemopi.denseMinCosine` | — | number | Missing | `mnemopi/settings.ts:277` |
| `mnemopi.retainEveryNTurns` | — | number | Missing | `mnemopi/settings.ts:349` |
| `mnemopi.recallLimit` | — | number | Missing | `mnemopi/settings.ts:351` |
| `mnemopi.recallContextTurns` | — | number | Missing | `mnemopi/settings.ts:353` |
| `mnemopi.recallMaxQueryChars` | — | number | Missing | `mnemopi/settings.ts:355` |
| `mnemopi.injectionTokenLimit` | — | number | Missing | `mnemopi/settings.ts:361` |
| `mnemopi.debug` | — | boolean | Missing | `mnemopi/settings.ts:367` |
| `hindsight.bankIdPrefix` | — | string | Missing | `hindsight/settings.ts:60` |
| `hindsight.bankMission` | — | string | Missing | `hindsight/settings.ts:110` |
| `hindsight.retainMission` | — | string | Missing | `hindsight/settings.ts:117` |
| `hindsight.retainEveryNTurns` | — | number | Missing | `hindsight/settings.ts:174` |
| `hindsight.retainOverlapTurns` | — | number | Missing | `hindsight/settings.ts:181` |
| `hindsight.retainContext` | — | string | Missing | `hindsight/settings.ts:187` |
| `hindsight.conversationTags` | — | array | Missing | `hindsight/settings.ts:189` |
| `hindsight.recallBudget` | — | enum | Missing | `hindsight/settings.ts:195` |
| `hindsight.recallMaxTokens` | — | number | Missing | `hindsight/settings.ts:203` |
| `hindsight.recallContextTurns` | — | number | Missing | `hindsight/settings.ts:210` |
| `hindsight.recallMaxQueryChars` | — | number | Missing | `hindsight/settings.ts:217` |
| `hindsight.recallTypes` | — | array | Missing | `hindsight/settings.ts:224` |
| `hindsight.debug` | — | boolean | Missing | `hindsight/settings.ts:230` |
| `hindsight.requestTimeoutMs` | — | number | Missing | `hindsight/settings.ts:237` |
| `hindsight.reflectTimeoutMs` | — | number | Missing | `hindsight/settings.ts:244` |
| `hindsight.recallTimeoutMs` | — | number | Missing | `hindsight/settings.ts:251` |
| `hindsight.retainTimeoutMs` | — | number | Missing | `hindsight/settings.ts:258` |
| `hindsight.mentalModelMaxTokens` | — | number | Missing | `hindsight/settings.ts:310` |
| `hindsight.mentalModelMaxRenderChars` | — | number | Missing | `hindsight/settings.ts:329` |
| `edit.modelVariants` | — | record | Missing | `edit/settings.ts:75` |
| `toolInterceptor.rules` | — | array | Missing | `tools/settings.ts:565` |
| `find.hitThreshold` | — | number | Missing | `tools/settings.ts:859` |
| `launch.persist` | — | boolean | Missing — inherits upstream’s service lifetime. | `tools/settings.ts:939` |
| `launch.ownerNotifications` | — | boolean | Missing | `tools/settings.ts:948` |
| `async.maxJobs` | — | number · RPC | Missing | `tools/settings.ts:1350` |
| `dev.autoqaPush.token` | — | string · credential | Missing | `tools/settings.ts:1527` |
| `dev.autoqaConsent` | — | enum | Missing | `tools/settings.ts:1547` |
| `shellPath` | — | string | Missing | `exec/settings.ts:114` |
| `shellCommandPrefix` | — | string | Missing | `exec/settings.ts:117` |
| `bashInterceptor.patterns` | — | array | Missing | `exec/settings.ts:198` |
| `shellMinimizer.settingsPath` | — | string | Missing | `exec/settings.ts:246` |
| `shellMinimizer.only` | — | array | Missing | `exec/settings.ts:252` |
| `shellMinimizer.except` | — | array | Missing | `exec/settings.ts:258` |
| `shellMinimizer.maxCaptureBytes` | — | number | Missing | `exec/settings.ts:264` |
| `shellMinimizer.legacyFilters` | — | boolean | Missing | `exec/settings.ts:283` |
| `eval.envPassthrough.names` | — | array | Missing | `eval/settings.ts:76` |
| `eval.envPassthrough.prefixes` | — | array | Missing | `eval/settings.ts:83` |
| `task.agentSoftRequestBudget` | — | record | Missing | `task/settings.ts:693` |
| `task.maxEffortByModel` | — | record | Missing | `task/settings.ts:729` |
| `task.disabledAgents` | — | array · RPC | Missing | `task/settings.ts:759` |
| `task.agentModelOverrides` | — | record · RPC | Missing | `task/settings.ts:766` |
| `task.agentServiceTierOverrides` | — | record · RPC | Missing | `task/settings.ts:773` |
| `task.agentCompactionThresholdOverrides` | — | record · RPC | Missing | `task/settings.ts:781` |
| `task.agentCacheRetentionOverrides` | — | record · RPC | Missing | `task/settings.ts:789` |
| `task.agentAccountPools` | — | record · RPC | Missing | `task/settings.ts:797` |
| `task.agentPrewalk` | — | record · RPC | Missing | `task/settings.ts:805` |
| `task.agentMcp` | — | record · RPC | Missing | `task/settings.ts:816` |
| `task.agentPrewalkAuto` | — | record · RPC | Missing | `task/settings.ts:836` |
| `task.agentAdvisor` | — | record · RPC | Missing | `task/settings.ts:843` |
| `extensions` | — | array | Missing | `extensibility/settings.ts:10` |
| `disabledExtensions` | — | array | Missing | `extensibility/settings.ts:16` |
| `enabledExtensions` | — | array | Missing | `extensibility/settings.ts:24` |
| `skills.enabled` | — | boolean | Missing — Skills: browse/refresh only. | `extensibility/settings.ts:52` |
| `skills.enableClaudeProject` | — | boolean | Missing | `extensibility/settings.ts:66` |
| `skills.enablePiUser` | — | boolean | Missing | `extensibility/settings.ts:72` |
| `skills.enablePiProject` | — | boolean | Missing | `extensibility/settings.ts:74` |
| `skills.enableAgentsUser` | — | boolean | Missing | `extensibility/settings.ts:76` |
| `skills.enableAgentsProject` | — | boolean | Missing | `extensibility/settings.ts:78` |
| `skills.customDirectories` | — | array | Missing | `extensibility/settings.ts:84` |
| `skills.ignoredSkills` | — | array | Missing | `extensibility/settings.ts:90` |
| `skills.manualSkills` | — | array | Missing | `extensibility/settings.ts:96` |
| `skills.includeSkills` | — | array | Missing | `extensibility/settings.ts:102` |
| `searxng.token` | — | string · credential | Missing | `web/settings.ts:71` |
| `searxng.basicUsername` | — | string | Missing | `web/settings.ts:79` |
| `searxng.basicPassword` | — | string · credential | Missing | `web/settings.ts:87` |
| `searxng.categories` | — | string | Missing | `web/settings.ts:95` |
| `searxng.engines` | — | string | Missing | `web/settings.ts:97` |
| `searxng.language` | — | string | Missing | `web/settings.ts:99` |
| `searxng.safesearch` | — | number | Missing | `web/settings.ts:101` |
| `mcp.allowedServers` | — | array | Missing | `mcp/settings.ts:26` |
| `mcp.acpServers` | — | array | Missing | `mcp/settings.ts:37` |
| `images.urls.options` | — | record | Missing | `blob-broker/settings.ts:52` |
| `images.urls.credentials` | — | record · credential | Missing | `blob-broker/settings.ts:58` |
| `stt.language` | — | string | Missing — Voice: no upstream language control. | `stt/settings.ts:22` |
| `commit.mapReduceEnabled` | — | boolean | Missing | `commit/settings.ts:7` |
| `commit.mapReduceThreshold` | — | number | Missing | `commit/settings.ts:9` |
| `commit.mapBatchTokenBudget` | — | number | Missing | `commit/settings.ts:11` |
| `commit.cacheEnabled` | — | boolean | Missing | `commit/settings.ts:17` |
| `commit.cacheTtlDays` | — | number | Missing | `commit/settings.ts:19` |
| `commit.changelogMaxDiffChars` | — | number | Missing | `commit/settings.ts:21` |
| `gc.blobs` | — | boolean | Missing | `cli/gc-settings.ts:7` |
| `gc.archive` | — | boolean | Missing | `cli/gc-settings.ts:9` |
| `gc.wal` | — | boolean | Missing | `cli/gc-settings.ts:11` |
| `gc.coldArchiveAfterDays` | — | number | Missing | `cli/gc-settings.ts:13` |
| `gc.retainNewestGlobal` | — | number | Missing | `cli/gc-settings.ts:15` |
| `gc.retainNewestPerCwd` | — | number | Missing | `cli/gc-settings.ts:17` |
| `gc.stale` | — | boolean | Missing | `cli/gc-settings.ts:21` |
| `gc.staleRetainNewest` | — | number | Missing | `cli/gc-settings.ts:23` |
| `gc.staleRetainDays` | — | number | Missing | `cli/gc-settings.ts:25` |
| `gc.compress` | — | boolean | Missing | `cli/gc-settings.ts:29` |
| `gc.compressAfterDays` | — | number | Missing | `cli/gc-settings.ts:31` |
| `gc.strip` | — | boolean | Missing | `cli/gc-settings.ts:35` |
| `gc.stripAfterDays` | — | number | Missing | `cli/gc-settings.ts:37` |
| `gc.autoCompress` | — | boolean | Missing | `cli/gc-settings.ts:41` |
| `spotlight.experiment.holdout` | — | number | Missing | `spotlight/settings.ts:27` |
| `spotlight.experiment.scoreFree` | — | number | Missing | `spotlight/settings.ts:39` |
| `spotlight.experiment.tools` | — | array | Missing | `spotlight/settings.ts:51` |
| `spotlight.url` | — | string | Missing | `spotlight/settings.ts:80` |
| `spotlight.model` | — | string | Missing | `spotlight/settings.ts:87` |
| `spotlight.thinking` | — | enum | Missing | `spotlight/settings.ts:93` |
| `spotlight.timeoutMs` | — | number | Missing | `spotlight/settings.ts:101` |
| `models.noJudge` | — | boolean | Missing | `config/auxiliary-model-policy.ts:4` |
| `models.noSpotlight` | — | boolean | Missing | `config/auxiliary-model-policy.ts:7` |
| `models.offline` | — | boolean | Missing | `config/auxiliary-model-policy.ts:10` |

## What is not verified

This is a source baseline. No GPUI interaction, restart, credential exchange, external provider request or migration was run. Statically reachable actions still need isolated-profile desktop checks:

- [ ] Launch with empty, preconfigured and project-overridden profiles. Check first-run discovery, search, keyboard-only access, close/cancel, persistence and cross-project isolation. Check which settings survive reload and what the worker actually receives rather than relying on a selected label.
- [ ] With a disposable local endpoint, create/edit/remove a compatible route. Check exact IDs, sparse effort maps, Off, malformed input, credentials outside YAML, unrelated config preservation and recovery after an interrupted save. Check path-only versus explicitly sent images.
- [ ] Pick models with two native chats, an origin thread and an ACP pane open. Compare same-provider hot switching with provider changes, resume, inherited effort, unsupported choices, failed switches and reset after restart. Check the outgoing service tier independently of reasoning.
- [ ] With disposable credentials only, exercise login success, consent, redirect/device fallback, cancellation, expired credentials, aliases and account selection. Confirm no secrets in output or logs and check which accounts remain after disconnect. Check migration on copies, including existing sign-ins and broker-backed profiles.
- [ ] Exercise permission modes, per-call grants and cancellation in an isolated workspace. Confirm unavailable settings writes remain refused and project settings cannot promote credentials or global policy. Verify voice, plan, attachment and restore controls independently of upstream settings persistence.
