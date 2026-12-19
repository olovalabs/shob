# Runtime interaction parity in Shob Desktop

[Desktop parity results](runtime-parity.md) record the changes to this baseline and distinguish runtime checks from desktop observations.

Source inventory, **not a desktop test pass**. Supported = a discoverable GPUI route to the behavior (a different desktop key is fine). Partial = a narrower route, scope, or result; missing = no equivalent found in the inspected native routes. A registered key, an imported view, a similar-looking panel, a shell shortcut, or a bundled RPC method is not evidence of a working desktop route. The linked results record desktop changes beyond this baseline. Terminal-only rows describe reference behavior, not proposed terminal implementations.

## Evidence map

Upstream paths are relative to `packages/coding-agent/src/` at [Oh My Pi 19.8.4, `99c85c38`](https://github.com/can1357/oh-my-pi/tree/99c85c3874bc661b025fe9f3bbeb15b1d922f4cd/packages/coding-agent/src). The action tables give the definition line in **A** `config/keybindings/app-keybindings.ts` or **T** `config/keybindings/tui-keybindings.ts`. `—` means registered without a default, not necessarily unused. Check handlers in `modes/controllers/input-controller.ts:706–990,1250–1415,2270–2385` (I), `ui/composer/composer.tsx:2476–2710` (C), `ui/keys/hotkeys.ts:34–161`, `ui/shell/transcript.tsx`, and the named panels below. Config and help text alone can disagree with live handlers.

Desktop source shorthand (all paths relative to Shob):

- **K** [registry](../src/shortcuts.rs#L52), [dispatch](../src/app/state/shortcuts.rs#L199) (`199–265` scope, `274–484` actions, `536–675` menu and input), [palette](../src/app/state/command_palette.rs#L96), [shortcut settings](../src/app/state/shortcut_settings.rs#L132). Mod = Cmd on macOS, Ctrl elsewhere; `Mod+; m` is a sequence. “Unbound” agent actions are available from the palette with an agent pane, not an inline worker. The palette excludes prompt, shell-prompt and Stop actions. ShellPrompt requires **not** agent; Terminal acts on the PTY, not the chat.
- **E** [pane input](../src/app/08_build_pane_input.rs#L6), [widget bindings](../components/src/input/state.rs#L107), [completion](../src/app/state/07_on_pane_input_changed.rs#L49), [composer](../src/app/state/13_render_shob_input_bar.rs#L62). Widget keys are subject to K; word modifier = Option on Mac, Ctrl elsewhere. **Q** [submit](../src/app/state/09_poll_agent_events.rs#L827), [stop](../src/app/state/10_start_agent_turn.rs#L499), [queue and recovery](../src/agent_composer.rs#L580).
- **R** [RPC dispatch](../src/agent_bridge_rpc.rs#L1072), [host replies](../src/agent_bridge/worker_host.rs#L244), [request UI](../src/agent_composer.rs#L112), [mount](../src/app/state/13_render_shob_input_bar.rs#L315). **M** [model and sign-in](../src/app/state/08_update_chat_mode.rs#L306), [picker](../src/app/state/14_render_agent_auth_layer.rs#L285), [providers](../src/app/state/16_render_agent_auth.rs), [permission modes](../src/app/state/15_render_agent_permission.rs), [plan](../src/app/state/agent_plan.rs#L126).
- **X** [chat controls and workers](../src/app/state/17_render_chat_message.rs#L160) (`433–1297` workers; `1320–1357` transcript keys), [scroll, folds, activity](../src/app/state/18_render_agent_chat_body.rs#L121), [minimap](../src/app/chat_minimap.rs#L424), [selectable text](../src/app/01_init_shob_input_bindings.rs#L636), [copy](../components/src/text/text_view.rs#L1063), [answer menu](../src/response_actions.rs#L142).
- **S** [thread menu](../src/app/state/sidebar_thread_menu.rs#L108), [navigation](../src/app/state/sidebar_navigation.rs#L177), [search](../src/app/state/sidebar_message_search.rs#L126), [cards](../src/app/state/22_render_sidebar_thread_card.rs#L204). **V** [composer mic](../src/app/state/voice_dictation.rs#L455), [global dictation](../src/app/state/desktop_dictation_overlay.rs#L308), [voice settings](../src/app/state/voice_models.rs#L497).
- **U** [usage events](../src/app/05_panechat.rs#L135), [visible totals and hover](../src/app/07_appstate.rs#L266), [context badge, inspector and export](../src/session_context.rs#L489), [ACP account usage](../src/app/state/settings_navigation.rs#L478). **G** [workspace strip](../src/workspace_switcher.rs#L1080), [pull requests](../src/app/state/19_discover_project_editors.rs#L598), [changes](../src/files_surface/render.rs#L156).

## Registered shortcuts

**102 registered actions: 68 application and 34 editor/input/picker.** Contextual keys below are not additional registrations. The upstream terminal's fullscreen transcript takes page, search and selection bindings before the editor, except while completion owns the keys; its native host does not use that handler (`modes/interactive/frame.tsx:247–262`). In Shob the focused surface determines the route.

| Action | upstream defaults | Source | State | Desktop route or gap |
|---|---|---|---|---|
| `app.interrupt` | `escape` | A:96 | Partial | K/Q Ctrl+C or stop button cancels; Esc dismisses completion/menus, not the full interrupt priority stack. |
| `app.clear` | `ctrl+c` | A:100 | Partial | K:422 and Q:499 stop ongoing work or clear idle text. No upstream repeated clear/exit sequence. |
| `app.exit` | `ctrl+d` | A:104 | Missing | K Ctrl+D EOF is shell only. No empty-agent-prompt exit gesture. |
| `app.suspend` | `ctrl+z` | A:108 | Missing | K No foreground job suspension for the desktop app; Ctrl+Z is widget undo on non-Mac. |
| `app.display.reset` | `alt+l` | A:112 | Missing | K No terminal re-query/reset action in chat; changing appearance is different. |
| `app.thinking.cycle` | `shift+tab` | A:116 | Supported | K:418,448 Choose Cycle reasoning effort (unbound); M controls supported levels. |
| `app.thinking.toggle` | `ctrl+t` | A:120 | Partial | X Reasoning folds per block/work group, not a global thinking visibility switch. |
| `app.model.cycleForward` | `ctrl+p` | A:124 | Missing | K No next role-model rotation; Ctrl+P moves a completion if open. |
| `app.model.cycleBackward` | `shift+ctrl+p` | A:128 | Missing | K No previous role-model rotation; Mod+Shift+P opens palette. |
| `app.model.select` | `alt+m` | A:132 | Partial | K Mod+; m or /model opens M; no slow/default/smol role assignment. |
| `app.model.selectTemporary` | `alt+p` | A:136 | Partial | M:306–388 Explicit thread and ACP paths exist, but ordinary native selection changes defaults across eligible panes. No temporary-only choice. |
| `app.tools.expand` | `ctrl+o` | A:140 | Partial | X Individual tool previews, full output and batch details; no expand-all action. |
| `app.tools.toggleVisibility` | `ctrl+shift+o` | A:144 | Missing | K/X No detailed → concise → hidden cycle. Mod+Shift+O creates a thread. |
| `app.ask.hide` | `alt+h` | A:148 | Missing | R No minimize/restore for a pending question; Esc denies/skips. |
| `app.ask.note` | `n`, `alt+n` | A:152 | Missing | R No note attached to an individual selected option; text answers differ. |
| `app.approval.approve` | `ctrl+enter`, `ctrl+q` | A:157 | Partial | R Explicit Allow buttons; no equivalent dedicated approve chord or armed keyboard interaction. |
| `app.editor.external` | `ctrl+g` | A:163 | Missing | K/E Open project editor does not round-trip a composer draft. |
| `app.local.open` | `alt+g` | A:167 | Missing | K/E No local:// artifact selector and external edit round-trip. |
| `app.message.followUp` | `ctrl+q`, `ctrl+enter` | A:171 | Partial | Q:1050–1110 /follow-up text or busy queue. Native handoff restricted; plan, image and queue limits differ. |
| `app.retry` | `f5`, `alt+r` | A:178 | Partial | Q recovery Retry/Resume after failure; not restart while running. Resume may send a continuation rather than replay. |
| `app.message.dequeue` | `alt+up`, `shift+up` | A:185 | Partial | Q queue Edit removes a local item to the draft, not the native pending follow-up or upstream compaction queue. |
| `app.btw.inject` | `alt+i` | A:191 | Missing | Q No side-answer injection affordance. |
| `app.clipboard.pasteImage` | `ctrl+v` (+ `alt+v` Win, `super+v` Mac) | A:195 | Supported | E:80 Mod+V captures image or passes text to widget; see image delivery limits below. |
| `app.clipboard.pasteTextRaw` | `ctrl+shift+v`, `alt+shift+v` | A:199 | Partial | E Normal plain text paste, no explicit raw bypass of image or rich-paste processing. |
| `app.clipboard.copyLine` | `alt+shift+l` | A:203 | Missing | E No dedicated current-line copy. |
| `app.clipboard.copyPrompt` | `alt+shift+c` | A:207 | Partial | E Select all and copy; no one-step draft copy. X copies sent prompts. |
| `app.transcript.pageUp` | `pageUp` | A:212 | Supported | X:1347 PageUp in focused transcript, not terminal page binding. |
| `app.transcript.pageDown` | `pageDown` | A:216 | Supported | X:1350 PageDown in focused transcript. |
| `app.transcript.halfPageUp` | — | A:220 | Missing | X No half-page action. |
| `app.transcript.halfPageDown` | — | A:224 | Missing | X No half-page action. |
| `app.transcript.previousPrompt` | `alt+pageUp` | A:228 | Partial | X Minimap preview and jump to chosen prompt, no relative previous command. |
| `app.transcript.nextPrompt` | `alt+pageDown` | A:232 | Partial | X Minimap jump, no relative next command. |
| `app.transcript.search` | `alt+/` | A:236 | Partial | S Mod+K searches threads and message snippets; not in-transcript next/previous highlights. |
| `app.transcript.selectLeft` | — | A:240 | Missing | X No keyboard selection extension across transcript to left. |
| `app.transcript.selectRight` | — | A:244 | Missing | X No keyboard selection extension across transcript to right. |
| `app.transcript.selectUp` | — | A:248 | Missing | X No keyboard selection extension across transcript upward. |
| `app.transcript.selectDown` | — | A:252 | Missing | X No keyboard selection extension across transcript downward. |
| `app.transcript.selectLineStart` | — | A:256 | Missing | X No transcript selection to start of line. |
| `app.transcript.selectLineEnd` | — | A:260 | Missing | X No transcript selection to end of line. |
| `app.transcript.clearSelection` | — | A:264 | Partial | X Widget pointer selection resets; no transcript-wide clear command. |
| `app.transcript.copySelection` | `alt+c`, `ctrl+shift+c`, `super+c` | A:268 | Partial | X Mod+C copies selectable view text; cross-row ranges and conflict with K Stop unverified. |
| `app.transcript.lineUp` | `ctrl+shift+up`, `ctrl+up` | A:272 | Partial | X Scroll wheel, no precise one-line command. |
| `app.transcript.lineDown` | `ctrl+shift+down`, `ctrl+down` | A:276 | Partial | X Scroll wheel, no precise one-line command. |
| `app.transcript.top` | `ctrl+home` | A:280 | Supported | X:1345 Home with transcript focus. |
| `app.transcript.bottom` | `ctrl+end` | A:284 | Supported | X:1346 End follows tail; jump-to-bottom control too. |
| `app.session.new` | — | A:288 | Supported | K Mod+N, Mod+Shift+O or Q /new. |
| `app.session.tree` | — | A:292 | Missing | S No upstream entry tree; related desktop threads are not session nodes. |
| `app.session.fork` | — | A:296 | Partial | S:124 Fork chat at thread level, not an arbitrary selected turn. |
| `app.session.resume` | — | A:300 | Partial | S Reopen saved Shob threads via sidebar/search, not an arbitrary upstream session picker. |
| `app.agents.hub` | `alt+a` | A:304 | Partial | X Worker list and detail; no combined live hub/tray. |
| `app.session.observe` | `ctrl+s` | A:308 | Partial | X Worker transcript inspection, not upstream hub observation and focus. |
| `app.session.togglePath` | `ctrl+p` | A:312 | Missing | S No resume path toggle. Registered in A; upstream picker uses folder scope. |
| `app.session.toggleSort` | `ctrl+s` | A:316 | Missing | S No equivalent upstream resume sort switch. Registered in A, not evident in current picker. |
| `app.session.rename` | `ctrl+r` | A:320 | Supported | S F2 on sidebar row or Rename. Upstream picker also handles F2 directly. |
| `app.session.delete` | `backspace`, `delete` | A:324 | Supported | S:716 Delete selected Shob thread(s) with confirmation; not imported upstream files. |
| `app.session.deleteNoninvasive` | `ctrl+backspace` | A:328 | Missing | S No separate noninvasive delete command. A registration alone does not establish upstream handling. |
| `app.session.pin` | `alt+k` | A:332 | Supported | S:450 Pin thread in menu (Shob list). |
| `app.session.unpin` | `alt+shift+k` | A:336 | Supported | S:452 Unpin thread in menu (Shob list). |
| `app.session.family` | `alt+e` | A:340 | Missing | S No folded rewind/edit/retry family. |
| `app.tree.previousBranch` | — | A:345 | Missing | S No previous conversation branch navigation. |
| `app.tree.nextBranch` | — | A:349 | Missing | S No next conversation branch navigation. |
| `app.tree.graph` | `alt+b` | A:353 | Missing | S No conversation graph/list toggle; Git branches unrelated. |
| `app.plan.toggle` | `alt+shift+p` | A:357 | Supported | K:420 Toggle plan mode (unbound), Q /plan or M plan control. |
| `app.history.search` | `ctrl+r` | A:361 | Missing | I:969 dispatches upstream prompt history, not session search. K Ctrl+R is scoped to Shob's shell prompt; S message search is not draft history. |
| `app.links.hint` | `alt+o` | A:365 | Missing | X No typed link tags or repeat-to-browse; clickable Markdown is separate. |
| `app.stt.pushToTalk` | `space` | A:369 | Missing | I:762–766 wires press/hold separately from toggle; V click/toggle dictation is not hold-to-record and release-to-transcribe. |
| `app.stt.toggle` | — | A:373 | Supported | V Composer microphone starts/stops dictation for installed models; separate configurable global dictation. |
| `app.live.toggle` | `ctrl+l` | A:377 | Missing | V No duplex live conversation mode; Ctrl+L is shell-only clear. |

| Action | upstream defaults | Source | State | Desktop route or gap |
|---|---|---|---|---|
| `tui.editor.selectAll` | `super+a` | T:11 | Supported | E Mod+A selects the agent draft. |
| `tui.editor.cursorUp` | `up` | T:12 | Supported | E Up moves vertically (menu wins); history separate below. |
| `tui.editor.cursorDown` | `down` | T:13 | Supported | E Down moves vertically (menu wins). |
| `tui.editor.cursorLeft` | `left`, `ctrl+b` | T:14 | Supported | E Left; Ctrl+B can toggle sidebar instead. |
| `tui.editor.cursorRight` | `right`, `ctrl+f` | T:18 | Supported | E Right; open completion can consume it. |
| `tui.editor.cursorWordLeft` | `alt+left`, `ctrl+left`, `alt+b` | T:22 | Supported | E Word modifier + Left; Alt+B binding is shell-only. |
| `tui.editor.cursorWordRight` | `alt+right`, `ctrl+right`, `alt+f` | T:26 | Supported | E Word modifier + Right; Alt+F binding is shell-only. |
| `tui.editor.cursorLineStart` | `home`, `ctrl+a` | T:30 | Supported | E Home; Ctrl+A also on Mac. K shell bindings excluded. |
| `tui.editor.cursorLineEnd` | `end`, `ctrl+e` | T:34 | Supported | E End; Ctrl+E also on Mac. |
| `tui.editor.jumpForward` | `ctrl+]` | T:38 | Missing | E No next-character target mode. |
| `tui.editor.jumpBackward` | `ctrl+alt+]` | T:42 | Missing | E No previous-character target mode. |
| `tui.editor.pageUp` | `pageUp` | T:46 | Supported | E PageUp moves within the growing editor when focused. |
| `tui.editor.pageDown` | `pageDown` | T:47 | Supported | E PageDown moves within the growing editor when focused. |
| `tui.editor.deleteCharBackward` | `backspace` | T:48 | Supported | E Backspace. |
| `tui.editor.deleteCharForward` | `delete`, `ctrl+d` | T:52 | Supported | E Delete; no Ctrl+D dual role. |
| `tui.editor.deleteWordBackward` | `ctrl+w`, `alt+backspace`, `ctrl+backspace`, `super+alt+backspace` | T:56 | Supported | E Word modifier + Backspace; no kill-ring capture. |
| `tui.editor.deleteWordForward` | `alt+delete`, `alt+d`, `ctrl+delete`, `super+alt+delete`, `super+alt+d` | T:60 | Supported | E Word modifier + Delete; no kill-ring capture. |
| `tui.editor.deleteToLineStart` | `ctrl+u` | T:64 | Partial | E Cmd+Backspace on Mac; K Ctrl+U is shell-only. |
| `tui.editor.deleteToLineEnd` | `ctrl+k` | T:68 | Partial | E Cmd+Delete on Mac; K Ctrl+K is not agent kill-line. |
| `tui.editor.yank` | `ctrl+y` | T:72 | Missing | E No kill ring. Ctrl+Y is redo on non-Mac. |
| `tui.editor.yankPop` | `alt+y` | T:73 | Missing | E No cycling earlier kills. |
| `tui.editor.undo` | `ctrl+-`, `ctrl+_` | T:74 | Supported | E Mod+Z widget undo, not upstream atom history. |
| `tui.editor.redo` | `ctrl+^`, `ctrl+shift+6` | T:75 | Supported | E Ctrl+Y or Cmd+Shift+Z widget redo. |
| `tui.editor.spellingSuggestions` | `ctrl+.` | T:76 | Missing | E Code actions are not upstream spelling replacements. |
| `tui.input.newLine` | `shift+enter`, `ctrl+j` | T:80 | Supported | K:573 Shift+Enter inserts newline (not Ctrl+J or I/C terminal fallbacks). |
| `tui.input.submit` | `enter` | T:81 | Supported | K:572 Enter submits; open agent completion accepts first. |
| `tui.input.tab` | `tab` | T:82 | Partial | K:236,558 Tab accepts an open completion, not generic path completion in agent mode. |
| `tui.input.copy` | `ctrl+c` | T:83 | Partial | K:422 copies focused selection before also attempting stop/clear; Mac Cmd+C available in E. |
| `tui.select.up` | `up` | T:84 | Supported | K:562 Up or Ctrl+P in completions; not universal custom dialog navigation. |
| `tui.select.down` | `down` | T:85 | Supported | K:562 Down in completions. |
| `tui.select.pageUp` | `pageUp` | T:86 | Missing | K No agent completion page-up; widget PageUp moves text. |
| `tui.select.pageDown` | `pageDown` | T:87 | Missing | K No agent completion page-down. |
| `tui.select.confirm` | `enter` | T:91 | Supported | K:558 Enter accepts a completion; R approval not bound to plain Enter. |
| `tui.select.cancel` | `escape`, `ctrl+c` | T:92 | Partial | K Esc dismisses menu, R Esc denies. Ctrl+C can stop work instead. |

## Editor, gestures and transcript actions

Sources: I and C above; `autocomplete/prompt-actions.ts:484–530`, `autocomplete/mentions/scopes.ts:35–44` and `sources/`, `ui/composer/{address,atom-doc,queue-shorthand,spelling,magic-keywords,vim,vim-editor}.ts`, `modes/magic-keywords.ts:87–138`, `modes/view-model/prompt/`, `modes/interactive-mode.ts:2345–2410`. Keys here are contextual, not additional registered actions.

| upstream interaction or indicator | State | GPUI route or specific gap |
|---|---|---|
| Keybinding file, alternatives, conflict handling, unbind, reset | Partial | K has its own scoped overrides, recording, chords, conflict validation, reload and reset. No upstream action-map import or complete corresponding action set. |
| Extension-provided shortcuts (I:4113) | Missing | K dispatches a finite desktop registry. Extension slash completions do not register keyboard actions. |
| Ctrl+Shift+D debug selector (I:936) | Missing | K No native debug-selector binding. |
| Double Esc with empty editor (rewind/tree/off) | Missing | K/E No gesture or choice of target. |
| Double Left empty → hub / return from focused worker | Partial | X has open and back controls, no timing gesture or focused agent composer. |
| Growing multiline draft, pointer selection, Shift+arrows, Shift+Home/End, cut/paste | Supported | E widget auto-grows 1–8 rows, scrolls and supplies standard text selection and Mod+X/V. |
| Backslash-Enter fallback, Alt+Enter help hint, Ctrl+J newline | Partial | K uses Shift+Enter; no TUI terminal disambiguation path needed for that key. |
| Up/Down boundary history, restore draft and linked images | Missing | C:2008–2065 recalls prompts at editor boundaries, I:759 restores image chip links, and `modes/interactive-mode.ts:2005–2019` loads/saves prompt history. K history arrows in agent mode require an open completion; shell history cannot substitute. |
| Slash name menu, Tab/Right complete, Enter accept, Esc dismiss | Partial | E:49–122, K:551–567 Built-ins and live skills/commands; no whitespace-bearing argument completion. Menu overrides cursor keys. |
| Skill name completion and `/skill:name` insertion | Supported | E and `src/app/state/skills.rs:69–129` list native skills; live catalog when available. |
| Inline action menu `#` / `#text` (copy line, prompt, undo, message/line start/end) | Missing | E no inline action source; K palette targets app commands instead. |
| `#number` forge issue/PR resolver | Missing | G branch PR control does not transform input to issue:// or pr://. |
| `@` scope switcher (Tab/Shift+Tab before row choice, type to filter) | Missing | E browser and skill accents, not a mention arbiter. |
| Files scope / path Tab completion | Missing | E file attachments and shell completion do not complete agent draft paths. |
| Models scope, `^provider/id` chip, Shift+Left/Right effort | Missing | M picker is separate; no tagged draft controls. |
| Chat scope, agent/session candidates and inline links | Missing | S offers Copy @thread reference, not upstream agent/session completion. |
| Git scope, changes and commits | Missing | G standalone changes UI only. |
| Integrations scope | Missing | E no integration candidates in agent completions. |
| SSH scope | Missing | E no remote target completion. |
| Secrets scope and obfuscated named/ephemeral chips | Missing | R plain input is not a protected secret picker; E no secret atom surface. |
| Leading `agent://id` address, clear address on first Esc, route draft to child | Missing | X worker view and S sharing are separate; K disables prompt shortcuts on inline worker. |
| Ghost prompt predictions, list/accept via Tab or Right | Missing | K:237 shell inline acceptance excluded from agent except visible menu. |
| Word completion and prose gating | Missing | E no word predictor, Markdown prose gate or suggestion controls. |
| Typo underline, autocorrect and spelling replace | Missing | E no Mac spelling provider integration. |
| Magic-word glow: `ultrathink`, `chillax`, `orchestrate`, `workflowz`, `jevify` | Missing | E no activation indicator for any of these. This does not infer what a runtime does with plain text. |
| Bash prefix `!`, excluded `!!` | Missing | Q agent submission has no embedded command mode, context inclusion control or execution preview. |
| Shared Python `$`, excluded `$$` | Missing | Q no shared-kernel prompt mode or result inclusion control. |
| `->` / `=>` yield queue, numbered/lettered sequential body | Missing | Q local queue lacks shorthand header, list split and per-entry markers. |
| Busy submit, steer, send now and follow-up ordering | Partial | Q:1054–1110, `src/agent_composer.rs:580–795,897–952`: local FIFO, reorder, edit, remove, send now via steer, pause on errors; one native follow-up slot is not an editable local row. |
| Pending model-switch compaction atom: click or backward delete at offset zero | Missing | E no removable compaction marker. Q /compact is an explicit operation. |
| Restore pending compaction input and distinguish steer/follow-up groups on switch | Missing | Q queue is pane-local, not I:2956–2984 reconciliation. |
| Paste/drop images, remove, preview, send | Partial | E plus `src/app/state/12_render_quick_action_item.rs:196–470`; Q sends encoded PNG/JPEG attachments in native chat and paths otherwise. Busy queue disallows native images. |
| File attachment/reference | Partial | Q appends attachment paths, not inline atomic file links with range/hover metadata. |
| Collapsed large pastes; rich HTML/Markdown, URL and mixed media clipboard conversion | Missing | E intercepts image paste then uses ordinary input. No reversible paste blocks (`utils/{enhanced-paste,html-paste}.ts`). |
| Chip-aware selection, delete, copy, paste, undo and history | Missing | E plain widget plus separate attachment strip, not atom document. |
| Vim Insert/Normal/Replace/Visual/Visual-line, Esc/Ctrl+[, counts, pending-command display | Missing | K ViMode is terminal only. All following Vim rows likewise refer to composer, not PTY. |
| Vim motions h/j/k/l, gj/gk, w/W b/B e/E, 0/^/$, gg/G, %, f/F/t/T and ;/, | Missing | E no modal movement parser. |
| Vim i/I a/A o/O, r/R, v/V, operators d/c/y, linewise and inner/around objects, x/X, D/C/S, indent, join, case | Missing | E no operator or mode state. |
| Vim registers, p/P, repeat `.`, undo u, Ctrl+R redo | Missing | E widget clipboard/history is not modal replay. |
| Wheel, scrollbar, follow latest, preview/jump to prompt | Supported | X `18:121–375`, minimap `424–525,695–758`. |
| Copy sent prompt / reopen for editing | Partial | X:160–217 copies text or fills an empty non-worker composer; no image-rich copy or historical branch edit. |
| Copy answer / full response | Supported | X `src/response_actions.rs:142–181` and chat message `390–411`. |
| Edit, retry, rewind, fork **from arbitrary historical assistant or user turn** | Missing | X/Q/S only draft reuse, failed-turn recovery and thread fork. |
| Error panel retry, switch model, copy error/request, restart in flight, raw stream | Partial | Q recovery offers Retry/Resume, folder, model, providers, dismiss; no equivalent request/raw stream tools. |
| Markdown, selectable code, links and media | Partial | X plus `src/app/08_build_pane_input.rs` link handlers, `src/strem-ui/`; not the TUI rich-atom hovercard, figure browser or extension link picker. |
| Letter tags after Alt+O; repeat or PageUp opens link browser; paste/Ctrl+C cancel | Missing | I:1356–1394; X clickable links only. |

## Status line, dock and transcript indicators

**29 status-line segment IDs** from `config/status-line-schema.ts:2–31`, plus a **21-item native composer-bar subset** (`:46–87`). The two layouts share segment facts but have different controls. Behavior in `ui/status/segments.ts:150–875`, `ui/status/composer-facts.tsx`, `modes/interactive/status-{line,quota,prediction}.ts`. Dock rows cite `ui/dock/<name>.tsx`; transcript message files live in `ui/transcript/messages/`. Supported measurements mean visible when supplied, not that providers always supply them.

| upstream interaction or indicator | State | GPUI route or specific gap |
|---|---|---|
| `pi` working/awaiting, profile or focused agent | Partial | X loader, R request card and X worker header; no equivalent combined active-profile marker. |
| `status` extension/hook statuses | Missing | R:1072 consumes a special provider timing key; arbitrary setStatus strings not mounted. |
| `model` model, thinking, auto resolution, advisor state | Partial | E/M model and effort controls, fast mode; no matching advisor or per-request auto resolution indicator. |
| `mode` | Partial | M Plan visible. No corresponding Prewalk, Goal (active/paused/complete/budget-limited/dropped with tokens), Vibe, Precise or Loop (state/condition/limit) badge. |
| `path` | Supported | G active workspace/project selector; E working-directory control. |
| `git` | Partial | G branch and working tree, X:1397–1422 editing and changed file/addition/deletion counts; not the complete configurable status segment. |
| `pr` | Partial | G:598–673 and S:647 linked/assigned GitHub PR, state and open/create controls; broader forge/status-line variants unverified. |
| `subagents` | Supported | X:1169 and chat body `845` subagent total and running counts. |
| `token_in` | Supported | U In and uncached input tooltip. |
| `token_out` | Supported | U Out, with reasoning breakdown when supplied. |
| `token_total` | Partial | U inspector has Total Tokens. upstream:733 adds input, output, cache-write and orchestration; Shob context usage is not that sum. |
| `token_rate` | Missing | X shows elapsed time, not visible output tok/s. Developer instrumentation is not a user indicator. |
| `cost` | Supported | U estimated cost, explicitly unknown when unavailable; inspector cost. |
| `context_pct` | Supported | U badge and context details show used/limit percentage when known. |
| `context_total` | Partial | U limit visible, no attached upstream compaction mark. |
| `time_spent` | Partial | X:979–1065 active work timer and settled duration, not cumulative session active time. |
| `time` | Missing | S timestamps and U last activity are not a live clock. |
| `session` | Missing | U title and S @thread reference, no upstream short session ID/new indicator. |
| `hostname` | Missing | G directory is not host identity. |
| `cache_read` | Supported | U Cache R and numeric detail. |
| `cache_write` | Supported | U Cache W and numeric detail. |
| `cache_hit` | Partial | U:158–169 hover computes read / (input + read + write); no upstream agentCache override. |
| `cache` | Missing | U historical totals are not warm/cold prompt-cache state or expiry. |
| `session_name` | Supported | S thread title, rename and pin state. |
| `usage` | Partial | U ACP Usage shows supported account windows/reset pace. Not native upstream provider quota predictions or dashboard. |
| `collab` | Missing | S sharing isn't host/guest presence or participant count. |
| `stream` | Missing | X message streaming isn't broadcast LIVE viewers or REC state. |
| `vim` | Missing | E no mode, selected lines or register indicator. |
| `tree` | Missing | S no current branch/position marker or tree opener. |
| Segment order, left/right presets, separators, session accent and context-line modes | Missing | U/G fixed surfaces, no upstream status composer (`config/status-line-schema.ts:39–106`). |
| Native `composer.bar` order/visibility and clickable facts | Partial | In upstream's native host, `modes/interactive/frame.tsx` routes clicks from `ui/status/composer-facts.tsx` to controls such as model, context, usage, path and tree. Default extras are mode, path, git, PR, collaboration, stream and cost; earlier extras have priority as width shrinks. Shob has fixed controls for some of those actions, not this configurable bar. |
| Working/idle/done/error attention, spinner and elapsed (`working`, `status`) | Supported | X activity, S cards, `src/attention.rs`, `src/app/05_panechat.rs:207–232`. Reduced motion uses static loader. |
| Retry countdown and compaction notices (`status`, `markers`) | Partial | `src/agent_bridge/rpc_turn.rs:125–181` emits attempt/delay and compaction states into Q/X; no live countdown or embedded compaction gauge. |
| Idle retry hint and failure banner (`error-banner`) | Partial | Q recovery button; no F5 affordance or full error controls. |
| Question / approval needed | Supported | R request panel distinguishes approval and question, with deny/skip. Does not imply HTML ask works. |
| Queue count, preview, paused, edit (`queue`) | Partial | E:315–324 local list plus separate “Shob follow-up queued” label, no native follow-up body/editor. |
| Task progress (`todo`) | Supported | `src/app/state/12_render_quick_action_item.rs:471–620` lists tasks and states, mounted by E. |
| Subagent pills, pinned rows and focus breadcrumbs (`pills`, `subagents`) | Partial | X worker list, running summary, progress, view/back; no equivalent pinned HUD, focus ladder or revive controls. |
| Async job count, sparkline, glance, open/cancel and job lines (`pills`, `jobs`) | Missing | X worker cards do not expose the upstream async job manager. |
| Download and judgment-batch progress, ready/failed bars (`progress`) | Missing | X tool text is not these HUD signals. |
| Deferred slash output preview with Esc hide (`deferred`) | Missing | Q no pending panel preview before transcript insertion. |
| Pending shell input (`pending-shell`) | Missing | Q no inline agent shell console. |
| Role cycle chip track (`model-cycle`) | Missing | M picker only. |
| Tangents and side threads (`tangents`, `ui/fleet/`) | Missing | S thread lineage is not upstream tangent state. |
| Tray/tape with running, queued, done and failed item actions (`tray`, `tape`) | Missing | X and S show separate thread/worker state, no upstream tray feed. |
| Extension widgets (`widgets`) | Missing | R no widget host. |
| Welcome, tips and update notice (`ui/welcome/`, `modes/interactive/update-notice.tsx`) | Partial | X:81 welcome, Shob Updates settings; not upstream tips, changelog or package alerts. |
| Draft mode border, skill/model/agent/attachment hints (`modes/interactive/border-color.ts`, `modes/view-model/prompt/composer-hints.ts`) | Partial | E browser/skill icons, attachments, plan and model controls; no upstream mode-dependent hint set. |
| Recording, processing and error feedback | Supported | V waveform and toast (`voice_dictation.rs:171–288,679–862`). |
| Cache miss, served vs requested provider substitution (`markers.tsx:89–121`) | Missing | U provider data does not mark a specific substitution or cache miss inline. |
| Tool running/failure/output, grouped reads, expandable detail | Partial | X cards and `src/app/03_chat_tool_card.rs`, `src/chat_batch.rs`; no guarantee of per-tool presenter parity (`ui/transcript/tool-block.tsx`, `read-group.tsx`). |
| Advisor messages, async cards, late diagnostics, embedded MCP auth and skill-specific banners | Missing | X generic tool/status rendering is not a corresponding host for `advisor-message`, `async-cards`, `late-diagnostics`, `mcp-auth`, `skill-message`. |

## Dialogs, pickers and panel-local keys

Upstream names below are source stems under `ui/overlays/`: P = `panels/`, L = `pickers/`, with `.tsx` for views and `.ts` for models. See `modes/controllers/selector-controller.ts:494–900,1505–2168,2687–2953`, `extension-ui-controller.ts:278–359`, `ui/shell/overlays.ts`. Standard picker actions are in the T table. A panel-specific key in a missing row has no equivalent **in that context**. A partial row credits only the named desktop controls.

| upstream interaction or indicator | State | GPUI route or specific gap |
|---|---|---|
| P `hotkeys-sheet` / effective hints | Partial | K Mod+Shift+Comma opens searchable desktop settings, Mod+Shift+P opens scoped palette. No unified draft, extension and dialog hints. |
| `settings/settings`, `settings/pages` — search, arrows/pages, Tab/Shift+Tab, Left/Right, Space, Enter/Ctrl+J, Esc | Partial | K Mod+Comma opens Shob settings. See `src/app/01_init_shob_input_bindings.rs:10–24`, `src/app/state/settings_navigation.rs`; not the full upstream schema. |
| `settings/provider-limits` — arrows, Enter/Ctrl+J | Missing | U readouts do not configure provider limits. |
| `composer-shape-preview`, P `snapcompact-shape-preview` | Missing | No upstream layout previews in settings. |
| `ui/setup/wizard.tsx`, `scenes/` — splash, choices, glyph, theme, composer, sign-in, model, updates, Ctrl+C exit | Partial | M sign-in/model plus separate Themes and Updates settings, not an equivalent guided or glyph/composer flow. |
| L `model-picker:386–423` — provider/scope tabs, Ctrl+P task selector, Left/Right effort, temporary/role modes | Partial | M provider tabs, favorites, connected models and effort; no upstream task assignment or temporary-only scope. |
| L `model-browser`, `model-browser-state:548–560` — move, Home/End, Enter | Partial | M list with selectable models and provider filters, not the same catalog or selector contexts. |
| L `model-hub`, `model-hub-state:1553–1900` — role chains, presets, fallbacks, Tab/Shift+Tab, Ctrl/Alt+arrows, Delete, Shift+Up/Down reorder | Missing | M favorites and default selection do not edit role/fallback chains. |
| L `thinking-selector` | Supported | M supported effort choices; Q /thinking and K reasoning cycle when supported. |
| `advisor-config/advisor-config` — multiline instruction, model, thresholds, delete, paging, Ctrl+Q | Missing | M no advisor configuration panel. |
| L `oauth-selector`, P `login-dialog:525–543` — provider choice, URL, pasted redirect/code, Enter/Esc | Partial | M Auth page, OAuth and key/custom-provider flows (`08:430–645`); provider-specific redirect, manual-code and account compatibility unverified. |
| L `logout-account-selector` — Enter primary sign-out vs explicit disconnect | Partial | M disconnect provider, not equivalent separate account-local sign-out and revoke actions. |
| L `session-account-selector` | Missing | M no per-session account pin picker; S thread pin unrelated. |
| L `provider-icon-selector` — arrows, Tab, Home/End, Enter/Esc | Missing | M no icon picker for provider identity. |
| P `usage-dashboard`, `usage-dashboard-model:618–622`, `usage-row` — Tab overview/detail, Enter/d, r refresh, Esc/q | Partial | U session totals plus refreshable ACP usage, no native upstream multi-account dashboard. |
| L `reset-usage-selector` — arrows/pages, two-step account credit confirmation | Missing | U read-only windows do not spend reset credits. |
| P `codex-reset-fireworks` and reset expiry notice | Missing | U no corresponding event/animation; `modes/interactive-mode.ts:1831–1843`. |
| P `session-info:380–403` — identity copy, scroll, provider/MCP, context and cost | Partial | U message, provider, date, context and cost details, not equivalent MCP/identity report. |
| P `context-viewer:529–544` — category meter → entries → contents; arrows, pages, Enter/Esc | Partial | U:688–822 paginated raw previews and JSON export, not category allocation or all assembled context sources. |
| L `session-selector:655–735` — search titles/history, folder/all Tab, navigation, Home/End, F2, delete confirmation, pin and family | Partial | S title/message search, project filtering, rename, pin, archive/delete and reopen. Not external/foreign session browsing; see A for registered versus directly handled keys. |
| L `session-graph`, `conversation-graph`, `tree-selector:98–104,666–733` | Missing | S no upstream session/entry graphs. Missing Alt+B swap, Alt+Up/Down turn, Ctrl+O/Ctrl+Shift+O filters, Alt+D/T/U/L/A default/no-tools/user/labeled/all, Shift+L labels, search, pages, Home/End, Enter/Shift+Enter branch selection. |
| L `rewind-selector:636–709`, `transcript-turns` — f filter, arrows turns/variants, a/A load history, Ctrl+O expand, Enter rewind | Missing | S Fork chat and X edit-in-empty-composer do not rewind state. |
| L `history-search` — recent prompts, filtered results, navigate/insert, Delete | Missing | `selector-controller.ts:774–800` mounts the editor-area picker, which inserts in the focused form note when applicable; `history-search.tsx:195–225` removes the selected history entry with Delete at the end of the query. Shob's shell-history picker filters and inserts shell commands; S message snippets are not prompt-history management. |
| L `copy-selector:554–581` — Up/Down choose, Right/Left descend/exit blocks, a/A earlier, o/O link, Enter copy | Partial | X response, prompt and tool copying without hierarchical selector. |
| L `link-browser` | Missing | X no keyboard-browsable list of extension links. |
| P `move-overlay` — Up/Down, Tab complete, Ctrl+G, Enter/Esc | Missing | G switching workspace is not moving an upstream session. |
| P `plan-review`, `plan-review-model`, `plan-sections` — choose implementation model, approve or revise | Partial | Upstream mounts the review and wires decision, copy, save and external-editor callbacks in `modes/interactive-mode.ts:5108–5189`. M opens the plan card/expanded tab, accepts feedback or Skip/dismiss, and checks the proposal revision and working directory before Implement. The ordinary chat model picker is not an implementation-model chooser in the review. |
| Plan outline and anchored notes (`plan-review-frame:285–355`, `plan-review-model:850–940`, `plan-review.tsx:176–255`) | Missing | Terminal review uses Tab regions, arrows/pages, g/G, a annotate, e edit note, d delete section and u undo. Upstream's native dock routes Enter to the primary action, Left/Right to model and Up/Down to sections; its native document supports double-click to edit and text selection to comment. Shob's general feedback field is not anchored review or an editable outline. |
| P `plan-save:38–80` — destination field, Ctrl+G, Enter/Esc | Partial | M native Save as Markdown file picker and Copy Plan; no plan or note external-editor round trip. |
| P `annotation-review`, `annotation-review-frame:321–342` — file/text/diff regions, Tab, arrows/Shift, pages, g/G, a/A notes, e edit, u undo, Ctrl+E, Enter save | Missing | G diff inspection only, no structured review-note submission. |
| P `approval-dialog:130–198,232–299` — inspect full prompt, Ctrl+O details, arrows/pages, deny, once, session, remember grant | Partial | R displays desktop tool name/args, Allow once, optional exact action for session, Deny/Esc. No equivalent remembered scoped grants, arm/countdown, draft-to-deny-and-steer or strict key modes. M permission policy is separate. |
| P `hook-dialogs` basic confirm | Supported | R `confirm` → Allow once/Deny → boolean. Enter in a text field is not approval (`src/agent_composer.rs:390–436`). |
| P `hook-dialogs` ordinary input | Supported | R `input` → text field, Send or Skip → answer/cancel, with host timeout when supplied. |
| Secret-masked extension input | Missing | R maps ordinary input to Kind::Text; no secret-mask handling found in this route. Do not use provider credential controls as evidence. |
| P `hook-dialogs`, `modes/view-model/overlays/hook-editor.ts` — prefill, multiline, Ctrl+G external, Ctrl+Q, Shift+Enter | Partial | R `editor` gets prefilled growing field; no upstream external-editor or dedicated key set. |
| L `hook-selector`, L `select-sheet` — digits, filter, pages, slider Left/Right or h/l, multi/disabled rows, timer | Partial | R `select` limited to 1–512 options and single string value. Descriptions, disabled metadata, slider, rich filtering and visible timer not mapped. |
| L `search-selector` — source query, cancellation, pages, direct match and cache | Missing | R static single list is not extension `searchSelect` UI. |
| P `ask-dialog:382–490,881` — multi-question navigator, Ctrl+O, Tab/Shift+Tab, arrows, dropdown/typeahead, custom answer, notes and hide | Missing | R no composite ask handler or `set_ask_dialog` opt-in; simple RPC select/editor fallbacks are separate. |
| `ui/forms/html-form/{html-form,model,layout,media,countdown}` — form, groups, radio/checkbox, dropdown, text/textarea, validation, media, note, timeout | Missing | **Explicitly cancelled** in R:1091–1105 with terminal-required status. Not rescued by simple prompt support. |
| `ui/forms/html-form/swipe-{deck,model}` — right/l/y yes, left/h/n no, s skip, up/k note, down/j/Backspace/u back, Tab/Esc release, Enter submit | Missing | R same form rejection; no swipe deck. |
| Extension `notify` text | Supported | R:1106 emits status into Q/X; severity, duration and styling not established. |
| Extension custom views, arbitrary widgets, working message, title, draft control, dynamic key registration and tool visibility | Missing | R routes only specific requests, no equivalent host APIs. Upstream header/footer setters at `extension-ui-controller.ts:356–357` are themselves empty. |
| P `extensions-dashboard`, `extension-list-model`, `extension-inspector-model` — tabs, filter, inspect, enable/disable, Ctrl+O | Partial | `src/app/state/skills.rs:69–129` provides Skills list and refresh. Not extension inventory, inspector or lifecycle management. |
| P `mcp-add-wizard` — step input, Enter, Esc/Ctrl+C | Missing | No corresponding MCP server wizard in K/M settings. A provider form is not MCP setup. |
| `plugins/selector`, `plugins/settings` — install/uninstall, arrows/pages, Space, Enter/Ctrl+J | Missing | No GPUI upstream plugin installer or plugin-owned settings forms. |
| L `agent-hub:699–830` — agents/activity 1/2, `/` search, j/k, Tab details, t view, Enter focus, r revive, x kill, Space follow, f filter, s scope | Partial | X lists and opens workers, reports and progress; no equivalent activity feed/filter, revive, independent kill or addressed editor. |
| P `agent-transcript-viewer`, `agent-transcript-viewer-model:756` — Shift+Up/Down, End follow, Enter/Ctrl+O expand | Partial | X worker detail, scrolling, report fallback and back; no equivalent full tool/navigation keyboard set. |
| L `agents-hub:625–784` — scoped definitions, search, enable, create, generate/retry (Tab, r/R, Ctrl+R) | Partial | `src/app/state/custom_bots.rs:157–264,487` creates Shob bots and picks model, not upstream agent definitions or AI draft/scopes. |
| L `jobs-panel:357–363` — Up/Down inspect tree, x cancel | Missing | X subagents are not async upstream jobs. |
| P `btw-question`, `btw-answer`, `btw-panel:98–115`, `btw-note` — side conversation, Alt+I inject, c copy, b branch, f follow-up, Esc cancel | Missing | Q standard queue has no side-answer state. |
| P `btw-history-panel`, `btw-history-panel-model:546–566` — Tab/Shift+Tab/Ctrl+/ or Ctrl+_, Left/Right panes, Home/End, x hide | Missing | S thread search not a `/btw` history. |
| P `pause-screen` — Enter/Space/Ctrl+C/Esc interactions | Missing | Q stop is cancellation, not resumable pause. |
| P `pty-console:182–188` — send keys and paste to waiting tool, Esc leave | Missing | No embedded tool PTY takeover in X. Opening a separate shell is not equivalent. |
| P `cleanse-panel`, `modes/view-model/apps/cleanse-{picker,board}.ts` — choose checks, track lanes/verdicts/log, Esc cancel/dismiss | Missing | No GPUI verification/repair board. |
| P `omfg-panel` — live run, cancel/dismiss | Missing | No matching panel in X. |
| P `spotlight-sheet` — request details, ranked source, folded exclusions, reasons | Missing | X tool preview cannot inspect Spotlight attribution. |
| P `perf-report` — thread meters, CPU scatter, hot paths, stalls | Missing | S system monitor is not an upstream performance profile. |
| P `stats-notice` — dashboard address and open action | Missing | U session totals not a statistics dashboard. |
| P `report-panel`, `error-banner`, `bordered-loader` | Partial | X scrollable status/error text and loader; no general upstream styled report, diagnostics or changelog sheet. |

## Full-screen apps and special views

Source stems under `ui/apps/` unless qualified. These are distinct from shell commands typed at a prompt.

| upstream interaction or indicator | State | GPUI route or specific gap |
|---|---|---|
| `git/help.tsx:31–74` — arrows fold/open, Enter diff, Tab pane, [ and ] file, Alt+Up/Down change, g/G ends | Partial | G changes list, file/diff and separate project diff. No equivalent keyboard navigation set. |
| Git Space stage row, s/u stage/unstage hunk, Shift+arrows select lines, double x/Delete discard | Partial | G:156–181 file-level stage/unstage. No matching hunk/line selection and discard workflow found. |
| Git v or 1–4 views, w wrap, b ignore whitespace/formatting, t paths/tree, r refresh, ? help | Partial | G diff display, not this set of filters, modes or shortcuts. |
| Git c write/generate commit, Esc leave, q close | Partial | G:324–345 commits staged changes and requires message, no blank-message generation there. |
| `log-viewer/model.ts:115–164,336–345` — filter, Shift+arrows, Ctrl+C/P/A/O/U/W | Missing | No native upstream log/PID/older-entry viewer. |
| `raw-sse/model.ts:126,240` — Ctrl+C raw copy, End follow, wheel and summary toggle | Missing | X streaming text is not wire data inspection. |
| `ps-top` daemon-unit board (`cli/ps-cli.ts:76–168`, `ps-top/model.ts:240–309`) — arrows/j/k, Enter/i info, l logs, s stop, x kill, r restart, a scope, q/Esc/Ctrl+C | Missing | Upstream mounts this board for interactive `omp ps` listing (not a chat slash command); it watches daemon units, can fall back to stored records, and confirms pointer Kill. Shob's System monitor shows CPU, memory and GPU; it does not list units, open unit logs or perform lifecycle actions. |
| `protocol-probe` and `modes/view-model/apps/debug/{protocol-probe,terminal-info}.ts` | Missing | No terminal-capability probes surfaced; terminal-specific. |
| `live-visualizer` realtime call — Space mute, I/O device pickers, Esc/Ctrl+C or configured stop key | Missing | `live-command-controller.ts:181–318` mounts a call panel with phase, waveform and streaming spoken turns, and routes microphone/speaker changes (including handing both to an eligible remote viewer). V transcribes into a draft; it does not start a duplex call, play streamed replies, or switch the call's audio route. |
| `autoresearch/dashboard.tsx:341–352` — move, ends, q/Esc | Missing | No native experiment dashboard. |
| `shell-visualizer`, `ui/transcript/shell-viz-state.ts` | Missing | X shell output not interactive upstream shell visualization. |
| `modes/view-model/apps/if-bench-board.ts` | Missing | No instruction-following benchmark board. |
| `standalone-picker`, `modes/view-model/apps/session-picker.ts` | Partial | S desktop opener, no upstream standalone source picker. |
| `ui/transcript/figures/browser.tsx:105–127` — arrows, Shift+arrows, pages, Home/End | Missing | X no upstream figure-browser controls. Desktop web browsing is separate. |
| `ui/transcript/figures/` SVG, embed, charts, QR, collab, Spotlight and presented blocks | Partial | X Markdown and Shob artifacts cover only related visual content; upstream figure protocol not established. |

## Verification still required

Source reachability is not proof of end-to-end behavior. In particular, the bundled `runtime/packages/coding-agent/src/tools/ask.ts:1–9` chooses whole-form UI when present. `runtime/packages/coding-agent/src/modes/rpc/rpc-mode.ts:1867–1890` exposes `formDialog` independently of the opt-in `askDialog`. The Rust cancellation branch is therefore material even though GPUI can answer an ordinary question. Do not count a test of `select` as a test of `ask`.

- [ ] Isolated desktop profile: open palette and shortcut settings, change/reset bindings, verify focus routing with draft, menu, transcript, worker and modal. Include Mod+C versus stop, Esc, Shift+Enter, Tab, keyboard layout, IME and macOS variants.
- [ ] Run plain input, masked input, editor, select, confirm, approval and full HTML ask separately. Verify focus on arrival, no accidental approval, deny/timeout/close, late responses and exact grant scope. Use synthetic credentials only.
- [ ] Stream a turn while editing and queuing; compare native vs local follow-up, steering, reorder, dequeue, cancel with children, compaction, retry/resume, workspace switch and restoration. Check paste/drop and attachment removal with native images both enabled and disabled.
- [ ] Check actual model and effort applied before/after thread switching; verify totals, unknown costs, cache denominator, context reset/limits and ACP vs native quotas against recorded events.
- [ ] Exercise long transcript selection, copying, links, folds, minimap and follow-tail during streaming; inspect subagent and plan review flows, keyboard-only operation, reduced motion and narrow layouts. Verify plan approval/revision against the active proposal, not just plan rendering.
- [ ] Verify dictation with and without a model/device, including insertion into the initiating draft and stopping when focus changes. Treat realtime voice, prompt-history management and daemon-unit process actions as separate from dictation, shell history and the System monitor.
- [ ] For any newly added surface, test its own entry point and result, not a runtime-only invocation, and record the build/profile, provider or fixture, and outcome. No interactive or timing checks were run for this source inventory.
