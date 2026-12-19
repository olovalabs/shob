# Shob Desktop runtime settings parity

**Source audit, not an interactive pass.** In a native agent chat, run **`/runtime-settings`** or open **`/manage` → Settings** to inspect and edit the bundled agent runtime’s global settings. **`/settings`** and sidebar Settings still open Shob’s own preferences (appearance, shortcuts, restore and other host behavior). The runtime settings panel is not an ACP-agent or terminal-pane settings editor.

The reference is [OMP 19.8.4 at `99c85c38`](https://github.com/can1357/oh-my-pi/tree/99c85c3874bc661b025fe9f3bbeb15b1d922f4cd/packages/coding-agent/src), also identified by `runtime/UPSTREAM`. The pinned source defines **715** setting IDs; **713** are in Shob’s bundle. **542** upstream keys have panel metadata: **503** could produce a row in OMP before visibility conditions, and **39** lack an upstream editor. **173** have no panel metadata. The native catalog uses registered IDs, not OMP’s panel conversion, so a key can be eligible in Shob without appearing in OMP’s settings panel.

| Upstream grouping | IDs | Eligible in Shob | Private | Read-only | Not bundled |
|---|---:|---:|---:|---:|---:|
| Appearance | 62 | 62 | 0 | 0 | 0 |
| Model | 63 | 62 | 1 | 0 | 0 |
| Interaction | 75 | 69 | 2 | 4 | 0 |
| Context | 34 | 34 | 0 | 0 | 0 |
| Memory | 34 | 31 | 3 | 0 | 0 |
| Files | 27 | 24 | 0 | 3 | 0 |
| Shell | 14 | 11 | 0 | 3 | 0 |
| Tools | 91 | 88 | 0 | 3 | 0 |
| Tasks | 45 | 41 | 1 | 3 | 0 |
| Providers | 58 | 55 | 1 | 2 | 0 |
| Metadata without an editor | 39 | 35 | 4 | 0 | 0 |
| No panel metadata | 173 | 145 | 23 | 3 | 2 |
| Total | 715 | 657 | 35 | 21 | 2 |

## How to read the inventory

- **Eligible** means the setting is registered and not categorically blocked by the desktop settings panel. It does not guarantee every value is editable or that changing it affects GPUI. A row is not editable if it has a sensitive or oversized value, a matching project guard, a controlling session preset, or no writable global configuration. Validation and available choices can narrow edits further. **Project guard** marks the key whose `*NotProject` condition blocks editing when project-sourced.
- **Private** rows expose metadata and provenance, but no value or edit/reset controls. This includes credential-marked settings, protected collections and other sensitive keys. **Read-only** rows can show safe values but cannot be edited or reset in this panel: for example, access and trust policy. Dedicated Permissions, Integrations and Plugins actions are separate; they do not imply access through the generic editor. **Not bundled** means no native registry row.
- **Upstream UI** is an independent tag for presentation, input or startup preferences of OMP’s frontends. For example, a valid `composer.bar`, `statusLine.*` or `tui.*` value does not reconfigure Shob’s composer, window or terminal widget. Runtime settings can share an upstream tab with these keys without being UI-specific: `images.evictionStep` affects provider context, and `live.*` configures live voice rather than the desktop theme. Host controls such as Shob’s Appearance and Session restore are not credited as implementations of similarly named runtime keys.
- The registry list is generated from the domains in `config/all-settings.ts`, expanding the five `magicKeywords.*` registrations from `modes/magic-keywords.ts` and the five saved-reset factory calls in `session/settings.ts`. Upstream editor kinds are derived from `config/settings-defs.ts:215–297`; condition names and the `risk` and `credential` flags describe the upstream declaration, not desktop visibility. The fork keeps `telemetry.otlpExportEnabled` but defaults it off and gives it no panel metadata, keeps `tui.tight` without the upstream layout effect, and omits `tui.maxInlineImageColumns` and `tui.maxInlineImageRows`.
- Upstream paths are relative to the pinned `packages/coding-agent/src/`. **C** = `modes/controllers/selector-controller.ts`; **W** = `ui/overlays/settings/settings.tsx`. Shob paths are checkout-relative; **S** = `src/app/state/`, **R** = `runtime/packages/coding-agent/src/`. The counts exclude plugin-defined fields, individual list values, and `models.yml` fields. Those workflows are considered separately below. **Supported**, **Partial** and **Missing** on workflow rows describe source-visible controls only, not test results.

## Native runtime settings workflow

The Settings tab in native chat’s management panel pages through **12** registry rows at a time. Search uses IDs, kinds, labels, sections, descriptions, warnings and supported choice labels/values, not current values. **Saved only** filters to globally set keys. Rows show provenance; safe values show effective and default previews and a global preview when saved. These are not a raw layer dump. The `Advanced` section includes keys without panel metadata.

For an eligible row, **Edit → Review change → Save** writes the global layer; **Reset** removes a saved global value after confirmation. The editor starts from the saved global value or the default, not from a higher-layer override. It uses boolean/enum choices, plain text or numeric input (including known numeric presets), JSON for unconstrained arrays/maps, and selectable choices with reordering for ordered lists. Cancel leaves configuration unchanged. An empty string is a value, not a reset. Before writing, the runtime reloads configuration, checks the chat and row revision, and validates the new value. Writes are blocked during streaming or compaction. Higher layers still apply, and some settings take effect only in a new chat.

See `src/agent_manage.rs` (`Tab::command`, panel tabs), `src/agent_manage/settings.rs` (search, editing and confirmation), and `R/desktop-settings.ts` (classification, bounds, pagination and persistence). The editor is not an agent-write approval path: `R/desktop-rpc.ts` sets `settingsApproval: false`. GPUI approval modes and exact-call grants live in `S/15_render_agent_permission.rs` and `src/agent_bridge/worker_host.rs`.

## Settings dialogs and configuration workflows

| Upstream action | Shob status and gap | Upstream source |
|---|---|---|
| Open, navigate and close preferences | Supported — `/runtime-settings` opens the native panel, not OMP’s ten-tab layout. `/settings` remains Shob’s app preferences. | `slash-commands/builtin-modes.ts:329–333`; C:494–568; W:794–829 |
| Search broadly and jump between sections/results | Partial — key and metadata search, saved-only filtering and paging; no current-value search or direct section jumps. | W:232–244,461–494,829–898 |
| Inspect source, default, saved and effective values; reset a setting | Supported for eligible values — safe summaries and confirmed global reset, not a full layer inspector or raw project/overlay view. | W:191–209,398–445,1068–1081,1137–1204; `cli/config-cli.ts` |
| Show applicable rows only and preserve project-provided lists | Partial — broader registry visibility; the relevant project guards prevent edits, but the native catalog does not mirror upstream feature visibility or option conditions. | `config/settings-ui.ts:26–55`; W:416–448 |
| Edit booleans, numbers, choices, text, JSON arrays and maps; reorder choices | Supported for eligible values — validated edits and explicit cancel/reset. Native text does not use blank-to-unset. | `config/settings-defs.ts:215–297`; W:594–791 |
| Mask credentials and show risk warnings | Partial — shows declaration warnings but hides private values and bars edits, rather than providing a masked generic credential editor. | `config/settings-ui.ts:57–100`; `config/settings-defs.ts:246–258` |
| Load dynamic theme, composer shape, thinking and todo-backend choices | Partial — static choices are shown when available; the generic editor does not inject runtime menus. The chat Effort control uses the active model separately. | C:494–545,871–894; W:314–346 |
| Preview a theme and restore on cancel; preview composer, status line and snapcompact samples | Missing as runtime previews. Shob’s separate Appearance settings have palette cards. | W:86–107,283–302,564–594,1303–1358 |
| Manage provider concurrency with plan ceiling and clear-one/all actions | Partial — edit/reset `providers.maxInFlightRequests` as a global JSON map, not a dedicated limit dashboard. | `ui/overlays/settings/provider-limits.tsx:20–158`; `session/settings.ts` |
| Persist a global value without removing higher layers or editing the active preset | Supported for eligible values — global write/reset only; preset-controlled values are read-only in this panel. | `config/registry.ts`; `config/settings.ts` |
| Approve an agent’s `cfg://` write, including timeout denial | Missing — intentionally unavailable in the desktop worker. | `sdk.ts`; `internal-urls/cfg-protocol.ts` |
| Plugins: inventory, installed scope/version, project shadowing, enable/disable npm and marketplace plugins | Supported through `/plugins`, not through the registry editor. Includes marketplace sources/catalogs and reviewed changes (`src/agent_manage/plugins.rs`; `R/desktop-plugins.ts`). | `modes/view-model/overlays/plugin-settings.ts`; `ui/overlays/plugins/settings.tsx` |
| Plugins: feature switches, manifest settings, masked fields, refresh | Supported through the plugin panel for supported manifest field types; user/project scope where offered, with write-only secrets in user settings. These keys are not registry IDs. | `ui/overlays/plugins/settings.tsx`; C:550–557 |
| Advisor editor: project/user WATCHDOG files, profiles, instructions and statistics | Missing as a dedicated workflow; eligible `advisor.*` keys in the generic editor are not a WATCHDOG editor. | C:665–752; `ui/overlays/advisor-config/advisor-config.tsx` |
| Versioned onboarding, accessibility, theme, updates, sign-in and default model | Partial — separate Appearance, Integrations and Models routes, not a versioned wizard. | `modes/setup.ts`; `ui/setup/wizard.tsx` |
| Reopen provider-only setup without marking onboarding complete | Partial — `/auth` or Add providers opens Integrations, not OMP’s setup wizard. | `slash-commands/builtin-modes.ts:336–349`; `modes/setup.ts`; `ui/setup/scenes/sign-in.tsx` |

## Models and reasoning

**Models route:** Select model and effort in native chat (`S/13_render_shob_input_bar.rs:252–299`), `/model`, or the Choose model shortcut opens `S/08_update_chat_mode.rs:50–175`. `S/14_render_agent_auth_layer.rs:259–378,429–507,638–744` takes a matching worker’s availability snapshot or falls back to the main catalog. It filters ready providers and searches IDs/names by substring. `src/agent_auth.rs:175–226,244–284` keeps per-project availability separate from global auth/effort metadata. The UI uses `get_available_models` (`src/agent_bridge_rpc.rs:266–282,582`), not upstream’s richer `get_model_picker`.

**Selection scope matters.** An ordinary native pick updates other native panes and `default_agent_model`; origin threads and ACP transitions are handled separately. Native `/switch` opens a picker labeled **This chat only** without changing the workspace default (`S/09_poll_agent_events.rs`, `S/08_update_chat_mode.rs`, `S/14_render_agent_auth_layer.rs`). Even the custom bot model row says “Choose the workspace model” (`S/custom_bots.rs:487–552`). An idle same-provider worker can receive `set_model`; otherwise the next launch can pass `--model` (`src/app/05_panechat.rs:286–357`, `src/agent_bridge_rpc.rs:435–471,664–696`). The RPC path does not request upstream role persistence (`R/modes/rpc/rpc-mode.ts:2970–2978`, `R/session/model-controls.ts:276–312`).

**Effort route:** `S/14_render_agent_auth_layer.rs:847–1116` renders reasoning controls and reset; Quick reasoning and priority service are separate; `S/07_on_pane_input_changed.rs:763–838` and `S/09_poll_agent_events.rs:971–1034` set the override. `src/app/05_panechat.rs:270–285` prefers live levels; `src/agent_bridge/worker_host.rs:85–99` accepts inherit/off/minimal/low/medium/high/xhigh/max, and `src/agent_bridge_rpc.rs:488–513,990–1030` coordinates the worker. `R/modes/rpc/rpc-mode.ts:3007–3029` does not advertise auto/inherit through the Pi-compatible level list. Inherit clears a local override, not upstream’s automatic effort algorithm. `R/session/model-controls.ts:616–668` distinguishes live changes from persistent defaults.

| upstream control | Shob assessment | upstream source |
|---|---|---|
| Open picker, browse connected models, highlight current choice, pick a concrete model | Supported — model pill, keyboard or `/model`; see Models route. | C:900–906,983–1041; `ui/overlays/pickers/model-picker.tsx:171–246` |
| Scope to a connected provider and search by ID/name | Supported — provider tabs, text filter, Tab/Shift-Tab and arrows/Enter. Shob also has stars and numbered selection. | `ui/overlays/pickers/model-picker.tsx:224–248,547–561` |
| Session-only switch and scoped subagent target without changing defaults | Partial — native `/switch` can change only this chat; this is not an upstream role or scoped subagent assignment. | C:933–981,1035–1064 |
| Fuzzy match, `provider/model` prefix, `@role` search, `:level` / `:speed` and direct selector arguments | Partial — substring filtering only; no native selector parser or role scope. | `slash-commands/builtin-modes.ts:460–534`; `modes/view-model/overlays/model-browser.ts:729–803,875–985` |
| Recent/MRU, provider affinity and role ranking, all/chat/kinds filters, locked providers | Missing — stars are manually selected, not usage history or role sorting. | `ui/overlays/pickers/model-hub.tsx:73–138,550–622`; `modes/view-model/overlays/model-browser.ts:185–222,430–505` |
| Copyable selector, held/automatic roles, kind and capability badges; context, max output, costs, tiered speed/TTFT and samples | Missing as a model comparison view — the selected model’s effort control is not this preview. | `ui/overlays/pickers/model-browser.tsx:176–315` |
| Warn when current history exceeds target context; preview compaction and show its source | Missing from the picker. Worker maintenance is not a warning. | `ui/overlays/pickers/model-browser.tsx:90–123,209–221,265–279`; C:949–966 |
| Per-model compaction base, fixed trigger, percentage, preview, confirmation and reset | Missing — `/compact` runs an operation, not policy editing. | C:1355–1390; `modes/view-model/overlays/model-hub.ts:80–102` |
| Manually refresh a provider and inspect idle/cached/empty/offline/auth failures | Partial — picker re-queries a live catalog and Integrations has discovery retry; no per-provider online refresh or diagnostic state. | `ui/overlays/pickers/model-hub-state.ts:603–625,2139–2149`; `cli/models-cli.ts:265–299` |
| Provider login from hub and return to the same provider | Partial — picker’s plus button opens Integrations; no locked-row login-and-reopen target. | C:1334–1344,1498–1503 |
| Open provider’s access management page | Missing. | C:1338; `ui/overlays/pickers/model-hub-state.ts:2146` |
| Choose a provider mark, built-in logo, picture file or reset | Missing — static icons are not configurable provider marks. | C:1451–1494; `ui/overlays/pickers/provider-icon-selector.tsx:90–120,344–390` |
| Assign or clear default role and its thinking level, with explicit project/global scope | Partial — Shob workspace default and eligible global default effort; `modelRoles` is private in Runtime Settings, and there is no layered role-assignment sheet. | C:1132–1237; `config/settings.ts:2296–2359` |
| Assign chat roles `smol`, `slow`, `vision`, `plan`, `commit`, `tiny`, `memory`, `task`, `advisor`, `widget` | Missing for each role. | `config/model-roles.ts:56–67`; C:1132–1237 |
| Assign kind roles `image`, `web`, `speech`, `dictation`, `judge` | Missing for each role — selecting a Shob speech model is separate. | `config/model-roles.ts:68–91` |
| Create custom roles, set or clear them, configure role tags, colors and visibility | Missing. | `config/model-roles.ts:126–165`; `ui/overlays/pickers/model-hub-state.ts:1815–1909` |
| Quick-role cycle, add/remove and reorder stops, select by role | Missing — model favorites do not set `cycleOrder`. | C:1040–1051,1344–1354; `ui/overlays/pickers/model-hub.tsx:209–245` |
| Set session-only Task override or persistent per-agent models, tiers, effort ceilings, compaction, caches and account pools | Missing — not equivalent to a Shob bot’s workspace model. | C:1051–1064; `task/settings.ts`; `config/account-pools.ts:9–72` |
| Create, reorder, edit effort and clear fallback chains by role, model or provider wildcard | Missing. | C:1319–1332; `ui/overlays/pickers/model-hub-state.ts:1369–1390,1841–1890` |
| List, save, switch, cycle, clear and delete presets; retain session-only preset edits on resume | Missing as a dedicated workflow. `modelPresets` is private and `modelPreset` is read-only in Runtime Settings. | C:1391–1416; `slash-commands/builtin-modes.ts:888–930`; `config/settings.ts:2504–2618` |
| Pick an advertised conventional effort, reset to inherited behavior, cycle via a configurable shortcut | Supported — slider and `/thinking` for available levels; cycle is unbound by default (`src/shortcuts.rs:84–87`; `S/shortcuts.rs:418–422,448–483`). | C:2936–2950; `slash-commands/builtin-modes.ts:816–864` |
| Auto effort, automatic ceiling, provider-specific nonstandard levels, frozen slider reason and role-level clamps | Missing as controls — the host has a fixed accepted vocabulary and hides an off-only ladder. | `modes/view-model/overlays/model-picker.ts:78–128`; `session/model-controls.ts:616–668` |
| Adjust effort while previewing a prospective model and preserve it when closing on the current row | Partial — Shob’s slider edits the selected model, not an uncommitted highlighted row. | C:1065–1071; `modes/view-model/overlays/model-picker.ts:17–44` |
| Priority `/fast`, `/ultrafast`, flex or lower-priority `/slow` and family-specific service tiers | Partial — native commands and a priority button address service tiers where supported; Quick is a separate reasoning override. Eligible `tier.*` registry keys have global editors, not a provider/model tier comparison sheet. | `slash-commands/builtin-modes.ts:535–546`; C:933–945 |
| Inspect, set and reset session temperature, top-p and top-k | Supported through native `/sampling`; the generic editor changes global defaults instead. | `slash-commands/builtin-modes.ts:824–864`; `R/slash-commands/builtin-modes.ts:466–501` |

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
| Native provider usage, active identities, unavailable accounts, limits/history heatmap, detail refresh | Partial — native `/usage` shows session/subagent totals, account limits, unavailable states and quota refresh. This is separate from ACP Agents Usage; no historical heatmap. | C:590–661; `ui/overlays/panels/usage-dashboard-model.ts:454–475` |
| Choose an eligible account and spend a saved usage reset; configure consent by window/provider | Partial — the Usage panel reports available reset credits and eligible `codexResets.*` / `claudeResets.*` settings are global controls, not an interactive redemption picker. | C:2843–2914; `slash-commands/builtin-session.ts:581–606`; `session/settings.ts:1631–1787` |
| Pause opt-in with reason, account policy/reserves, broker URL/token, vault encryption and usage polling | Partial — safe `usage.refreshInterval` is editable in Runtime Settings; broker URL/token and account policy values are private, and `auth.unpausedProviders` is read-only there. | `config/model-settings.ts:55–151`; `session/auth-broker-config.ts:198–229,318–327` |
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

The upstream section and control describe the pinned UI. The **Desktop registry** column describes Shob’s global editor; **Upstream UI** marks a frontend-specific setting independently of whether its stored value is editable.


### Appearance (62)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `theme.dark` | Theme / Dark Theme | live menu | Eligible — Shob theme is separate | `modes/settings.ts:80` |
| `theme.light` | Theme / Light Theme | live menu | Eligible — Shob theme is separate | `modes/settings.ts:95` |
| `symbolPreset` | Theme / Symbol Preset | menu | Eligible · Upstream UI | `modes/settings.ts:110` |
| `colorBlindMode` | Theme / Color-Blind Mode | toggle | Eligible · Upstream UI | `modes/settings.ts:134` |
| `composer.shape` | Composer / Composer Shape | live menu | Eligible · Upstream UI | `modes/settings.ts:159` |
| `composer.tokenRate` | Composer / Generation Rate | toggle | Eligible · Upstream UI | `modes/settings.ts:173` |
| `composer.providerIcon` | Composer / Provider Icon | toggle | Eligible · Upstream UI | `modes/settings.ts:186` |
| `composer.bar` | Composer / Composer Bar | ordered list | Eligible · Upstream UI — Tern composer, not Shob | `modes/settings.ts:199` |
| `statusLine.preset` | Status Line / Status Line Preset | menu | Eligible · Upstream UI | `modes/settings.ts:238` |
| `statusLine.separator` | Status Line / Status Line Separator | menu | Eligible · Upstream UI | `modes/settings.ts:260` |
| `statusLine.contextLine` | Status Line / Context-Reactive Line | menu | Eligible · Upstream UI | `modes/settings.ts:283` |
| `statusLine.sessionAccent` | Status Line / Session Accent | toggle | Eligible · Upstream UI | `modes/settings.ts:314` |
| `statusLine.transparent` | Status Line / Transparent Status Line | toggle | Eligible · Upstream UI | `modes/settings.ts:326` |
| `statusLine.compactThinkingLevel` | Status Line / Compact Thinking Level | toggle | Eligible · Upstream UI | `modes/settings.ts:339` |
| `statusLine.showHookStatus` | Status Line / Show Hook Status | toggle | Eligible · Upstream UI | `modes/settings.ts:352` |
| `terminal.showImages` | Images / Show Inline Images | toggle · hasImageProtocol | Eligible · Upstream UI | `modes/settings.ts:385` |
| `images.evictionStep` | Images / Image Eviction Step | number choices | Eligible | `modes/settings.ts:398` |
| `images.noAutoResize` | Images / Keep Original Image Size | toggle | Eligible | `modes/settings.ts:417` |
| `images.blockImages` | Images / Block Images | toggle | Eligible | `modes/settings.ts:430` |
| `tui.resizeScrollback` | Display / Resize Scrollback | menu | Eligible · Upstream UI | `modes/settings.ts:468` |
| `tui.screen` | Display / Screen | menu | Eligible · Upstream UI | `modes/settings.ts:499` |
| `tui.copyOnSelect` | Display / Fullscreen Copy on Select | toggle | Eligible · Upstream UI | `modes/settings.ts:528` |
| `tui.fullscreenMouse` | Display / Fullscreen Mouse | toggle | Eligible · Upstream UI | `modes/settings.ts:552` |
| `tui.exitTranscript` | Display / Fullscreen Exit Transcript | toggle | Eligible · Upstream UI | `modes/settings.ts:565` |
| `tui.scrollbar` | Display / Fullscreen Scrollbar | toggle | Eligible · Upstream UI | `modes/settings.ts:578` |
| `terminal.showProgress` | Display / Native Terminal Progress | toggle | Eligible · Upstream UI | `modes/settings.ts:590` |
| `terminal.programStatus` | Display / Program Status (OSC 7501) | toggle | Eligible · Upstream UI | `modes/settings.ts:603` |
| `tui.textSizing` | Display / Large Headings (Kitty) | toggle | Eligible · Upstream UI | `modes/settings.ts:616` |
| `tui.colorfulMarkdown` | Display / Colorful Markdown | toggle | Eligible · Upstream UI | `modes/settings.ts:629` |
| `tui.renderMermaid` | Display / Render Mermaid Diagrams | toggle | Eligible · Upstream UI | `modes/settings.ts:642` |
| `tui.codeFrame` | Display / Frame Code Blocks | toggle | Eligible · Upstream UI | `modes/settings.ts:654` |
| `tui.renderSvg` | Display / Render SVG Figures | toggle | Eligible · Upstream UI | `modes/settings.ts:667` |
| `tui.renderEmbeds` | Display / Render Embedded Images and Pages | toggle | Eligible · Upstream UI | `modes/settings.ts:680` |
| `tui.autoGraph` | Display / Auto-Graph Tables | menu | Eligible · Upstream UI | `modes/settings.ts:693` |
| `tui.reactions` | Display / Agent Reactions | toggle | Eligible · Upstream UI | `modes/settings.ts:726` |
| `tui.codexResetFireworks` | Display / Codex Reset Fireworks | toggle | Eligible · Upstream UI | `modes/settings.ts:738` |
| `tui.titleState` | Display / Terminal Title Run State | toggle | Eligible · Upstream UI | `modes/settings.ts:752` |
| `tui.titlePrefix` | Display / Terminal Title Prefix | text | Eligible · Upstream UI | `modes/settings.ts:765` |
| `tui.titleSpinner` | Display / Terminal Title Spinner | menu | Eligible · Upstream UI | `modes/settings.ts:778` |
| `tui.spinnerInterval` | Display / Spinner Interval (ms) | number choices | Eligible · Upstream UI | `modes/settings.ts:803` |
| `tui.maxFps` | Display / Max Frames Per Second | number choices | Eligible · Upstream UI | `modes/settings.ts:828` |
| `tui.showLinkUrl` | Display / Link URLs | toggle | Eligible · Upstream UI | `modes/settings.ts:852` |
| `tui.hyperlinks` | Display / Terminal Hyperlinks | enum | Eligible · Upstream UI | `modes/settings.ts:865` |
| `tui.mouse` | Display / Mouse Click-to-Focus | toggle | Eligible · Upstream UI | `modes/settings.ts:879` |
| `tui.tight` | Display / Tight Layout | toggle | Eligible · Upstream UI | `modes/settings.ts:895` |
| `display.shimmer` | Display / Shimmer | menu | Eligible · Upstream UI | `modes/settings.ts:910` |
| `tui.motion` | Display / Motion | menu | Eligible · Upstream UI | `modes/settings.ts:928` |
| `display.pinnedAgents` | Display / Pinned Agents | menu | Eligible · Upstream UI | `modes/settings.ts:970` |
| `display.subagentLivePreview` | Display / Subagent Live Preview | toggle | Eligible · Upstream UI | `modes/settings.ts:989` |
| `display.smoothStreaming` | Display / Smooth Streaming | toggle | Eligible · Upstream UI | `modes/settings.ts:1001` |
| `display.toolActivity` | Display / Tool Activity | menu | Eligible · Upstream UI | `modes/settings.ts:1017` |
| `display.usage.enabled` | Display / Usage Lines | toggle | Eligible · Upstream UI | `modes/settings.ts:1043` |
| `display.usage.items` | Display / Usage Items | checklist · usageLinesShown | Eligible · Upstream UI | `modes/settings.ts:1055` |
| `display.stepSummaries` | Display / Step Summaries | toggle · requestUsageShown | Eligible · Upstream UI | `modes/settings.ts:1089` |
| `display.cacheMissMarker` | Display / Cache Miss Marker | toggle | Eligible · Upstream UI | `modes/settings.ts:1103` |
| `display.shellVisualization` | Display / Shell Visualization | toggle | Eligible · Upstream UI | `modes/settings.ts:1115` |
| `display.advisorCollapsedLines` | Display / Advisor Collapsed Lines | number choices | Eligible · Upstream UI | `modes/settings.ts:1127` |
| `display.collapseCompacted` | Display / Collapse Compacted History | toggle | Eligible · Upstream UI | `modes/settings.ts:1147` |
| `showHardwareCursor` | Display / Show Hardware Cursor | toggle | Eligible · Upstream UI | `modes/settings.ts:1160` |
| `tui.imeSafeCursor` | Display / IME-Safe Prompt Layout | toggle | Eligible · Upstream UI | `modes/settings.ts:1172` |
| `task.showResolvedModelBadge` | Display / Show Resolved Model Badge | toggle | Eligible · Upstream UI | `task/settings.ts:863` |
| `title.icons` | Display / Title Icons | menu | Eligible · Upstream UI | `utils/title-settings.ts:13` |

### Model (63)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `prewalk.enabled` | Prewalk / Enable Prewalk | toggle | Eligible | `session/settings.ts:102` |
| `prewalk.from` | Prewalk / Prewalk planning model | text | Eligible | `session/settings.ts:115` |
| `prewalk.into` | Prewalk / Prewalk target | text | Eligible | `session/settings.ts:128` |
| `prewalk.auto` | Prewalk / Auto Prewalk | menu | Eligible | `session/settings.ts:141` |
| `prewalk.autoTarget` | Prewalk / Auto-prewalk target | text | Eligible | `session/settings.ts:176` |
| `images.describeForTextModels` | Vision / Describe Images for Text Models | toggle | Eligible | `session/settings.ts:265` |
| `defaultThinkingLevel` | Thinking / Thinking Level | menu | Eligible | `session/settings.ts:283` |
| `hideThinkingBlock` | Thinking / Hide Thinking Blocks | toggle | Eligible · Upstream UI | `session/settings.ts:297` |
| `expandThinkingBlocks` | Thinking / Expand Thinking Blocks | toggle · nativeRendering | Eligible · Upstream UI | `session/settings.ts:309` |
| `proseOnlyThinking` | Thinking / Prose Only Thinking | toggle | Eligible | `session/settings.ts:322` |
| `omitThinking` | Thinking / Omit Thinking summaries | toggle | Eligible | `session/settings.ts:334` |
| `thinkingProgressUpdates` | Thinking / Progress updates instead of summaries | toggle | Eligible | `session/settings.ts:346` |
| `externalThinking` | Thinking / External Thinking | toggle · risk | Eligible | `session/settings.ts:359` |
| `model.loopGuard.enabled` | Thinking / Loop Guard | toggle | Eligible | `session/settings.ts:372` |
| `model.loopGuard.checkAssistantContent` | Thinking / Loop Guard Scan Prose | toggle | Eligible | `session/settings.ts:386` |
| `model.loopGuard.toolCallReminder` | Thinking / Loop Guard Tool-Call Reminder | toggle | Eligible | `session/settings.ts:398` |
| `model.toolCallLoopGuard.enabled` | Thinking / Tool-Call Loop Guard | toggle | Eligible | `session/settings.ts:411` |
| `inlineToolDescriptors` | Prompt / Inline Tool Descriptors | menu | Eligible | `session/settings.ts:448` |
| `includeModelInPrompt` | Prompt / Include Model in Prompt | toggle | Eligible | `session/settings.ts:471` |
| `includeWorkspaceTree` | Prompt / Include Workspace Tree | toggle | Eligible | `session/settings.ts:533` |
| `skillful` | Prompt / List Skills in Prompt | toggle | Eligible | `session/settings.ts:546` |
| `personality` | Prompt / Personality | menu | Eligible | `session/settings.ts:562` |
| `temperature` | Sampling / Temperature | number choices | Eligible | `session/settings.ts:594` |
| `topP` | Sampling / Top P | number choices | Eligible | `session/settings.ts:614` |
| `topK` | Sampling / Top K | number choices | Eligible | `session/settings.ts:634` |
| `minP` | Sampling / Min P | number choices | Eligible | `session/settings.ts:653` |
| `presencePenalty` | Sampling / Presence Penalty | number choices | Eligible | `session/settings.ts:671` |
| `repetitionPenalty` | Sampling / Repetition Penalty | number choices | Eligible | `session/settings.ts:690` |
| `textVerbosity` | Sampling / Text Verbosity | menu | Eligible | `session/settings.ts:734` |
| `tier.openai` | Sampling / Service Tier — OpenAI | menu | Eligible | `session/settings.ts:752` |
| `tier.anthropic` | Sampling / Service Tier — Anthropic | menu | Eligible | `session/settings.ts:767` |
| `tier.google` | Sampling / Service Tier — Google | menu | Eligible | `session/settings.ts:782` |
| `tier.devin` | Sampling / Service Tier — Devin | menu | Eligible | `session/settings.ts:797` |
| `tier.subagent` | Sampling / Service Tier — Subagent | menu | Eligible | `session/settings.ts:818` |
| `tier.advisor` | Sampling / Service Tier — Advisor | menu · advisorEnabled | Eligible | `session/settings.ts:833` |
| `retry.maxRetries` | Retry & Fallback / Retry Attempts | number choices | Eligible | `session/settings.ts:853` |
| `retry.waitForUsageReset` | Retry & Fallback / Wait For Usage Reset | toggle | Eligible | `session/settings.ts:887` |
| `retry.modelFallback` | Retry & Fallback / Retry Model Fallback | toggle | Eligible | `session/settings.ts:901` |
| `retry.fallbackOn` | Retry & Fallback / Fallback Trigger | menu | Eligible | `session/settings.ts:914` |
| `retry.rateLimitWalksChain` | Retry & Fallback / Rate Limit Walks Chain | toggle | Eligible | `session/settings.ts:940` |
| `retry.usageAwareFallback` | Retry & Fallback / Usage-Aware Fallback | toggle | Eligible | `session/settings.ts:953` |
| `retry.usageReservePct` | Retry & Fallback / Reserve Margin | number choices · usageAwareFallbackEnabled | Eligible | `session/settings.ts:966` |
| `retry.usageReservePolicy` | Retry & Fallback / Reserve Policy | menu · usageAwareFallbackEnabled | Eligible | `session/settings.ts:987` |
| `retry.fallbackChains` | Retry & Fallback / Retry Fallback Chains | JSON map | Eligible | `session/settings.ts:1018` |
| `retry.fallbackRevertPolicy` | Retry & Fallback / Fallback Revert Policy | menu | Eligible | `session/settings.ts:1031` |
| `providers.anthropic.serverSideFallback` | Retry & Fallback / Anthropic Server-Side Fallback (Fable 5) | toggle | Eligible | `session/settings.ts:1070` |
| `providers.anthropic.cacheKeepalive` | Retry & Fallback / Anthropic Cache Keepalive | toggle | Eligible | `session/settings.ts:1096` |
| `providers.autoThinkingMaxEffort` | Thinking / Auto Thinking Ceiling | menu · autoThinkingActive | Eligible | `session/settings.ts:1233` |
| `advisor.enabled` | Advisor / Enable Advisor | toggle | Eligible | `advisor/settings.ts:12` |
| `advisor.syncBacklog` | Advisor / Advisor Sync Backlog | enum · advisorEnabled | Eligible | `advisor/settings.ts:26` |
| `advisor.immuneTurns` | Advisor / Advisor Immune Turns | number choices · advisorEnabled | Eligible | `advisor/settings.ts:42` |
| `advisor.continueSeverity` | Advisor / Advisor Continue Severity | menu · advisorEnabled | Eligible | `advisor/settings.ts:65` |
| `advisor.reviewMode` | Advisor / Advisor Review Mode | menu · advisorEnabled | Eligible | `advisor/settings.ts:86` |
| `advisor.reviewInterval` | Advisor / Advisor Review Interval | number choices · advisorEnabled | Eligible | `advisor/settings.ts:106` |
| `advisor.maxNotesPerUpdate` | Advisor / Advisor Max Notes Per Update | number choices · advisorEnabled | Eligible | `advisor/settings.ts:128` |
| `advisor.evictStaleResults` | Advisor / Advisor Evict Stale Results | toggle · advisorEnabled | Eligible | `advisor/settings.ts:150` |
| `modelRoleStorage` | Prompt / Model Role Storage | menu | Eligible | `config/model-settings.ts:167` |
| `images.urls.enabled` | Vision / Serve Images as URLs | toggle | Eligible | `blob-broker/settings.ts:25` |
| `images.urls.backends` | Vision / Image URL Backends | ordered list | Eligible | `blob-broker/settings.ts:38` |
| `images.urls.command` | Vision / Image Upload Command | text | Private | `blob-broker/settings.ts:65` |
| `images.urls.publicBaseUrl` | Vision / Image URL Public Base | text | Eligible | `blob-broker/settings.ts:78` |
| `images.urls.bindHost` | Vision / Image URL Bind Host | text | Eligible | `blob-broker/settings.ts:103` |
| `images.urls.sshTarget` | Vision / Image URL SSH Target | text | Eligible | `blob-broker/settings.ts:115` |

### Interaction (75)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `autoResume` | Startup & Updates / Auto Resume | toggle | Eligible · Upstream UI | `modes/settings.ts:36` |
| `git.enabled` | Git / Enable Git Integration | toggle | Eligible | `modes/settings.ts:49` |
| `git.childRepoDiscovery` | Git / Discover Child Repository | toggle | Eligible | `modes/settings.ts:62` |
| `steeringMode` | Input / Steering Mode | enum | Eligible | `modes/settings.ts:1191` |
| `followUpMode` | Input / Follow-Up Mode | enum | Eligible | `modes/settings.ts:1204` |
| `interruptMode` | Input / Interrupt Mode | enum | Eligible | `modes/settings.ts:1217` |
| `btw.inject` | Input / /btw Steering Inject | toggle | Eligible | `modes/settings.ts:1230` |
| `steeringTarget` | Input / Steering Target | enum | Eligible | `modes/settings.ts:1243` |
| `tui.vimMode` | Input / Vim Editing Mode | toggle | Eligible · Upstream UI | `modes/settings.ts:1257` |
| `tui.vimModeDisplay` | Input / Vim Mode Indicator | menu · vimModeEnabled | Eligible · Upstream UI | `modes/settings.ts:1272` |
| `tui.vimShowCommand` | Input / Vim Show Command | toggle · vimModeEnabled | Eligible · Upstream UI | `modes/settings.ts:1295` |
| `tui.vimYankToClipboard` | Input / Vim Yanks Copy to Clipboard | toggle · vimModeEnabled | Eligible · Upstream UI | `modes/settings.ts:1309` |
| `tui.vimStartMode` | Input / Vim Start Mode | menu · vimModeEnabled | Eligible · Upstream UI | `modes/settings.ts:1323` |
| `loop.mode` | Input / Loop Mode | menu | Eligible | `modes/settings.ts:1341` |
| `loop.conditionTimeoutMs` | Input / Loop Condition Timeout (ms) | number choices | Eligible | `modes/settings.ts:1367` |
| `composer.recallClearedDrafts` | Input / Recall Cleared Drafts | toggle | Eligible · Upstream UI | `modes/settings.ts:1387` |
| `doubleEscapeAction` | Input / Double-Escape Action | enum | Eligible · Upstream UI | `modes/settings.ts:1401` |
| `input.bareExitOnEmptySession` | Input / Bare Exit on Empty Session | toggle | Eligible · Upstream UI | `modes/settings.ts:1416` |
| `input.confirmExit` | Input / Exit Confirmation | enum | Eligible · Upstream UI | `modes/settings.ts:1429` |
| `input.confirmClear` | Input / Clear Confirmation | enum | Eligible · Upstream UI | `modes/settings.ts:1444` |
| `input.confirmInterrupt` | Input / Confirm Stopping a Turn | toggle | Eligible · Upstream UI | `modes/settings.ts:1459` |
| `input.bareSlashCommands` | Input / Bare Slash Commands | toggle | Eligible · Upstream UI | `modes/settings.ts:1473` |
| `input.continueShortcuts` | Input / Continue Shortcuts | checklist | Eligible · Upstream UI | `modes/settings.ts:1489` |
| `treeFilterMode` | Input / Session Tree Filter | enum | Eligible · Upstream UI | `modes/settings.ts:1521` |
| `autocompleteMaxVisible` | Input / Autocomplete Items | number choices | Eligible | `modes/settings.ts:1534` |
| `spelling.typoDetection` | Input / Typo Detection (macOS) | toggle · macOS | Eligible | `modes/settings.ts:1555` |
| `spelling.autocomplete` | Input / Word Autocomplete | menu | Eligible | `modes/settings.ts:1568` |
| `composer.predictions` | Input / Composer Predictions | toggle | Eligible · Upstream UI | `modes/settings.ts:1600` |
| `composer.predictionAlternatives` | Input / Prediction Alternatives | toggle · composerPredictionsEnabled | Eligible · Upstream UI | `modes/settings.ts:1614` |
| `composer.predictionTimeoutMs` | Input / Prediction Timeout | number choices · composerPredictionsEnabled | Eligible · Upstream UI | `modes/settings.ts:1647` |
| `spelling.autocorrect` | Input / Autocorrect (macOS) | toggle · macOS | Eligible | `modes/settings.ts:1669` |
| `emojiAutocomplete` | Input / Emoji Autocomplete | toggle | Eligible | `modes/settings.ts:1682` |
| `paste.largeMenuThreshold` | Input / Large Paste Menu | number choices | Eligible | `modes/settings.ts:1694` |
| `paste.autoFileThreshold` | Input / Auto-file Large Pastes | number choices | Eligible · Upstream UI | `modes/settings.ts:1714` |
| `startup.quiet` | Startup & Updates / Quiet Startup | toggle | Eligible · Upstream UI | `modes/settings.ts:1734` |
| `startup.modelScopeNotice` | Startup & Updates / Model Scope Notice | toggle | Eligible · Upstream UI | `modes/settings.ts:1747` |
| `startup.showSplash` | Startup & Updates / Show Startup Splash | toggle | Eligible · Upstream UI | `modes/settings.ts:1760` |
| `startup.setupWizard` | Startup & Updates / Setup Wizard | toggle | Eligible · Upstream UI | `modes/settings.ts:1773` |
| `startup.checkUpdate` | Startup & Updates / Check for Updates | toggle | Eligible · Upstream UI | `modes/settings.ts:1785` |
| `update.channel` | Startup & Updates / Update Channel | menu | Eligible · Upstream UI | `modes/settings.ts:1797` |
| `update.auto` | Startup & Updates / Auto Update | toggle | Eligible · Upstream UI | `modes/settings.ts:1820` |
| `marketplace.autoUpdate` | Startup & Updates / Marketplace Auto-Update | menu | Eligible | `modes/settings.ts:1832` |
| `startup.changelogMode` | Startup & Updates / Startup Changelog | menu | Eligible · Upstream UI | `modes/settings.ts:1850` |
| `magicKeywords.enabled` | Magic Keywords / Magic Keywords | toggle | Eligible | `modes/settings.ts:1880` |
| `magicKeywords.ultrathink` | Magic Keywords / Ultrathink Keyword | toggle | Eligible | `modes/settings.ts:1896` |
| `magicKeywords.chillax` | Magic Keywords / Chillax Keyword | toggle | Eligible | `modes/settings.ts:1896` |
| `magicKeywords.orchestrate` | Magic Keywords / Orchestrate Keyword | toggle | Eligible | `modes/settings.ts:1896` |
| `magicKeywords.workflow` | Magic Keywords / Workflow Keyword | toggle | Eligible | `modes/settings.ts:1896` |
| `magicKeywords.jevify` | Magic Keywords / Jevify Keyword | toggle | Eligible | `modes/settings.ts:1896` |
| `completion.notify` | Notifications / Completion Notification | enum | Eligible · Upstream UI | `modes/settings.ts:1906` |
| `error.notify` | Notifications / Error Notification | enum | Eligible · Upstream UI | `modes/settings.ts:1919` |
| `ask.timeout` | Notifications / Ask Timeout | number choices | Eligible | `modes/settings.ts:1932` |
| `ask.notify` | Notifications / Ask Notification | enum | Eligible · Upstream UI | `modes/settings.ts:1962` |
| `pty.notify` | Notifications / Console Notification | enum | Eligible · Upstream UI | `modes/settings.ts:1975` |
| `recap.enabled` | Notifications / Idle Recap | toggle | Eligible | `modes/settings.ts:1988` |
| `recap.idleSeconds` | Notifications / Idle Recap Delay | number choices | Eligible | `modes/settings.ts:2000` |
| `session.worktreeScope` | Startup & Updates / Resume Worktree Scope | menu | Eligible | `session/settings.ts:46` |
| `power.sleepPrevention` | Power / Sleep Prevention | menu | Eligible | `session/settings.ts:65` |
| `features.unexpectedStopDetection` | Agent / Unexpected Stops | menu | Eligible | `session/settings.ts:1252` |
| `tools.approval` | Approvals / Tool Approval Policies | JSON map | Private | `tools/settings.ts:432` |
| `tools.approvalMode` | Approvals / Tool Approval | menu | Read-only — Shob Permissions is separate | `tools/settings.ts:451` |
| `tools.approvalKeys` | Approvals / Approval Keys | menu | Read-only | `tools/settings.ts:494` |
| `tools.restrictedFolders` | Approvals / Restricted Folders | JSON array · restrictedFoldersNotProject | Private | `tools/settings.ts:523` |
| `toolInterceptor.enabled` | Approvals / Tool Interceptor | toggle | Read-only | `tools/settings.ts:545` |
| `skills.registryUrl` | Skills / Skill Registry | text | Eligible | `extensibility/settings.ts:38` |
| `stt.enabled` | Speech / Speech-to-Text | toggle | Eligible — Also editable in Voice | `stt/settings.ts:9` |
| `stt.submitTrigger` | Speech / Speech-to-Text Submit Trigger | menu | Eligible | `stt/settings.ts:24` |
| `collab.relayUrl` | Collab / Relay URL | text | Eligible | `collab/settings.ts:9` |
| `collab.webUrl` | Collab / Web UI URL | text | Eligible | `collab/settings.ts:21` |
| `collab.displayName` | Collab / Display Name | text | Eligible | `collab/settings.ts:34` |
| `collab.autoStart` | Collab / Auto Start | menu | Eligible | `collab/settings.ts:46` |
| `share.serverUrl` | Collab / Share Server | text | Eligible | `commands/settings.ts:8` |
| `share.store` | Collab / Share Store | menu | Eligible | `commands/settings.ts:21` |
| `share.redactSecrets` | Collab / Share Secret Redaction | toggle | Read-only | `commands/settings.ts:46` |
| `stream.serverUrl` | Stream / Stream Server | text | Eligible | `stream/settings.ts:11` |

### Context (34)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `contextFiles.extra` | General / Extra Context Files | JSON array · contextFilesExtraNotProject | Eligible · project guard | `session/context-settings.ts:50` |
| `context.applyToolChangesImmediately` | General / Apply Tool Changes Immediately | toggle | Eligible | `session/context-settings.ts:77` |
| `contextPromotion.enabled` | General / Auto-Promote Context | toggle | Eligible | `session/context-settings.ts:91` |
| `extendedContext` | General / Extended Context | toggle | Eligible | `session/context-settings.ts:107` |
| `compaction.enabled` | Compaction / Auto-Compact | toggle | Eligible | `session/context-settings.ts:121` |
| `compaction.experimentalContextManagement` | Compaction / Notes-backed context windows (experimental) | toggle | Eligible | `session/context-settings.ts:133` |
| `compaction.midTurnEnabled` | Compaction / Mid-Turn Compaction | toggle | Eligible | `session/context-settings.ts:145` |
| `compaction.methodOrder` | Compaction / Compaction Method Order | ordered list | Eligible | `session/context-settings.ts:158` |
| `compaction.thresholdPercent` | Compaction / Compaction Threshold | number choices | Eligible | `session/context-settings.ts:173` |
| `compaction.thresholdTokens` | Compaction / Compaction Token Limit | number choices | Eligible | `session/context-settings.ts:200` |
| `compaction.handoffSaveToDisk` | Compaction / Save Handoff Docs | toggle | Eligible | `session/context-settings.ts:250` |
| `compaction.handoffTimeoutSeconds` | Compaction / Handoff Timeout | number choices | Eligible | `session/context-settings.ts:268` |
| `compaction.remoteStreamingV2Enabled` | Compaction / Remote Compaction V2 | toggle | Eligible | `session/context-settings.ts:287` |
| `compaction.asyncEnabled` | Compaction / Async Compaction | toggle | Eligible | `session/context-settings.ts:299` |
| `compaction.idleEnabled` | Compaction / Idle Compaction | toggle | Eligible | `session/context-settings.ts:351` |
| `compaction.idleMethodOrder` | Compaction / Idle Compaction Method Order | ordered list | Eligible | `session/context-settings.ts:364` |
| `compaction.idleThresholdTokens` | Compaction / Idle Compaction Threshold | number choices | Eligible | `session/context-settings.ts:379` |
| `compaction.idleTimeoutSeconds` | Compaction / Idle Compaction Delay | number choices | Eligible | `session/context-settings.ts:402` |
| `compaction.supersedeReads` | Compaction / Supersede Stale Reads | toggle | Eligible | `session/context-settings.ts:423` |
| `compaction.dropUseless` | Compaction / Elide Uneventful Results | toggle | Eligible | `session/context-settings.ts:435` |
| `compaction.spotlightTargetTokens` | Compaction / Spotlight Target Tokens | number choices · spotlightEnabled | Eligible | `session/context-settings.ts:448` |
| `snapcompact.systemPrompt` | Experimental / Snapcompact System Prompt | menu | Eligible | `session/context-settings.ts:503` |
| `snapcompact.toolResults` | Experimental / Snapcompact Tool Results | toggle | Eligible | `session/context-settings.ts:530` |
| `tools.textToolCalls` | Experimental / Run Tool Calls Written As Text | toggle | Eligible | `session/context-settings.ts:543` |
| `tools.format` | Experimental / Tool Calling Mode | menu | Eligible | `session/context-settings.ts:556` |
| `snapcompact.shape` | Experimental / Snapcompact Frame Layout | menu | Eligible | `session/context-settings.ts:603` |
| `branchSummary.enabled` | General / Branch Summaries | toggle | Eligible | `session/context-settings.ts:710` |
| `ttsr.enabled` | Rules (TTSR) / TTSR | toggle | Eligible | `export/ttsr-settings.ts:8` |
| `ttsr.judge` | Rules (TTSR) / Judged Rules | menu | Eligible | `export/ttsr-settings.ts:20` |
| `ttsr.contextMode` | Rules (TTSR) / TTSR Context Mode | enum | Eligible | `export/ttsr-settings.ts:43` |
| `ttsr.interruptMode` | Rules (TTSR) / TTSR Interrupt Mode | menu | Eligible | `export/ttsr-settings.ts:56` |
| `ttsr.repeatMode` | Rules (TTSR) / TTSR Repeat Mode | enum | Eligible | `export/ttsr-settings.ts:75` |
| `ttsr.repeatGap` | Rules (TTSR) / TTSR Repeat Gap | number choices | Eligible | `export/ttsr-settings.ts:88` |
| `ttsr.builtinRules` | Rules (TTSR) / Built-in Rules | toggle | Eligible | `export/ttsr-settings.ts:107` |

### Memory (34)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `memory.backend` | General / Memory Backend | menu | Eligible | `memory-backend/settings.ts:12` |
| `sharpshooter.model` | Sharpshooter / Sharpshooter Model | text | Eligible | `sharpshooter/settings.ts:7` |
| `autolearn.enabled` | Auto-Learn / Auto-Learn (experimental) | toggle | Eligible | `autolearn/settings.ts:10` |
| `autolearn.autoContinue` | Auto-Learn / Auto-run capture at stop | toggle · autolearnActive | Eligible | `autolearn/settings.ts:23` |
| `mnemopi.dbPath` | Mnemopi / Mnemopi DB Path | text · mnemopiActive | Eligible | `mnemopi/settings.ts:8` |
| `mnemopi.bank` | Mnemopi / Mnemopi Bank | text · mnemopiActive | Eligible | `mnemopi/settings.ts:22` |
| `mnemopi.scoping` | Mnemopi / Mnemopi Scoping | menu · mnemopiActive | Eligible | `mnemopi/settings.ts:35` |
| `mnemopi.embeddingVariant` | Mnemopi / Embedding variant | menu · mnemopiActive | Eligible | `mnemopi/settings.ts:67` |
| `mnemopi.autoRecall` | Mnemopi / Mnemopi Auto Recall | toggle · mnemopiActive | Eligible | `mnemopi/settings.ts:94` |
| `mnemopi.recallRelevance` | Mnemopi / Mnemopi Recall Relevance | menu · mnemopiActive | Eligible | `mnemopi/settings.ts:107` |
| `mnemopi.autoRetain` | Mnemopi / Mnemopi Auto Retain | toggle · mnemopiActive | Eligible | `mnemopi/settings.ts:136` |
| `mnemopi.polyphonicRecall` | Mnemopi / Mnemopi Polyphonic Recall | toggle · mnemopiActive | Eligible | `mnemopi/settings.ts:149` |
| `mnemopi.enhancedRecall` | Mnemopi / Mnemopi Enhanced Recall | toggle · mnemopiActive | Eligible | `mnemopi/settings.ts:163` |
| `mnemopi.proactiveLinking` | Mnemopi / Mnemopi Proactive Linking | toggle · mnemopiActive | Eligible | `mnemopi/settings.ts:177` |
| `mnemopi.noEmbeddings` | Mnemopi / Mnemopi Disable Embeddings | toggle · mnemopiActive | Eligible | `mnemopi/settings.ts:191` |
| `mnemopi.embeddingModel` | Mnemopi / Mnemopi Embedding Model | text · mnemopiActive | Eligible | `mnemopi/settings.ts:204` |
| `mnemopi.embeddingApiUrl` | Mnemopi / Mnemopi Embedding API URL | text · mnemopiActive | Eligible | `mnemopi/settings.ts:220` |
| `mnemopi.embeddingApiKey` | Mnemopi / Mnemopi Embedding API Key | text · mnemopiActive · credential | Private | `mnemopi/settings.ts:233` |
| `mnemopi.embeddingQueryPrefix` | Mnemopi / Mnemopi Embedding Query Prefix | text · mnemopiActive | Eligible | `mnemopi/settings.ts:247` |
| `mnemopi.embeddingInputType` | Mnemopi / Mnemopi Embedding Input Type | toggle · mnemopiActive | Eligible | `mnemopi/settings.ts:261` |
| `mnemopi.llmMode` | Mnemopi / Mnemopi LLM Mode | menu · mnemopiActive | Eligible | `mnemopi/settings.ts:285` |
| `mnemopi.llmBaseUrl` | Mnemopi / Mnemopi LLM Base URL | text · mnemopiActive | Eligible | `mnemopi/settings.ts:309` |
| `mnemopi.llmApiKey` | Mnemopi / Mnemopi LLM API Key | text · mnemopiActive · credential | Private | `mnemopi/settings.ts:322` |
| `mnemopi.llmModel` | Mnemopi / Mnemopi LLM Model | text · mnemopiActive | Eligible | `mnemopi/settings.ts:336` |
| `hindsight.apiUrl` | Hindsight / Hindsight API URL | text · hindsightActive | Eligible | `hindsight/settings.ts:17` |
| `hindsight.apiToken` | Hindsight / Hindsight API Token | text · hindsightActive · credential | Private | `hindsight/settings.ts:31` |
| `hindsight.bankId` | Hindsight / Hindsight Bank ID | text · hindsightActive | Eligible | `hindsight/settings.ts:46` |
| `hindsight.scoping` | Hindsight / Hindsight Scoping | menu · hindsightActive | Eligible | `hindsight/settings.ts:62` |
| `hindsight.globalScope` | Hindsight / Hindsight Global Scope | toggle · hindsightActive | Eligible | `hindsight/settings.ts:96` |
| `hindsight.autoRecall` | Hindsight / Hindsight Auto Recall | toggle · hindsightActive | Eligible | `hindsight/settings.ts:123` |
| `hindsight.autoRetain` | Hindsight / Hindsight Auto Retain | toggle · hindsightActive | Eligible | `hindsight/settings.ts:137` |
| `hindsight.retainMode` | Hindsight / Hindsight Retain Mode | menu · hindsightActive | Eligible | `hindsight/settings.ts:151` |
| `hindsight.mentalModelsEnabled` | Hindsight / Hindsight Mental Models | toggle · hindsightActive | Eligible | `hindsight/settings.ts:265` |
| `hindsight.mentalModelAutoSeed` | Hindsight / Hindsight Mental Model Auto-Seed | toggle · hindsightActive | Eligible | `hindsight/settings.ts:279` |

### Files (27)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `edit.mode` | Editing / Edit Mode | enum | Eligible | `edit/settings.ts:44` |
| `edit.magic.model` | Editing / Magic Edit Model | text | Eligible | `edit/settings.ts:61` |
| `edit.fuzzyMatch` | Editing / Fuzzy Match | toggle | Eligible | `edit/settings.ts:86` |
| `edit.fuzzyThreshold` | Editing / Fuzzy Match Threshold | number choices | Eligible | `edit/settings.ts:99` |
| `edit.streamingAbort` | Editing / Abort on Failed Preview | toggle | Eligible | `edit/settings.ts:124` |
| `edit.recoverInlineEdits` | Editing / Recover Inline Edit Payloads | toggle | Eligible | `edit/settings.ts:136` |
| `edit.blockAutoGenerated` | Editing / Block Auto-Generated Files | toggle | Eligible | `edit/settings.ts:149` |
| `edit.enforceSeenLines` | Editing / Enforce Seen-Line Guard | toggle | Eligible | `edit/settings.ts:161` |
| `edit.blackbox.enabled` | Editing / Record Parse Regressions | toggle | Eligible | `edit/settings.ts:173` |
| `edit.autoRepair.enabled` | Editing / Auto-Repair Parse Regressions | toggle | Eligible | `edit/settings.ts:185` |
| `readLineNumbers` | Reading / Line Numbers | toggle | Eligible | `tools/settings.ts:286` |
| `read.defaultLimit` | Reading / Default Read Limit | number choices | Eligible | `tools/settings.ts:298` |
| `read.renderMarkdown` | Reading / Markdown Previews | toggle | Eligible | `tools/settings.ts:317` |
| `read.summarize.enabled` | Read Summaries / Read Summaries | toggle | Eligible | `tools/settings.ts:329` |
| `read.summarize.prose` | Read Summaries / Prose Summaries | toggle | Eligible | `tools/settings.ts:341` |
| `read.toolResultPreview` | Reading / Inline Read Previews | toggle | Eligible | `tools/settings.ts:415` |
| `lsp.enabled` | LSP / LSP | toggle | Eligible | `lsp/settings.ts:8` |
| `lsp.lazy` | LSP / Lazy LSP Startup | toggle | Eligible | `lsp/settings.ts:21` |
| `lsp.shared` | LSP / Shared Language Servers | toggle | Eligible | `lsp/settings.ts:34` |
| `lsp.projectConfig` | LSP / Project LSP Config | toggle · lspProjectConfigNotProject | Read-only | `lsp/settings.ts:47` |
| `lsp.localBinaries` | LSP / Project-Local LSP Binaries | toggle · lspLocalBinariesNotProject | Read-only | `lsp/settings.ts:62` |
| `lsp.workspaceDiagnostics` | LSP / Workspace Diagnostics | toggle · lspWorkspaceDiagnosticsNotProject | Read-only | `lsp/settings.ts:76` |
| `lsp.formatOnWrite` | LSP / Format on Write | toggle | Eligible | `lsp/settings.ts:98` |
| `lsp.diagnosticsOnWrite` | LSP / Diagnostics on Write | toggle | Eligible | `lsp/settings.ts:110` |
| `lsp.diagnosticsOnEdit` | LSP / Diagnostics on Edit | toggle | Eligible | `lsp/settings.ts:122` |
| `lsp.diagnosticsDeduplicate` | LSP / Deduplicate Diagnostics | toggle | Eligible | `lsp/settings.ts:134` |
| `lsp.requestTimeout` | LSP / Request Timeout | number choices | Eligible | `lsp/settings.ts:146` |

### Shell (14)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `bash.enabled` | Bash / Bash | toggle | Eligible | `exec/settings.ts:119` |
| `bash.allowCompoundCommands` | Bash / Allow Compound Commands | toggle | Read-only | `exec/settings.ts:131` |
| `bash.gitGuard` | Bash / Git Guard | toggle | Read-only | `exec/settings.ts:144` |
| `bashInterceptor.enabled` | Bash / Bash Interceptor | toggle | Read-only | `exec/settings.ts:186` |
| `bash.direnv` | Bash / direnv Auto-Load | enum | Eligible | `exec/settings.ts:206` |
| `shellMinimizer.enabled` | Bash / Shell Minimizer | toggle | Eligible | `exec/settings.ts:234` |
| `shellMinimizer.sourceOutlineLevel` | Bash / Shell Minimizer Source Outline | enum | Eligible | `exec/settings.ts:270` |
| `eval.py` | Eval & Runtimes / Python Eval Backend | toggle | Eligible | `eval/settings.ts:10` |
| `eval.js` | Eval & Runtimes / JavaScript Eval Backend | toggle | Eligible | `eval/settings.ts:23` |
| `eval.autoProvision` | Eval & Runtimes / Eval Environment Provisioning | toggle | Eligible | `eval/settings.ts:36` |
| `eval.tools.enabled` | Eval & Runtimes / Eval-Defined Tools | toggle | Eligible | `eval/settings.ts:48` |
| `eval.workpool.freshAgents` | Eval & Runtimes / Fresh Workpool Agents | toggle | Eligible | `eval/settings.ts:61` |
| `python.kernelMode` | Eval & Runtimes / Python Kernel Mode | enum | Eligible | `eval/settings.ts:98` |
| `python.interpreter` | Eval & Runtimes / Python Interpreter | text | Eligible | `eval/settings.ts:111` |

### Tools (91)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `tools.artifactSpillThreshold` | Output Limits / Artifact Spill Threshold (KB) | number choices | Eligible | `tools/settings.ts:150` |
| `tools.artifactTailBytes` | Output Limits / Artifact Tail Size (KB) | number choices | Eligible | `tools/settings.ts:176` |
| `tools.artifactHeadBytes` | Output Limits / Artifact Head Size (KB) | number choices | Eligible | `tools/settings.ts:198` |
| `tools.outputMaxColumns` | Output Limits / Output Column Cap | number choices | Eligible | `tools/settings.ts:222` |
| `tools.artifactTailLines` | Output Limits / Artifact Tail Lines | number choices | Eligible | `tools/settings.ts:244` |
| `tools.artifactMaxBytes` | Output Limits / Artifact File Cap (MB) | number choices | Eligible | `tools/settings.ts:265` |
| `todo.enabled` | Available Tools / Todos | toggle | Eligible | `tools/settings.ts:578` |
| `todo.reminders` | Todos / Todo Reminders | toggle | Eligible | `tools/settings.ts:590` |
| `todo.remindersMax` | Todos / Todo Reminder Limit | number choices | Eligible | `tools/settings.ts:602` |
| `todo.midRunNudges` | Todos / Mid-Run Todo Nudges | menu | Eligible | `tools/settings.ts:620` |
| `todo.eager` | Todos / Create Todos Automatically | menu | Eligible | `tools/settings.ts:648` |
| `todo.backend` | Todos / Todo Backend | live menu | Eligible | `tools/settings.ts:673` |
| `tasks.todoClearDelay` | Todos / Todo Auto-Clear Delay | number choices | Eligible | `tools/settings.ts:686` |
| `glob.enabled` | Available Tools / Glob | toggle | Eligible | `tools/settings.ts:708` |
| `grep.enabled` | Available Tools / Grep | toggle | Eligible | `tools/settings.ts:720` |
| `grep.contextBefore` | Grep & Browser / Grep Context Before | number choices | Eligible | `tools/settings.ts:732` |
| `grep.contextAfter` | Grep & Browser / Grep Context After | number choices | Eligible | `tools/settings.ts:751` |
| `astGrep.enabled` | Available Tools / AST Grep | toggle | Eligible | `tools/settings.ts:771` |
| `astEdit.enabled` | Available Tools / AST Edit | toggle | Eligible | `tools/settings.ts:783` |
| `find.verifyModel` | Find / Find Verification Model | text | Eligible | `tools/settings.ts:795` |
| `find.enabled` | Available Tools / Find (semantic grep) | menu | Eligible | `tools/settings.ts:808` |
| `act.enabled` | Available Tools / Act (judge-picked clicks) | menu | Eligible | `tools/settings.ts:831` |
| `find.timeoutMs` | Find / Find Timeout | number choices | Eligible | `tools/settings.ts:880` |
| `debug.enabled` | Available Tools / Debug | toggle | Eligible | `tools/settings.ts:911` |
| `launch.enabled` | Available Tools / Services | toggle | Eligible | `tools/settings.ts:923` |
| `speechgen.enabled` | Available Tools / Speech Generation | toggle | Eligible | `tools/settings.ts:954` |
| `generate_image.enabled` | Available Tools / Generate Image | toggle | Eligible | `tools/settings.ts:966` |
| `computer.enabled` | Available Tools / Computer | toggle | Eligible | `tools/settings.ts:979` |
| `ratchet.enabled` | Available Tools / Ratchet | toggle | Eligible | `tools/settings.ts:991` |
| `archive.enabled` | Available Tools / Archive | toggle | Eligible | `tools/settings.ts:1003` |
| `commit.enabled` | Available Tools / Selective commit | toggle | Eligible | `tools/settings.ts:1016` |
| `computer.display` | Computer / Computer Display | text | Eligible | `tools/settings.ts:1029` |
| `computer.agentCursor` | Computer / Computer Agent Cursor | toggle | Eligible | `tools/settings.ts:1065` |
| `computer.takeover` | Computer / Computer Takeover | menu | Read-only | `tools/settings.ts:1078` |
| `images.questionTimeoutMs` | Execution / Image Question Timeout | number choices | Eligible | `tools/settings.ts:1118` |
| `images.questionRouting` | Execution / Image Question Routing | menu | Eligible | `tools/settings.ts:1138` |
| `checkpoint.enabled` | Available Tools / Checkpoint/Rewind | toggle | Eligible | `tools/settings.ts:1164` |
| `fetch.enabled` | Available Tools / Read URLs | toggle | Eligible | `tools/settings.ts:1177` |
| `vault.enabled` | Available Tools / Obsidian Vault | toggle | Eligible | `tools/settings.ts:1189` |
| `github.enabled` | Available Tools / GitHub CLI | toggle | Eligible | `tools/settings.ts:1202` |
| `gitlab.enabled` | Available Tools / GitLab CLI | toggle | Eligible | `tools/settings.ts:1215` |
| `github.cache.enabled` | GitHub / GitHub View Cache | toggle | Eligible | `tools/settings.ts:1228` |
| `web_search.enabled` | Available Tools / Web Search | toggle | Eligible | `tools/settings.ts:1265` |
| `security.enabled` | Available Tools / Security | toggle | Read-only | `tools/settings.ts:1277` |
| `ask.enabled` | Available Tools / Ask | toggle | Eligible | `tools/settings.ts:1290` |
| `tools.intentTracing` | Execution / Intent Tracing | toggle | Eligible | `tools/settings.ts:1303` |
| `tools.abortOnFabricatedResult` | Execution / Abort On Fabricated Tool Result | toggle | Eligible | `tools/settings.ts:1317` |
| `tools.maxTimeout` | Execution / Max Tool Timeout | number choices | Eligible | `tools/settings.ts:1330` |
| `async.printWake` | Execution / Wake Print Mode on Job Results | toggle | Eligible | `tools/settings.ts:1361` |
| `async.widgets` | Execution / Live Job Widgets | toggle | Eligible | `tools/settings.ts:1374` |
| `wait.idleTimeout` | Execution / Wait Idle Timeout | menu | Eligible | `tools/settings.ts:1408` |
| `tools.commands` | Discovery & MCP / Tool Commands | toggle | Eligible | `tools/settings.ts:1439` |
| `tools.commandDocs` | Discovery & MCP / Tool Command Prompt Docs | menu | Eligible | `tools/settings.ts:1452` |
| `tools.commandNotices` | Discovery & MCP / Tool Command Mount Notices | toggle | Eligible | `tools/settings.ts:1488` |
| `dev.autoqa` | Developer / Auto QA | toggle | Eligible | `tools/settings.ts:1501` |
| `dev.autoqaPush.endpoint` | Developer / Auto QA Push Endpoint | text | Eligible | `tools/settings.ts:1515` |
| `ssh.multiplexing` | Execution / SSH Multiplexing | toggle | Eligible | `ssh/settings.ts:7` |
| `extensionHandlers.modeControl` | Extensions / Extension Mode Control | toggle | Eligible | `extensibility/settings.ts:165` |
| `extensionRenderers.assistantText` | Extensions / Extension Reply Renderers | toggle | Eligible | `extensibility/settings.ts:178` |
| `extensionRenderers.transcriptPresenters` | Extensions / Extension Transcript Presenters | toggle | Eligible | `extensibility/settings.ts:191` |
| `browser.enabled` | Available Tools / Browser | toggle | Eligible | `tools/browser/settings.ts:7` |
| `browser.cdpUrl` | Grep & Browser / Browser CDP URL | text | Eligible | `tools/browser/settings.ts:19` |
| `browser.relay` | Grep & Browser / Browser Relay | toggle | Eligible | `tools/browser/settings.ts:32` |
| `browser.relayUrl` | Grep & Browser / Browser Relay URL | text | Eligible | `tools/browser/settings.ts:45` |
| `browser.relayBrowser` | Grep & Browser / Browser Relay Browser | menu | Eligible | `tools/browser/settings.ts:75` |
| `browser.headless` | Grep & Browser / Headless Browser | toggle | Eligible | `tools/browser/settings.ts:99` |
| `browser.cmux` | Grep & Browser / cmux Browser | toggle | Eligible | `tools/browser/settings.ts:112` |
| `browser.tern` | Grep & Browser / Tern Browser | toggle | Eligible | `tools/browser/settings.ts:125` |
| `browser.webkit` | Grep & Browser / WebKit Browser | toggle | Eligible | `tools/browser/settings.ts:138` |
| `browser.webkitPath` | Grep & Browser / Browser WebKit Path | text | Eligible | `tools/browser/settings.ts:151` |
| `browser.freezeOnTurnEnd` | Grep & Browser / Freeze Browser Tabs On Turn End | toggle | Eligible | `tools/browser/settings.ts:164` |
| `browser.idleCloseSec` | Grep & Browser / Browser Idle Close Timeout | number choices | Eligible | `tools/browser/settings.ts:177` |
| `browser.screenshotDir` | Grep & Browser / Screenshot Directory | text | Eligible | `tools/browser/settings.ts:196` |
| `disassembler.backend` | Available Tools / Disassembler | menu | Eligible | `disasm/settings.ts:4` |
| `disassembler.maxOpen` | Disassembler / Max Open Databases | number choices | Eligible | `disasm/settings.ts:44` |
| `disassembler.idleCloseSec` | Disassembler / Idle Close Timeout | number choices | Eligible | `disasm/settings.ts:64` |
| `ida.python` | IDA Pro / IDA Python | text | Eligible | `ida/settings.ts:8` |
| `ida.installDir` | IDA Pro / IDA Install Dir | text | Eligible | `ida/settings.ts:21` |
| `ghidra.installDir` | Ghidra / Ghidra Install Dir | text | Eligible | `ghidra/settings.ts:4` |
| `ghidra.python` | Ghidra / Ghidra Python | text | Eligible | `ghidra/settings.ts:18` |
| `binja.installDir` | Binary Ninja / Binary Ninja Install Dir | text | Eligible | `binja/settings.ts:8` |
| `binja.python` | Binary Ninja / Binary Ninja Python | text | Eligible | `binja/settings.ts:22` |
| `mcp.enableProjectConfig` | Discovery & MCP / MCP Project Config | toggle | Read-only | `mcp/settings.ts:8` |
| `mcp.shared` | Discovery & MCP / Shared MCP Servers | toggle | Eligible | `mcp/settings.ts:55` |
| `mcp.evalNamespaces` | Discovery & MCP / MCP Eval Namespaces | toggle | Eligible | `mcp/settings.ts:80` |
| `mcp.builtinTransforms` | Discovery & MCP / MCP Built-in Transforms | toggle | Eligible | `mcp/settings.ts:106` |
| `mcp.renderMarkdownResults` | Discovery & MCP / MCP Markdown Results | toggle | Eligible | `mcp/settings.ts:119` |
| `mcp.notifications` | Discovery & MCP / MCP Update Injection | toggle | Eligible | `mcp/settings.ts:131` |
| `spotlight.experiment.enabled` | Developer / Spotlight Experiment | toggle | Eligible | `spotlight/settings.ts:13` |
| `spotlight.model` | Developer / Spotlight Model | menu · spotlightEnabled | Eligible | `spotlight/settings.ts:92` |
| `dev.perfSampling` | Developer / Background CPU Sampling | toggle | Eligible | `perf/settings.ts:8` |

### Tasks (45)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `task.isolation.enabled` | Isolation / Allow Isolated Subagents | toggle | Eligible | `task/settings.ts:31` |
| `isolation.backend` | Isolation / Isolation Backend | menu | Eligible | `task/settings.ts:44` |
| `worktree.clone` | Isolation / Clone Checkout into Worktrees | toggle | Eligible | `task/settings.ts:86` |
| `worktree.cleanSource` | Isolation / Clean Source Checkout on /wt | toggle | Eligible | `task/settings.ts:100` |
| `worktree.onStart` | Isolation / Worktree on Start | menu | Eligible | `task/settings.ts:114` |
| `worktree.onExit` | Isolation / Worktree on Exit | menu | Eligible | `task/settings.ts:133` |
| `task.isolation.apply` | Isolation / Apply Isolated Changes | toggle | Eligible | `task/settings.ts:163` |
| `ovnfs.path` | Isolation / ovnfs Binary | text | Eligible | `task/settings.ts:177` |
| `task.isolation.merge` | Isolation / Isolation Merge Strategy | menu | Eligible | `task/settings.ts:204` |
| `task.isolation.commits` | Isolation / Isolation Commit Style | menu | Eligible | `task/settings.ts:222` |
| `worktree.base` | Isolation / Worktree Base Directory | text | Eligible | `task/settings.ts:240` |
| `task.eager` | Subagents / Prefer Task Delegation | menu | Eligible | `task/settings.ts:261` |
| `task.autoParallel` | Subagents / Auto Parallel | menu | Eligible | `task/settings.ts:284` |
| `task.batch` | Subagents / Batch Task Calls | toggle | Eligible | `task/settings.ts:312` |
| `task.steps` | Subagents / Sequential Task Steps | toggle | Eligible | `task/settings.ts:326` |
| `task.structured` | Subagents / Structured Task Results | toggle | Eligible | `task/settings.ts:340` |
| `task.speculativeLaunch` | Subagents / Speculative Task Launch | toggle | Eligible | `task/settings.ts:353` |
| `task.enableEffort` | Subagents / Per-Task Effort | toggle | Eligible | `task/settings.ts:366` |
| `task.perCallModel` | Subagents / Per-Call Model | menu | Read-only | `task/settings.ts:379` |
| `task.perCallModelAllow` | Subagents / Per-Call Model Allowlist | JSON array · perCallModelAllowNotProject | Private | `task/settings.ts:429` |
| `task.maxConcurrency` | Subagents / Max Concurrent Tasks | number choices | Eligible | `task/settings.ts:446` |
| `task.workerThreads` | Subagents / Subagent Worker Threads | number choices | Eligible | `task/settings.ts:480` |
| `task.enableLsp` | Subagents / LSP Edit Checks in Subagents | toggle | Eligible | `task/settings.ts:502` |
| `task.crossInstance` | Subagents / Cross-Instance Agent Messaging | toggle | Read-only | `task/settings.ts:516` |
| `task.peerMessaging` | Subagents / Subagent Messaging | toggle | Read-only | `task/settings.ts:529` |
| `task.maxRecursionDepth` | Subagents / Max Task Recursion | number choices | Eligible | `task/settings.ts:542` |
| `task.maxRuntimeMs` | Subagents / Max Subagent Runtime | number choices | Eligible | `task/settings.ts:563` |
| `task.pendingJobs` | Subagents / Subagent Pending Jobs | menu | Eligible | `task/settings.ts:587` |
| `task.completionProbe` | Subagents / Subagent Completion Probe | toggle | Eligible | `task/settings.ts:614` |
| `task.softRequestBudget` | Subagents / Soft Subagent Request Budget | number choices | Eligible | `task/settings.ts:653` |
| `task.softRequestBudgetNotice` | Subagents / Soft Request Budget Notice | toggle | Eligible | `task/settings.ts:700` |
| `task.maxEffort` | Subagents / Maximum Per-Spawn Effort | menu | Eligible | `task/settings.ts:713` |
| `task.prewalk` | Subagents / Generic Task Prewalk | toggle | Eligible | `task/settings.ts:850` |
| `plan.enabled` | Modes / Plan Mode | toggle | Eligible | `plan-mode/settings.ts:12` |
| `plan.defaultOnStartup` | Modes / Start in Plan Mode | toggle · planModeEnabled | Eligible | `plan-mode/settings.ts:24` |
| `plan.autosave` | Modes / Autosave Plans | toggle · planModeEnabled | Eligible | `plan-mode/settings.ts:37` |
| `plan.autosaveDir` | Modes / Autosave Directory | text · planAutosaveEnabled | Eligible | `plan-mode/settings.ts:50` |
| `goal.enabled` | Modes / Goal Mode | toggle | Eligible | `goals/settings.ts:3` |
| `goal.statusInFooter` | Modes / Goal Status in Footer | toggle | Eligible | `goals/settings.ts:15` |
| `title.generator` | Modes / Title Generator | menu | Eligible · Upstream UI — Desktop owns automatic titles | `utils/title-settings.ts:35` |
| `title.refreshOnReplan` | Modes / Refresh Title on Replan | toggle | Eligible · Upstream UI — Desktop owns automatic titles | `utils/title-settings.ts:57` |
| `title.refreshAfterPrompts` | Modes / Refresh Title After Prompts | number choices | Eligible · Upstream UI — Desktop owns automatic titles | `utils/title-settings.ts:69` |
| `skills.enableSkillCommands` | Commands & Skills / Skill Commands | toggle | Eligible | `extensibility/settings.ts:54` |
| `commands.enableClaudeProject` | Commands & Skills / Claude Project Commands | toggle | Eligible | `extensibility/settings.ts:128` |
| `commands.enableOpencodeProject` | Commands & Skills / OpenCode Project Commands | toggle | Eligible | `extensibility/settings.ts:140` |

### Providers (58)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `providers.maxInFlightRequests` | Services / Max In-Flight Requests | limits | Eligible | `session/settings.ts:243` |
| `providers.anthropic.dumpRefusals` | Privacy / Save Refused Requests | toggle | Eligible | `session/settings.ts:1083` |
| `providers.webSearchTimeoutSeconds` | Services / Web Search Timeout | number choices | Eligible | `session/settings.ts:1136` |
| `providers.openaiExternalWebAccess` | Services / OpenAI Live Web Search | toggle | Eligible | `session/settings.ts:1160` |
| `providers.fireworksTier` | Fireworks / Fireworks Tier | menu | Eligible | `session/settings.ts:1173` |
| `providers.tinyModelDevice` | Tiny Model / Tiny Model Device | menu | Eligible | `session/settings.ts:1195` |
| `providers.tinyModelDtype` | Tiny Model / Tiny Model Precision | menu | Eligible | `session/settings.ts:1214` |
| `providers.kimiApiFormat` | Protocol / Kimi API Format | menu | Eligible | `session/settings.ts:1279` |
| `providers.openaiWebsockets` | Protocol / OpenAI Codex WebSockets | menu | Eligible | `session/settings.ts:1297` |
| `providers.openaiResponsesWebsockets` | Protocol / OpenAI Responses WebSockets | toggle | Eligible | `session/settings.ts:1315` |
| `providers.deltaTunnel` | Protocol / Delta Tunnel | toggle | Eligible | `session/settings.ts:1331` |
| `providers.openaiLiveSteering` | Protocol / OpenAI Live Steering | toggle | Eligible | `session/settings.ts:1344` |
| `providers.geminiStreamToolArguments` | Protocol / Gemini Streamed Tool Arguments | toggle | Eligible | `session/settings.ts:1357` |
| `providers.muse-code.storeResponses` | Protocol / Muse Code Stored Responses | toggle | Eligible | `session/settings.ts:1370` |
| `providers.openai-codex.daybreak` | Protocol / Codex Daybreak Blue | toggle | Eligible | `session/settings.ts:1395` |
| `providers.cacheRetention` | Protocol / Prompt Cache Retention | menu | Eligible | `session/settings.ts:1411` |
| `providers.cacheWarming` | Protocol / Cache Warming | menu | Eligible | `session/settings.ts:1445` |
| `providers.cacheWarmingStrategy` | Protocol / Cache Warming Strategy | menu | Eligible | `session/settings.ts:1473` |
| `providers.cacheWarmingCompactPercent` | Protocol / Cache Bridge Compaction Percent | number choices | Eligible | `session/settings.ts:1501` |
| `providers.cacheWarmingCompactTokens` | Protocol / Cache Bridge Compaction Tokens | number choices | Eligible | `session/settings.ts:1521` |
| `providers.streamFirstEventTimeoutSeconds` | Timeouts / Stream First Event Timeout | number choices | Eligible | `session/settings.ts:1541` |
| `providers.streamIdleTimeoutSeconds` | Timeouts / Stream Idle Timeout | number choices | Eligible | `session/settings.ts:1561` |
| `providers.openrouterVariant` | Protocol / OpenRouter Routing | menu | Eligible | `session/settings.ts:1581` |
| `providers.fetch` | Services / Fetch Provider | menu | Eligible | `session/settings.ts:1606` |
| `providers.webSearchProviderChoice` | Services / Model Picks Search Engine | toggle | Eligible | `session/settings.ts:1635` |
| `providers.webKeyless` | Services / Keyless Web Services | toggle | Eligible | `session/settings.ts:1653` |
| `codexResets.autoRedeem5h` | Services / Codex Auto-Redeem Saved Resets (5h) | menu | Eligible | `session/settings.ts:1690` |
| `codexResets.autoRedeemWeekly` | Services / Codex Auto-Redeem Saved Resets (Weekly) | menu | Eligible | `session/settings.ts:1696` |
| `codexResets.expirySalvage` | Services / Codex Reset Expiry Salvage | toggle | Eligible | `session/settings.ts:1741` |
| `claudeResets.autoRedeem5h` | Services / Claude Auto-Redeem Saved Resets (5h) | menu | Eligible | `session/settings.ts:1768` |
| `claudeResets.autoRedeemWeekly` | Services / Claude Auto-Redeem Saved Resets (Weekly) | menu | Eligible | `session/settings.ts:1774` |
| `claudeResets.autoRedeemFable` | Services / Claude Auto-Redeem Fable Resets | menu | Eligible | `session/settings.ts:1780` |
| `auth.unpausedProviders` | Services / Unpaused Providers | checklist · unpausedProvidersNotProject | Read-only | `config/model-settings.ts:106` |
| `usage.refreshInterval` | Services / Usage Refresh | menu | Eligible | `config/model-settings.ts:126` |
| `exa.enabled` | Services / Exa | toggle | Eligible | `web/settings.ts:8` |
| `exa.searchMode` | Services / Exa Search Mode | menu | Eligible | `web/settings.ts:20` |
| `searxng.endpoint` | Services / SearXNG Endpoint | text | Eligible | `web/settings.ts:58` |
| `secrets.enabled` | Privacy / Hide Secrets | enum | Read-only | `secrets/settings.ts:23` |
| `tts.localVoice` | Services / Local TTS Voice | menu | Eligible | `tts/settings.ts:14` |
| `tts.localSpeed` | Services / Local TTS Speed | number choices | Eligible | `tts/settings.ts:28` |
| `speech.enabled` | Services / Speech Vocalization | toggle | Eligible | `tts/settings.ts:41` |
| `speech.cloud` | Services / Cloud Speech Vocalization | toggle | Eligible | `tts/settings.ts:53` |
| `speech.mode` | Services / Speech Vocalization Mode | menu | Eligible | `tts/settings.ts:66` |
| `speech.enhanced` | Services / Enhanced Speech Rewriting | toggle | Eligible | `tts/settings.ts:85` |
| `speech.voice` | Services / Speech Vocalization Voice | menu | Eligible | `tts/settings.ts:98` |
| `speech.speed` | Services / Speech Vocalization Speed | number choices | Eligible | `tts/settings.ts:112` |
| `live.provider` | Services / Live Provider | menu | Eligible | `live/settings.ts:13` |
| `live.voice` | Services / Live Voice | menu | Eligible | `live/settings.ts:39` |
| `live.inputDevice` | Services / Live Microphone | live menu | Eligible — Voice offers a device picker for a recording | `live/settings.ts:53` |
| `live.outputDevice` | Services / Live Speaker | live menu | Eligible — Voice offers a device picker for a call | `live/settings.ts:66` |
| `live.echoCancellation` | Services / Live Echo Cancellation | toggle | Eligible | `live/settings.ts:79` |
| `live.noiseSuppression` | Services / Live Noise Suppression | toggle | Eligible | `live/settings.ts:91` |
| `live.autoGain` | Services / Live Auto Gain | toggle | Eligible | `live/settings.ts:103` |
| `live.endpoint` | Services / Live Endpoint | text | Eligible | `live/settings.ts:128` |
| `live.apiKey` | Services / Live Endpoint API Key | text · credential | Private | `live/settings.ts:142` |
| `live.sleepPrevention` | Services / Live Sleep Prevention | menu | Eligible | `live/settings.ts:155` |
| `live.idleStopMinutes` | Services / Live Idle Stop | number choices | Eligible | `live/settings.ts:178` |
| `telemetry.otlpExportEnabled` | Privacy / OTLP Telemetry Export | toggle | Eligible — Bundled default off; listed under Advanced | `telemetry-settings.ts:8` |

### Metadata without an editor (39)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `tui.wheelLines` | Display / Fullscreen Wheel Lines | number | Eligible · Upstream UI | `modes/settings.ts:540` |
| `prewalk.escalateTimeoutMs` | Prewalk / Escalate judge timeout | number | Eligible | `session/settings.ts:190` |
| `model.toolCallLoopGuard.threshold` | Thinking / Tool-Call Loop Threshold | number | Eligible | `session/settings.ts:423` |
| `model.toolCallLoopGuard.exemptTools` | Thinking / Tool-Call Loop Exempt Tools | array | Eligible | `session/settings.ts:435` |
| `retry.maxDelayMs` | Retry & Fallback / Max Retry Delay | number | Eligible | `session/settings.ts:874` |
| `providers.ollama-cloud.maxConcurrency` | Services / Ollama Cloud Max Concurrency | number | Eligible | `session/settings.ts:1124` |
| `codexResets.minBlockedMinutes` | Services / Codex Auto-Redeem Min Block | number | Eligible | `session/settings.ts:1702` |
| `codexResets.keepCredits` | Services / Codex Auto-Redeem Reserve | number | Eligible | `session/settings.ts:1715` |
| `codexResets.salvageHorizonHours` | Services / Codex Reset Salvage Horizon | number | Eligible | `session/settings.ts:1728` |
| `claudeResets.minBlockedMinutes` | Services / Claude Auto-Redeem Min Block | number | Eligible | `session/settings.ts:1786` |
| `claudeResets.keepCredits` | Services / Claude Auto-Redeem Reserve | number | Eligible | `session/settings.ts:1799` |
| `claudeResets.salvageHorizonHours` | Services / Claude Reset Salvage Horizon | number | Eligible | `session/settings.ts:1812` |
| `workspace.additionalDirectories` | General / Additional Workspace Dirs | array | Private | `session/context-settings.ts:16` |
| `ttsr.disabledRules` | Rules (TTSR) / Disabled Rules | array | Eligible | `export/ttsr-settings.ts:119` |
| `read.summarize.minBodyLines` | Read Summaries / Read Summary Body Lines | number | Eligible | `tools/settings.ts:353` |
| `read.summarize.minCommentLines` | Read Summaries / Read Summary Comment Lines | number | Eligible | `tools/settings.ts:365` |
| `read.summarize.minTotalLines` | Read Summaries / Read Summary Minimum File Length | number | Eligible | `tools/settings.ts:377` |
| `read.summarize.unfoldUntil` | Read Summaries / Read Summary Unfold Target | number | Eligible | `tools/settings.ts:389` |
| `read.summarize.unfoldLimit` | Read Summaries / Read Summary Unfold Ceiling | number | Eligible | `tools/settings.ts:402` |
| `computer.maxWidth` | Computer / Computer Screenshot Width | number | Eligible | `tools/settings.ts:1041` |
| `computer.maxHeight` | Computer / Computer Screenshot Height | number | Eligible | `tools/settings.ts:1053` |
| `github.cache.softTtlSec` | GitHub / GitHub Cache Soft TTL | number | Eligible | `tools/settings.ts:1240` |
| `github.cache.hardTtlSec` | GitHub / GitHub Cache Hard TTL | number | Eligible | `tools/settings.ts:1253` |
| `tools.commandInline` | Discovery & MCP / Tool Command Inline Help | array | Eligible | `tools/settings.ts:1475` |
| `bash.patterns` | Bash / Bash Approval Patterns | array | Private | `exec/settings.ts:157` |
| `bash.allowedEnvVars` | Bash / Bash Allowed Environment Variables | array | Private | `exec/settings.ts:172` |
| `bash.direnvLoadTimeoutMs` | Bash / direnv Load Timeout (ms) | number | Eligible | `exec/settings.ts:220` |
| `task.agentIdleTtlMs` | Subagents / Agent Idle TTL | number | Eligible | `task/settings.ts:627` |
| `task.maxIdleAgents` | Subagents / Max Idle Agents | number | Eligible | `task/settings.ts:640` |
| `goal.continuationModes` | Modes / Goal Continuation Modes | array | Eligible | `goals/settings.ts:29` |
| `extensionHandlers.toolCallTimeoutMs` | Extensions / Tool Call Handler Timeout (ms) | number | Eligible | `extensibility/settings.ts:152` |
| `exa.searchDelayMs` | Services / Exa Search Delay | number | Eligible | `web/settings.ts:45` |
| `mcp.startupTimeoutMs` | Discovery & MCP / MCP Startup Window | number | Eligible | `mcp/settings.ts:43` |
| `mcp.idleStopMinutes` | Discovery & MCP / MCP Idle Stop | number | Eligible | `mcp/settings.ts:68` |
| `mcp.namespaceThreshold` | Discovery & MCP / MCP Namespace Threshold | number | Eligible | `mcp/settings.ts:93` |
| `mcp.notificationDebounceMs` | Discovery & MCP / MCP Notification Debounce | number | Eligible | `mcp/settings.ts:143` |
| `images.urls.ttlHours` | Vision / Image URL Lifetime (hours) | number | Eligible | `blob-broker/settings.ts:90` |
| `images.urls.sshRemotePort` | Vision / Image URL SSH Remote Port | number | Eligible | `blob-broker/settings.ts:127` |
| `stream.redactPatterns` | Stream / Extra Redaction Patterns | array | Private | `stream/settings.ts:24` |

### No panel metadata (173)

| Upstream key | Section / label | Upstream control / flags | Desktop registry | Pinned declaration |
|---|---|---|---|---|
| `setupVersion` | — | number | Eligible · Upstream UI | `modes/settings.ts:34` |
| `statusLine.leftSegments` | — | array | Eligible · Upstream UI | `modes/settings.ts:364` |
| `statusLine.rightSegments` | — | array | Eligible · Upstream UI | `modes/settings.ts:371` |
| `statusLine.segmentOptions` | — | record | Eligible · Upstream UI | `modes/settings.ts:378` |
| `tui.maxInlineImageColumns` | — | number | Not bundled · Upstream UI | `modes/settings.ts:443` |
| `tui.maxInlineImageRows` | — | number | Not bundled · Upstream UI | `modes/settings.ts:451` |
| `tui.maxInlineImages` | — | number | Eligible · Upstream UI | `modes/settings.ts:460` |
| `systemPromptTemplates` | — | record | Eligible | `session/settings.ts:520` |
| `retry.enabled` | — | boolean | Eligible | `session/settings.ts:851` |
| `retry.baseDelayMs` | — | number | Eligible | `session/settings.ts:872` |
| `providers.anthropic.slowMode` | — | enum | Eligible | `session/settings.ts:1116` |
| `providers.antigravity-cli.conversationSweep` | — | boolean | Eligible | `session/settings.ts:1388` |
| `thinkingBudgets.minimal` | — | number | Eligible | `session/settings.ts:1860` |
| `thinkingBudgets.low` | — | number | Eligible | `session/settings.ts:1862` |
| `thinkingBudgets.medium` | — | number | Eligible | `session/settings.ts:1864` |
| `thinkingBudgets.high` | — | number | Eligible | `session/settings.ts:1866` |
| `thinkingBudgets.xhigh` | — | number | Eligible | `session/settings.ts:1868` |
| `thinkingBudgets.max` | — | number | Eligible | `session/settings.ts:1870` |
| `session.warnCost` | — | number | Eligible | `session/settings.ts:1891` |
| `session.maxCost` | — | number | Eligible | `session/settings.ts:1899` |
| `auth.broker.url` | — | string | Private | `config/model-settings.ts:61` |
| `auth.broker.token` | — | string · credential | Private | `config/model-settings.ts:68` |
| `auth.encrypt` | — | boolean | Read-only | `config/model-settings.ts:83` |
| `auth.accountPolicies` | — | array | Private | `config/model-settings.ts:90` |
| `enabledModels` | — | array | Eligible | `config/model-settings.ts:153` |
| `disabledProviders` | — | array | Eligible | `config/model-settings.ts:160` |
| `modelRoles` | — | record | Private — Not the Shob workspace model picker | `config/model-settings.ts:192` |
| `judgment.attemptTimeoutMs` | — | number | Eligible | `config/model-settings.ts:195` |
| `modelPresets` | — | record | Private | `config/model-settings.ts:208` |
| `modelPreset` | — | string | Read-only | `config/model-settings.ts:215` |
| `modelTags` | — | record | Eligible | `config/model-settings.ts:217` |
| `modelProviderOrder` | — | array | Eligible | `config/model-settings.ts:219` |
| `cycleOrder` | — | array | Eligible | `config/model-settings.ts:221` |
| `compaction.modelThresholds` | — | record | Eligible | `session/context-settings.ts:232` |
| `compaction.modelThresholdsEnabled` | — | boolean | Eligible | `session/context-settings.ts:244` |
| `compaction.reserveTokens` | — | number | Eligible | `session/context-settings.ts:316` |
| `compaction.summaryMaxTokens` | — | number | Eligible | `session/context-settings.ts:324` |
| `compaction.keepRecentTokens` | — | number | Eligible | `session/context-settings.ts:330` |
| `compaction.autoContinue` | — | boolean | Eligible | `session/context-settings.ts:336` |
| `compaction.remoteEndpoint` | — | string | Eligible | `session/context-settings.ts:338` |
| `compaction.v2RetainedMessageBudget` | — | number | Eligible | `session/context-settings.ts:344` |
| `branchSummary.reserveTokens` | — | number | Eligible | `session/context-settings.ts:722` |
| `memories.enabled` | — | boolean | Eligible | `memories/settings.ts:10` |
| `memories.maxRolloutsPerStartup` | — | number | Eligible | `memories/settings.ts:17` |
| `memories.maxRolloutAgeDays` | — | number | Eligible | `memories/settings.ts:23` |
| `memories.minRolloutIdleHours` | — | number | Eligible | `memories/settings.ts:25` |
| `memories.threadScanLimit` | — | number | Eligible | `memories/settings.ts:31` |
| `memories.maxRawMemoriesForGlobal` | — | number | Eligible | `memories/settings.ts:33` |
| `memories.stage1Concurrency` | — | number | Eligible | `memories/settings.ts:39` |
| `memories.stage1LeaseSeconds` | — | number | Eligible | `memories/settings.ts:41` |
| `memories.stage1RetryDelaySeconds` | — | number | Eligible | `memories/settings.ts:47` |
| `memories.phase2LeaseSeconds` | — | number | Eligible | `memories/settings.ts:53` |
| `memories.phase2RetryDelaySeconds` | — | number | Eligible | `memories/settings.ts:59` |
| `memories.phase2HeartbeatSeconds` | — | number | Eligible | `memories/settings.ts:65` |
| `memories.rolloutPayloadPercent` | — | number | Eligible | `memories/settings.ts:71` |
| `memories.phase1InputTokenLimit` | — | number | Eligible | `memories/settings.ts:77` |
| `memories.fallbackTokenLimit` | — | number | Eligible | `memories/settings.ts:83` |
| `memories.summaryInjectionTokenLimit` | — | number | Eligible | `memories/settings.ts:89` |
| `sharpshooter.minPromptLength` | — | number | Eligible | `sharpshooter/settings.ts:19` |
| `sharpshooter.intervalMinutes` | — | number | Eligible | `sharpshooter/settings.ts:25` |
| `sharpshooter.injectionTokenLimit` | — | number | Eligible | `sharpshooter/settings.ts:31` |
| `autolearn.minToolCalls` | — | number | Eligible | `autolearn/settings.ts:38` |
| `autolearn.maxTurns` | — | number | Eligible | `autolearn/settings.ts:40` |
| `mnemopi.denseMinCosine` | — | number | Eligible | `mnemopi/settings.ts:277` |
| `mnemopi.retainEveryNTurns` | — | number | Eligible | `mnemopi/settings.ts:349` |
| `mnemopi.recallLimit` | — | number | Eligible | `mnemopi/settings.ts:351` |
| `mnemopi.recallContextTurns` | — | number | Eligible | `mnemopi/settings.ts:353` |
| `mnemopi.recallMaxQueryChars` | — | number | Eligible | `mnemopi/settings.ts:355` |
| `mnemopi.injectionTokenLimit` | — | number | Eligible | `mnemopi/settings.ts:361` |
| `mnemopi.debug` | — | boolean | Eligible | `mnemopi/settings.ts:367` |
| `hindsight.bankIdPrefix` | — | string | Eligible | `hindsight/settings.ts:60` |
| `hindsight.bankMission` | — | string | Eligible | `hindsight/settings.ts:110` |
| `hindsight.retainMission` | — | string | Eligible | `hindsight/settings.ts:117` |
| `hindsight.retainEveryNTurns` | — | number | Eligible | `hindsight/settings.ts:174` |
| `hindsight.retainOverlapTurns` | — | number | Eligible | `hindsight/settings.ts:181` |
| `hindsight.retainContext` | — | string | Eligible | `hindsight/settings.ts:187` |
| `hindsight.conversationTags` | — | array | Eligible | `hindsight/settings.ts:189` |
| `hindsight.recallBudget` | — | enum | Eligible | `hindsight/settings.ts:195` |
| `hindsight.recallMaxTokens` | — | number | Eligible | `hindsight/settings.ts:203` |
| `hindsight.recallContextTurns` | — | number | Eligible | `hindsight/settings.ts:210` |
| `hindsight.recallMaxQueryChars` | — | number | Eligible | `hindsight/settings.ts:217` |
| `hindsight.recallTypes` | — | array | Eligible | `hindsight/settings.ts:224` |
| `hindsight.debug` | — | boolean | Eligible | `hindsight/settings.ts:230` |
| `hindsight.requestTimeoutMs` | — | number | Eligible | `hindsight/settings.ts:237` |
| `hindsight.reflectTimeoutMs` | — | number | Eligible | `hindsight/settings.ts:244` |
| `hindsight.recallTimeoutMs` | — | number | Eligible | `hindsight/settings.ts:251` |
| `hindsight.retainTimeoutMs` | — | number | Eligible | `hindsight/settings.ts:258` |
| `hindsight.mentalModelMaxTokens` | — | number | Eligible | `hindsight/settings.ts:310` |
| `hindsight.mentalModelMaxRenderChars` | — | number | Eligible | `hindsight/settings.ts:329` |
| `edit.modelVariants` | — | record | Eligible | `edit/settings.ts:75` |
| `toolInterceptor.rules` | — | array | Private | `tools/settings.ts:565` |
| `find.hitThreshold` | — | number | Eligible | `tools/settings.ts:859` |
| `launch.persist` | — | boolean | Eligible | `tools/settings.ts:939` |
| `launch.ownerNotifications` | — | boolean | Eligible | `tools/settings.ts:948` |
| `async.maxJobs` | — | number | Eligible | `tools/settings.ts:1350` |
| `dev.autoqaPush.token` | — | string · credential | Private | `tools/settings.ts:1527` |
| `dev.autoqaConsent` | — | enum | Read-only | `tools/settings.ts:1547` |
| `shellPath` | — | string | Eligible | `exec/settings.ts:114` |
| `shellCommandPrefix` | — | string | Private | `exec/settings.ts:117` |
| `bashInterceptor.patterns` | — | array | Private | `exec/settings.ts:198` |
| `shellMinimizer.settingsPath` | — | string | Eligible | `exec/settings.ts:246` |
| `shellMinimizer.only` | — | array | Eligible | `exec/settings.ts:252` |
| `shellMinimizer.except` | — | array | Eligible | `exec/settings.ts:258` |
| `shellMinimizer.maxCaptureBytes` | — | number | Eligible | `exec/settings.ts:264` |
| `shellMinimizer.legacyFilters` | — | boolean | Eligible | `exec/settings.ts:283` |
| `eval.envPassthrough.names` | — | array | Private | `eval/settings.ts:76` |
| `eval.envPassthrough.prefixes` | — | array | Private | `eval/settings.ts:83` |
| `task.agentSoftRequestBudget` | — | record | Eligible | `task/settings.ts:693` |
| `task.maxEffortByModel` | — | record | Eligible | `task/settings.ts:729` |
| `task.disabledAgents` | — | array | Eligible | `task/settings.ts:759` |
| `task.agentModelOverrides` | — | record | Private | `task/settings.ts:766` |
| `task.agentServiceTierOverrides` | — | record | Eligible | `task/settings.ts:773` |
| `task.agentCompactionThresholdOverrides` | — | record | Eligible | `task/settings.ts:781` |
| `task.agentCacheRetentionOverrides` | — | record | Eligible | `task/settings.ts:789` |
| `task.agentAccountPools` | — | record | Private | `task/settings.ts:797` |
| `task.agentPrewalk` | — | record | Eligible | `task/settings.ts:805` |
| `task.agentMcp` | — | record | Private | `task/settings.ts:816` |
| `task.agentPrewalkAuto` | — | record | Eligible | `task/settings.ts:836` |
| `task.agentAdvisor` | — | record | Eligible | `task/settings.ts:843` |
| `extensions` | — | array | Private | `extensibility/settings.ts:10` |
| `disabledExtensions` | — | array | Private | `extensibility/settings.ts:16` |
| `enabledExtensions` | — | array | Private | `extensibility/settings.ts:24` |
| `skills.enabled` | — | boolean | Eligible | `extensibility/settings.ts:52` |
| `skills.enableClaudeProject` | — | boolean | Eligible | `extensibility/settings.ts:66` |
| `skills.enablePiUser` | — | boolean | Eligible | `extensibility/settings.ts:72` |
| `skills.enablePiProject` | — | boolean | Eligible | `extensibility/settings.ts:74` |
| `skills.enableAgentsUser` | — | boolean | Eligible | `extensibility/settings.ts:76` |
| `skills.enableAgentsProject` | — | boolean | Eligible | `extensibility/settings.ts:78` |
| `skills.customDirectories` | — | array | Eligible | `extensibility/settings.ts:84` |
| `skills.ignoredSkills` | — | array | Eligible | `extensibility/settings.ts:90` |
| `skills.manualSkills` | — | array | Eligible | `extensibility/settings.ts:96` |
| `skills.includeSkills` | — | array | Eligible | `extensibility/settings.ts:102` |
| `searxng.token` | — | string · credential | Private | `web/settings.ts:71` |
| `searxng.basicUsername` | — | string | Private | `web/settings.ts:79` |
| `searxng.basicPassword` | — | string · credential | Private | `web/settings.ts:87` |
| `searxng.categories` | — | string | Eligible | `web/settings.ts:95` |
| `searxng.engines` | — | string | Eligible | `web/settings.ts:97` |
| `searxng.language` | — | string | Eligible | `web/settings.ts:99` |
| `searxng.safesearch` | — | number | Eligible | `web/settings.ts:101` |
| `mcp.allowedServers` | — | array | Private | `mcp/settings.ts:26` |
| `mcp.acpServers` | — | array | Eligible | `mcp/settings.ts:37` |
| `images.urls.options` | — | record | Private | `blob-broker/settings.ts:52` |
| `images.urls.credentials` | — | record · credential | Private | `blob-broker/settings.ts:58` |
| `stt.language` | — | string | Eligible | `stt/settings.ts:22` |
| `commit.mapReduceEnabled` | — | boolean | Eligible | `commit/settings.ts:7` |
| `commit.mapReduceThreshold` | — | number | Eligible | `commit/settings.ts:9` |
| `commit.mapBatchTokenBudget` | — | number | Eligible | `commit/settings.ts:11` |
| `commit.cacheEnabled` | — | boolean | Eligible | `commit/settings.ts:17` |
| `commit.cacheTtlDays` | — | number | Eligible | `commit/settings.ts:19` |
| `commit.changelogMaxDiffChars` | — | number | Eligible | `commit/settings.ts:21` |
| `gc.blobs` | — | boolean | Eligible | `cli/gc-settings.ts:7` |
| `gc.archive` | — | boolean | Eligible | `cli/gc-settings.ts:9` |
| `gc.wal` | — | boolean | Eligible | `cli/gc-settings.ts:11` |
| `gc.coldArchiveAfterDays` | — | number | Eligible | `cli/gc-settings.ts:13` |
| `gc.retainNewestGlobal` | — | number | Eligible | `cli/gc-settings.ts:15` |
| `gc.retainNewestPerCwd` | — | number | Eligible | `cli/gc-settings.ts:17` |
| `gc.stale` | — | boolean | Eligible | `cli/gc-settings.ts:21` |
| `gc.staleRetainNewest` | — | number | Eligible | `cli/gc-settings.ts:23` |
| `gc.staleRetainDays` | — | number | Eligible | `cli/gc-settings.ts:25` |
| `gc.compress` | — | boolean | Eligible | `cli/gc-settings.ts:29` |
| `gc.compressAfterDays` | — | number | Eligible | `cli/gc-settings.ts:31` |
| `gc.strip` | — | boolean | Eligible | `cli/gc-settings.ts:35` |
| `gc.stripAfterDays` | — | number | Eligible | `cli/gc-settings.ts:37` |
| `gc.autoCompress` | — | boolean | Eligible | `cli/gc-settings.ts:41` |
| `spotlight.experiment.holdout` | — | number | Eligible | `spotlight/settings.ts:31` |
| `spotlight.experiment.scoreFree` | — | number | Eligible | `spotlight/settings.ts:43` |
| `spotlight.experiment.tools` | — | array | Eligible | `spotlight/settings.ts:55` |
| `spotlight.url` | — | string | Eligible | `spotlight/settings.ts:84` |
| `spotlight.thinking` | — | enum | Eligible | `spotlight/settings.ts:106` |
| `spotlight.timeoutMs` | — | number | Eligible | `spotlight/settings.ts:114` |
| `models.noJudge` | — | boolean | Eligible | `config/auxiliary-model-policy.ts:4` |
| `models.noSpotlight` | — | boolean | Eligible | `config/auxiliary-model-policy.ts:7` |
| `models.offline` | — | boolean | Eligible | `config/auxiliary-model-policy.ts:10` |

## What is not verified

This is a source baseline. No GPUI interaction, restart, credential exchange, external provider request or migration was run. Statically reachable actions still need isolated-profile desktop checks:

- [ ] Launch with empty, preconfigured and project-overridden profiles. Check discovery from native chat, paging/search, Saved only, keyboard-only access, cancel, edit/reset, restart persistence, stale-edit refusal and cross-project isolation. Check that protected rows never expose values or accept writes, and that editing upstream UI keys does not change Shob’s host appearance. Check which settings survive reload and what the worker actually receives rather than relying on a selected label.
- [ ] With a disposable local endpoint, create/edit/remove a compatible route. Check exact IDs, sparse effort maps, Off, malformed input, credentials outside YAML, unrelated config preservation and recovery after an interrupted save. Check path-only versus explicitly sent images.
- [ ] Pick models with two native chats, an origin thread and an ACP pane open. Compare same-provider hot switching with provider changes, resume, inherited effort, unsupported choices, failed switches and reset after restart. Check `/switch` separately from an ordinary model pick, and check outgoing service tier independently of reasoning.
- [ ] With disposable credentials only, exercise login success, consent, redirect/device fallback, cancellation, expired credentials, aliases and account selection. Confirm no secrets in output or logs and check which accounts remain after disconnect. Check migration on copies, including existing sign-ins and broker-backed profiles.
- [ ] Exercise permission modes, per-call grants and cancellation in an isolated workspace. Confirm unavailable settings writes remain refused and project settings cannot promote credentials or global policy. Verify voice, plan, attachment and restore controls independently of upstream settings persistence.
