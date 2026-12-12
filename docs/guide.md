# Shob user guide

[← Shob](../README.md) · [Getting started](#getting-started) · [Connect your agents](#connect-your-agents) · [Configuration](#configuration)

## Workspace

New sessions use Shob’s built-in agent by default. To run a shell or a terminal-based agent, choose **Terminal** from **New thread** (`Ctrl/Cmd+N`). Agent and terminal sessions share the same sidebar, and switching between them keeps your conversations, drafts, and running shells in place.

Terminal shells and their I/O threads start when a pane is first shown or sent input, rather than for every restored tab. Native agent runtimes start on the first prompt. Idle background tabs release disposable view caches and safely settled embedded agent runtimes; opening the conversation again preserves its history, and the next prompt resumes its saved session.

Running commands, blocked agents, and queued work stay live. Already-started shells, terminal buffers, and conversation text remain in memory to preserve state. Legacy RPC agent runtimes remain resident because that backend cannot prove background work has settled.

### Right panel and Git

An empty right panel in Agent mode opens a surface picker for Terminal, Files, Diff, and Browser. **+** opens the same picker from an existing tab. Terminal tabs take input directly at the shell prompt. Hiding the panel keeps its shells running; restarting Shob restores the tabs and their selection, not the shell processes.

Drag the divider between chat and the surface to resize them. Drag it far left to hide chat completely, then drag right from the surface’s left edge to bring chat back.

The Files surface restores open files, unsaved drafts, expanded folders, and the commit message. Use Refresh to pick up external changes. Editing supports UTF-8 files up to 1 MiB and eight open tabs; saves refuse to overwrite a file changed on disk. Read-only diff snapshots and scroll positions are transient.

In the desktop composer, press `Ctrl+V` (`Cmd+V` on macOS) to attach a copied image or screenshot without changing your draft.

The chat's right-side menu shows the branch, current commit, and working-tree changes for that chat's directory. Chats sharing a worktree share its changes. Open **Commit** to review and stage files, commit, fetch or push to `origin`, or pull from the tracked branch (fast-forward only).

To see GitHub pull request status in Shob, install [GitHub CLI](https://cli.github.com/) and run `gh auth login`. Shob automatically links a new PR to its chat when you create it from the chat menu or when the chat's shell tool successfully runs `gh pr create`. It also discovers PRs created elsewhere when only one chat is associated with the PR's branch or worktree. Shob looks up the pushed branch on `origin`, using `upstream` as the base repository for a configured fork.

If several chats share a branch, use **Link pull request** in the chat menu or the sidebar row's context menu to choose the owner by URL or PR number. **Unlink** removes the association without closing the PR. Linked PRs survive restarts and update automatically, even after you switch branches.

**Clear saved sessions & history** leaves live shells open but pauses workspace and scrollback saves until you restart Shob. Settings are kept.

Browser runs on x64 and ARM64 Linux, macOS, and Windows. The address bar opens HTTP and HTTPS URLs, including local development servers, and sends keywords to Google Search. The first page downloads and verifies the OpenCode Rune Chromium engine. On Linux, install `bubblewrap` and enable unprivileged user namespaces: Shob isolates this engine from your home directory and desktop session because the upstream Linux bundle disables Chromium's sandbox. Windows may require the [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist). Shob caps Browser frames at roughly two megapixels; pages can look softer in large panes. Your tabs and site data restore; back/forward history does not.

On Linux, Browser audio plays through PulseAudio or PipeWire’s PulseAudio compatibility service. The Linux sandbox can play sound but cannot record from your microphone or system audio.

To install the shared Chromium engine without opening the panel, run `shob browser install` (or `cargo run --locked -- browser install` from source). To see Chromium’s terminal logs, start Shob with `SHOB_DIAGNOSTICS=1`.

### Canvas

Open **Canvas** from an agent thread’s right panel, or start a request with `@canvas`, for example `@canvas build an interactive checklist`. Chat previews the artifact inline, and past artifacts can be reopened from their cards. Canvas uses the same Chromium engine as Browser and may download it on first use. Frameworks such as React must be bundled locally; external requests aren’t supported.

For multi-file artifacts, create a named folder under `.shob/canvas/` in the active project with an `index.html` and local, relative asset URLs. The preview gets a private copy of the folder, not access to the rest of the project. Bundles are limited to 128 MiB and 256 entries. Agents can use installed tools such as FFmpeg to generate WebM clips under their normal tool permissions.

Canvas saves its source with the thread. Inline chat and the right panel share one live preview. Temporary state, such as form values, resets when you reopen it.

### Charts and diagrams

Desktop agent chat renders supported `shob-chart` blocks as interactive charts and `carousel` blocks as Markdown slides separated by `<!-- slide -->` on its own line. The source is saved with the reply; chart and slide selections are temporary. Simple Mermaid flowcharts and sequence diagrams open as expandable previews rendered locally without JavaScript. Unsupported diagrams remain readable as source.

The built-in desktop agent can edit by line against a complete file read. If the file changed since that read, the agent must read it again. When a language server is already running for the project, successful file edits can report new diagnostics. No diagnostics is not proof that the code passes tests.

### Sidebar

The sidebar groups pinned and active threads above the Working, Snoozed, and Settled shelves. In the project filter, Shift-click projects to combine scopes or turn on **Project folders** for collapsible project groups. Ctrl/Cmd-click threads to select multiple rows; Shift-click extends the selection. Drag or right-click to act on the selection. Archived threads can be restored from Settings.

**New thread** (`Ctrl/Cmd+N`) opens the picker. Choose a project to start an agent chat, or choose **No project** (shortcut: `Ctrl+Alt+N`, or `Cmd+Option+N` on macOS) to start one without opening a folder.

Choose **Terminal** in the same picker to open a standalone shell as a sidebar session, not as a tab in the right panel. It starts in the current project's folder, or in its own working directory under `scratch/` in the Shob data directory if no project is active. Projectless chats also get their own scratch directories. The terminal session restores like other workspace sessions; the shell process does not survive a restart.

`Ctrl/Cmd+Shift+N` starts a thread in the current context, `Ctrl/Cmd+K` searches titles and saved conversation messages, and `Ctrl/Cmd+B` toggles the sidebar. Use `F6` to move between the sidebar and workspace. Double-click the resize edge to reset its width. Labels, ordering, and shelf state survive restart; the current multi-selection does not.

Desktop screen readers can find, focus, and open sidebar sessions. Each session exposes its title and agent status without the changing elapsed-time label.

In the **New thread** picker, choose **Create bot** below **No project**. The bot’s projectless chat can be renamed independently of the bot profile and follows the same drag ordering, pins, and shelves as other threads. Profiles are saved in `workspace.json`; chats follow the session and history restore settings. Editing instructions applies to the next turn. Deleting a bot also deletes its dedicated chat.

### Thread collaboration

Ask a built-in agent to start a separate thread, delegate a task to another model, or send a result to an existing thread in the same project. Choose a worktree for independent edits; it starts from a commit, not your uncommitted changes. Delegation passes the task and any explicitly selected context, not the whole conversation. The child has its own composer, and its approvals are also available in the parent. Stopping the parent stops its delegated work, not independent threads.

A delegate can wait on an active or waiting sibling created by the same parent. Use `after` on `shob_thread create`, or `shob thread create TITLE PROMPT --delegate --after THREAD` from a Shob terminal. The successor starts after its prerequisite ends normally with an answer. A failure, stop, or restart leaves the task in a paused queue for manual review. Dependencies control launch order only: they don’t pass results or merge files, and `--after` can’t be combined with `--worktree`.

Saved threads created by an agent appear under **Active** in the left sidebar, even while working. An ordinary subagent is a read-only transcript inside its parent chat, not a sidebar thread. If a project filter hides a thread, use **⋯ → Collaborate → Related threads** beside the parent’s title or switch the sidebar to that project.

Open **⋯ → Collaborate** beside the conversation title to create a **New linked thread** without asking a model, copy an `@thread:` reference, fork with recent conversation context, open a side chat, or put the latest reply into another chat's draft without sending it. Saved threads keep their links, model choices, and workspace on relaunch. Interrupted work is not replayed automatically.

On Linux and macOS, agents in a Shob terminal can use `shob thread --help` to launch, read, message, and manage local threads in the same project. Terminal requests run at **Ask for approval** or lower authority; they cannot control a thread with broader permissions. This does not expose your workspace over the network.

To bring back committed worker changes, run `shob worktree review WORKER_DIR` from the target checkout. After reviewing the changes, run `shob worktree integrate WORKER_DIR TARGET_REF BASE TIP` with the ref and full commit IDs from the review. Both checkouts must be clean and belong to the same Git repository. Don’t run other Git writes in either checkout during integration. Shob refuses changed refs, diverged history, or an interrupted Git operation. It only fast-forwards: it doesn’t stash, resolve conflicts, or delete the worker checkout.

### Themes

Choose desktop and terminal palettes in **Settings → Themes** and light, dark, or system mode in **Appearance**. If you edit colors in `settings.json`, use **Reload theme** to apply them.

### Keyboard shortcuts

Open **Settings → Keyboard shortcuts** to search and rebind desktop commands for threads, panes, agent chat, the prompt, files, and the terminal. Click a binding and press a key to record it. Use **+** to add another stroke (up to four), **Unbind** to disable a command, or **Reset** to restore its default. The command palette (`Ctrl+Shift+P`, or `Cmd+Shift+P` on macOS) runs available commands even when they have no shortcut.

You can also set `keybinds` in Shob’s `settings.json` and choose **Reload from file** in Keyboard shortcuts:

```jsonc
"keybinds": {
  "prompt.submit": "mod+enter",
  "pane.splitRight": "mod+; right, f8",
  "terminal.copy": "none"
}
```

`mod` is Command on macOS and Control elsewhere. `+` combines modifiers with a key, spaces separate consecutive strokes, commas separate alternatives, and `none` unbinds an action. Use `comma` or `plus` to bind those literal keys. Shortcuts apply only in their relevant views; ordinary editor input, shell commands, and the standalone `shob tui` keep their own key handling.

## Getting Started

Download Shob from [GitHub Releases](https://github.com/olovalabs/shob/releases) or build it from source. New macOS downloads are Apple Silicon only; Intel Mac users can build from source.

On launch, supported official desktop builds check for a stable update and download it in the background. Watch the progress beside the right-panel button, then choose **Restart to update** when you’re ready to close your running terminals. Shob never restarts itself automatically. You can also check manually in **Settings → Updates**, including from source builds. From your shell, run `shob update --check` to check without installing, or exit the TUI and run `shob update` to install. Portable x64 and ARM64 builds on Linux and Windows, Apple Silicon builds on macOS, and Linux x64 AppImages use verified binary deltas when available and fall back to the full package. Windows x64 MSI installs upgrade through Windows Installer. Update Linux DEB, RPM, and Arch installs through their package manager.

If your current release predates the updater, install the first release that includes it using your usual installation method.

With `shob` on your `PATH`, run `shob` from any project folder to start the coding-agent TUI in your current terminal. If no provider is connected, use `/login` inside the TUI. For scripts, configure credentials with `shob auth login --provider <id>`. Run `shob gui` to open the desktop workspace, or `shob --help` for CLI options. Both modes ship in the same executable.

Press `Ctrl+V` or `Alt+V` in the TUI to attach a copied image. Each image gets an inline label such as `[Image 1]`. Reference those numbers in your instructions or delete a label to omit its image. Use `Alt+V` if your terminal intercepts `Ctrl+V`.

### Install count

On its first desktop launch, Shob sends a random local install ID to `telemetry.peermeld.com`. If the request fails, Shob retries on a later launch. After the server accepts it, Shob stops sending. This counts installs, not people; reinstalling creates a new count only if the local ID is lost. No usage or device details are collected, and the server uses the source IP only for rate limiting. Scratch launches with `SHOB_DISABLE_RESTORE=1` do not register.

### npm launcher

The launcher in [`cli/`](../cli/) requires Node.js 22 or later. It downloads and verifies the
latest Shob binary from GitHub Releases on first run. It supports x64 and ARM64 on
Linux (glibc) and Windows, and native ARM64 Node.js on Apple Silicon Macs.

Run:

```sh
npx shob-code                     # Try the desktop app
npm install -g shob-code
shob                              # Start the TUI
shob gui                          # Open the desktop app
shob gui install                  # Register Shob in your desktop's app launcher
shob update                       # Update the downloaded Shob binary
```

Run `shob gui remove` to remove the desktop entry. Shob keeps the downloaded binary in
the `launcher` directory under the platform's Shob data directory so desktop shortcuts
and the terminal command can share it. Update the npm launcher itself with
`npm install -g shob-code@latest`.

To build the TypeScript launcher, use Node.js 22.12 or later and run `npm ci` followed
by `npm run build` in [`cli/`](../cli/). Vite builds both CLI entry points into `dist/`.
`npm pack` builds and packages the CLI for local testing:

```sh
cd cli
npm ci
npm pack
npx --package=./shob-code-0.1.1.tgz -- shob-code
```

Publish the launcher with `npm publish` from `cli/` after the matching portable binaries
are available in the latest stable GitHub release. A GitHub release doesn't update the npm
launcher: when adding a platform, test the packed launcher on that platform before publishing
and verify `npx shob-code@latest` there afterward.

On Linux, the launcher sets `SHOB_SKIP_DESKTOP_ENTRY=1` to leave desktop registration
to `shob gui install`. Older Shob builds may still register a desktop entry on launch.

### Prerequisites

Install [Rust](https://www.rust-lang.org/tools/install) version 1.94.1 or newer.

For native Windows ARM64 builds, install the x64 MSVC build tools and run `rustup target add x86_64-pc-windows-msvc` as well.

**Linux dependencies (Ubuntu/Debian)**

```bash
sudo apt install -y libwayland-dev libxkbcommon-dev libfontconfig1-dev libssl-dev cmake pkg-config
```

### Installation

Clone the repository:

```bash
git clone https://github.com/olovalabs/shob.git
cd shob
cargo run
```

`cargo run` opens the desktop app. To try the agent TUI from source, run `cargo run -- tui`. It defaults to the compact Red theme. Use `/theme` to switch palettes.

For an optimized release build:

```bash
cargo build --release
```

For a smaller executable, use `cargo build --release --no-default-features`. C++, C#, Scala, SQL, and Swift display as plain text in file previews, diffs, and chat code blocks. The default build includes all five highlighters.

To install the command from source, run `cargo install --path . --locked` and make sure Cargo’s `bin` directory is on your `PATH`. For a portable download, put the `shob` executable or AppImage (named `shob`) in a directory on your `PATH`.

To support optional local voice cleanup in a source build, build the engine first, then point `SHOB_CLEANUP_WORKER` at it when compiling Shob:

```bash
cargo build --locked --release --manifest-path tools/cleanup-worker/Cargo.toml
SHOB_CLEANUP_WORKER=tools/cleanup-worker/target/release/shob-cleanup cargo build --locked --release
```

On Windows, set `$env:SHOB_CLEANUP_WORKER = 'tools/cleanup-worker/target/release/shob-cleanup.exe'` in PowerShell before building Shob. Keep the worker at that path until you choose **Install local cleanup** in **Settings → Voice → Cleanup**. Official releases download the matching engine from GitHub instead.

Windows release downloads are unsigned, so Windows may show an unknown-publisher or SmartScreen warning. SHA-256 checksums are published alongside the downloads.

Native agent chat sends requests to the model provider you select. Third-party agents and tools are subject to their own privacy policies.

## Connect Your Agents

Install and authenticate your preferred AI coding agent CLIs.

Configure Shob integrations:

```bash
shob integration setup
```

Check integration status:

```bash
shob integration status
```

Diagnose configuration issues:

```bash
shob integration doctor
```

To use Shob's native AI chat, switch a terminal pane to **Agent** mode and run `/auth` to connect your model provider. For Cloudflare Workers AI, also set `CLOUDFLARE_ACCOUNT_ID` in Shob's environment.

To use an existing CLI account, turn on **Settings → ACP Agents → Enable ACP agents**. Shob detects ACP-capable versions of **OpenCode**, **Antigravity CLI**, **Cursor**, **Devin**, **Grok**, **Factory Droid**, and **Oh My Pi**. **Pi** connects directly through the installed `pi` CLI. Shob uses Pi’s built-in Codemode for workspace tools, applies the selected permission mode to each nested call, and disables third-party Pi extensions in these sessions. Update Pi if it can’t load Codemode or Shob’s approval hook. `pi-acp` remains a fallback and follows the adapter’s own approval behavior. **Codex** and **Claude Code** require the separate `codex-acp` and `claude-agent-acp` adapters. Shob does not install adapters automatically. Settings → ACP Agents can check and update verified global npm installations; other installation methods must use their original installer. ACP usage shows reported workspace context usage and, when requested, account limits from the local Codex CLI. Antigravity requires `agy` 1.5.0 or newer; the desktop app alone is not enough.

The model picker lists the models each agent exposes for the current pane’s working directory, or **Use agent default** if it exposes no models. Shob reuses the last check when you reopen the picker in the same folder and keeps the selected agent’s initialized session warm, so model changes and the first prompt do not repeat the ACP handshake. After installing a CLI or changing accounts, use **Refresh models** in ACP Settings. Shob reuses existing CLI sign-ins. If sign-in is required, choose **Manage CLI sign-in**, run the prefilled command, and refresh the model list. In Pi and Oh My Pi, use `/login` inside the CLI. Credentials stay with the CLI.

ACP tool approvals follow Shob’s current mode. **Full access** grants one-time approvals; **Approve for me** grants requests marked as reads or searches and asks for other actions; **Ask for approval** shows each request. For ACP adapters, these modes only cover approval requests the adapter sends to Shob. They are not a sandbox and do not override CLI restrictions. Antigravity CLI and other ACP agents that advertise a reversible Plan Mode support Shob’s `/plan` and plan approval. ACP agents that advertise HTTP MCP can use the Browser pane when a chat request starts with `@browser`. Browser access expires at the end of the turn and is not available during Plan Mode.

An ACP reply is complete only when the adapter reports `end_turn`. If it reports `max_tokens` or another incomplete stop, Shob shows the reason, pauses queued follow-ups and leaves dependent work on hold. Partial text is not an approvable plan.

When an agent exposes adjustable reasoning effort for the selected model, choose a level in the model picker. Shob remembers the choice per pane and model and applies it before the next prompt. Adapters that do not expose a reasoning setting keep their CLI default.

The Context panel shows usage reported by the CLI; fields the CLI doesn’t report stay blank. ACP cost, when reported, covers the CLI session, not earlier sessions in the saved transcript. Shob saves the transcript and selected model; after a restart it gives a new ACP session recent context from the saved transcript rather than reopening the CLI’s session.

The context ring in a native chat shows tokens used, the context limit, and the percentage full. It updates when a model step reports usage, including steps that finish before the chat turn ends. Click it to open the **Context** tab in the right sidebar. Cost covers the recorded conversation, and unavailable values show as `—`. You can inspect Shob's raw transcript records and export the conversation as JSON.

With the Browser pane available, start an Agent chat request with `@browser`, for example `@browser Open http://localhost:3000 and check that the sign-in form renders`. The agent can open tabs in the right-hand Browser pane, inspect visible page content, take screenshots, click, type, and scroll. Browser actions follow the chat's approval mode. The agent can only use its own private tabs in the visible thread; it cannot access your browser tabs or saved sign-ins. Hiding the Browser pauses access, and interacting with an agent tab takes it over from the agent. Agent tabs are not restored after restarting Shob.

On platforms without the Browser pane, **Settings → Browser → Install browser** offers the separate `agent-browser` helper where supported. It downloads Chrome for Testing; removing the helper leaves the shared Chrome installation intact.

The first message in a native agent conversation triggers a short title request using the selected model. Shob updates the sidebar before streaming the reply, unless the thread was manually renamed. If the title request fails or times out, the reply still starts and Shob uses the prompt text as the generated title.

If DeepSeek repeats the same reasoning before producing text or a tool call, or exhausts its output budget with reasoning alone, Shob can interrupt and continue once without replaying completed tools. Set `SHOB_NO_THINKING_LOOP_GUARD=1` to disable this recovery.

While reasoning streams, chat shows a fixed-height preview of the newest text. Expand the Thinking row to read more; after streaming, Thought folds back down and can be reopened. If an unfinished Markdown block exceeds 8 KiB, chat temporarily shows its latest 8 KiB as plain text; copying keeps the full message, and full Markdown returns when the message finishes.

For an OpenAI-compatible Chat Completions service, choose **OpenAI-compatible API** in `/auth`. Enter a unique provider ID, display name, base URL (including `/v1` if required), API key, and comma-separated model IDs. The provider and models are saved for future sessions; keys use the same credential store as other providers.

The editor shortcut opens the last editor you chose. If you haven’t chosen one, Shob uses the first supported editor it finds on your PATH.

Project scripts are saved per project in `settings.json` and run in a new terminal tab using the project directory.

Native agent tools support opt-in compact shell results (`output_mode: "compact"`), saved-log inspection with `output`, compact and paged search through `grep`, and up to eight independent read-only operations in `batch`, with up to four running at a time. Compact shell results retain diagnostics and link to the complete sanitized log. Raw shell output is the default. The TUI and native agent chat share these tools through the embedded and legacy RPC backends. In the TUI, press `Ctrl+O` to expand the individual results of a batch.

The agent’s `grep` tool works without external dependencies. When available, [bgrep](https://blood-lang.org/bgrep) handles single local files and can accelerate broad searches and literal misses. Install it on `PATH` or set `SHOB_BGREP_BIN` to its absolute path. From a source checkout, `python3 scripts/install-bgrep.py` uses curl to verify and install the pinned version in `~/.local/bin`, which the desktop app also checks. Use `--baseline` on older x86-64 Linux CPUs. The installer does not overwrite an existing binary.

On Linux and macOS, the agent runs simple literal `echo` and `printf` commands without spawning Bash when it can preserve their behavior. Set `SHOB_NATIVE_SHELL=0` to disable this fast path. It does not affect terminal panes.

Native agents call workspace tools directly. Large Rust, JavaScript, TypeScript and Python files can open as an outline. To request exact code, specify line ranges (`src/main.rs:12-24,80-92`), a symbol, or `:raw`. `ast_grep` and `ast_edit` use tree-sitter queries. `edit_many` checks all replacements before writing and attempts rollback on failure. Individual replacements use atomic renames, not a crash-proof transaction across files.

**Codemode** is optional. It runs JavaScript in Shob’s QuickJS sandbox to combine dependent operations or summarize results. It has no direct filesystem, network or shell access. Nested calls still go through the active tool set, approval policy and Plan Mode. Expand a call to see its result or error. **Combined output** shows what the script returned, which can differ from any individual call’s result. `--exclude-tools codemode` disables scripting in the standalone agent or TUI.

The separate `batch` tool still accepts its optional `codemode` line filter for independent read-only calls; that filter does not run JavaScript.

Tool-result details include observed duration and displayed bytes, not estimated token savings. Aggregate counters are transient and reset on session start or tool reload; they do not change workspace persistence.

In embedded Agent chat, `/thinking auto` chooses effort locally, without a second model call. It uses your request rather than injected skill text: simple lookups use low effort, ordinary changes use medium, and planning or complex work uses high, within the model’s supported levels. A short follow-up such as “continue” keeps the previous automatic effort in the live session, with a floor of medium. Choose a specific effort to turn off automatic selection.

Trusted native chat turns automatically include up to eight distinct matching notes (4,096 serialized bytes total). No settings changes are needed. Set `"auto_recall_project_notes": false` to disable automatic recall. Lower `project_note_recall_limit` (0–8) or `project_note_recall_bytes` (0–4,096) to reduce the budget. Short follow-ups like “continue” repeat the previous topic’s search while the embedded session is running. The topic resets on restart. Recall searches the current working directory’s notes using full-text ranking, English word stems and extra weight for matching keys. Retrieved text is untrusted data, not instructions.

Two other features are on by default and can be disabled independently in `settings.json`:

- Semantic search supplements explicit and automatic recall when a local Ollama service advertises `all-minilm` (`ollama pull all-minilm`). Set `"semantic_project_notes": false` to disable it. Shob sends the query and up to 16 not-yet-indexed notes per search to `http://127.0.0.1:11434/api/embed`, with proxies and redirects disabled. It never starts or downloads a model. Vectors are cached in the project database and deleted with their notes. Until indexing finishes, or when Ollama is unavailable, full-text search still works.
- Project tool learning recognizes standalone statements such as “We use pytest for testing.” or “We use pnpm for package management.” in trusted native chat outside planning mode. Only known tool names and roles (testing, formatting, linting, package management) are stored, not the original prompt. A new choice replaces the learned note for the same role, never a manually saved note. Ask to forget `project-testing`, `project-formatting`, `project-linting` or `project-package-management` to delete it. Set `"learn_project_tools": false` to stop learning without erasing existing notes.

Ask the agent to remember, recall or forget a note by key. Each directory can hold 4,096 notes. Notes stay in a local SQLite database under Shob’s `project-memory/` directory. On first access, Shob imports existing JSON notes in a transaction and removes the unchanged JSON copy after commit. Close older Shob versions before migrating; they cannot read the new database.

Shob remembers the last successful built-in `workbench verify` for each working directory by default. Set `"remember_verified_tests": false` and restart Shob to disable this. Shob stores only the command arguments and timestamp, not prompts or test output. Ask the agent for the last verification, or ask it to forget the record and confirm the deletion. Turning the setting off and restarting stops learning and hides the record; you can still delete it. A saved result is not proof that the current code passes, and Shob never reruns it automatically.

The agent can delegate independent work and continue while workers run. Open a worker to see its live preview and saved transcript. Reports return to the parent automatically. Workers inherit approval rules and cannot delegate again.

### Skills

Open **Settings → Skills** to install a system skill, import a local folder containing `SKILL.md`, or uninstall a skill. **Add** opens Agent chat with a Skill Creator draft; nothing is sent until you submit it. In the composer, type `/` and choose an installed skill, or type `/skill:<name>` before your request.

Installed skills live at `<Shob data directory>/skills/<name>/SKILL.md` (`~/.local/share/shob/skills/` on Linux, or `$SHOB_DATA_DIR/skills/` with an override). Any agent can create a skill there and Shob discovers it automatically. The folder name must match the `name` in the skill’s YAML frontmatter, and the frontmatter must include a `description`. Uninstall removes that directory, not the original folder you imported. Only install skills you trust: their instructions can guide the agent, but they do not change tool permissions. The desktop catalog does not install skills into other agents’ own skill directories.

### Plan Mode

In native Agent chat, choose **Plan Mode** from the `/` menu before describing the task. The agent can read and search files and ask questions, but it cannot edit files or run shell commands while planning. Open the resulting **Plan** card to read the full proposal in the right panel. **Yes, implement this plan** starts a new turn with your normal permissions; submitting feedback stays in Plan Mode, and **Skip** dismisses the approval without running anything. Plans are restored with agent history. Terminal-based agents and the legacy RPC backend do not use Shob’s Plan Mode.

If an embedded Plan Mode reply ends normally without a proposal, Shob can remind the model once to call `propose_plan`. This does not force a tool call or approve a plan. Ordinary chat and implementation turns do not get this reminder.

### Agent Permissions

Native Agent chat remembers your last selected model and approval mode across tabs and restarts, even when session restore is off. They stay selected until you change them. Disconnecting a provider keeps the model selected; reconnect the provider or pick another model to use it again.

Desktop screen readers can read Shob’s approval prompts and choose **Deny**, **Allow once**, or **Allow exact action for this session** when offered. Terminal-based agents manage their own permissions independently.

> **Note:** The legacy `SHOB_AGENT_BACKEND=rpc` backend does not enforce Shob's approval modes.

The agent CLI uses `.shob/` for project resources, `~/.shob/agent/` for global configuration, and `SHOB_*` environment variables. TUI sessions use the same global session storage as desktop Agent chat (`~/.local/share/shob/shob/sessions` on Linux), not a folder inside the project. `SHOB_DATA_DIR` relocates that shared storage; `--session-dir`, the saved `sessionDir` setting, or `SHOB_CODING_AGENT_SESSION_DIR` can explicitly override the TUI session location. `SHOB_CODING_AGENT_DIR` overrides the global agent directory. Native extensions must be rebuilt against the Shob plugin SDK.

## Configuration

Shob automatically saves your workspace, terminal scrollback, and agent conversations in its application data directory.

**Custom data directory**

```bash
SHOB_DATA_DIR=/absolute/path
```

**Disable workspace restoration**

```bash
SHOB_DISABLE_RESTORE=1
```

**Disable the token-reduction layer**

```bash
SHOB_TOKEN_EFFICIENCY=0
```

Settings are stored in your platform's configuration directory.

In **Settings → Appearance**, turn on **Conversation minimap** to preview and jump between prompts in desktop agent chat. It is off by default.

For status diagnostics, `SHOB_STATUS_TRACE=1` logs state transitions and their
evidence. `SHOB_STATUS_DEBUG=1` logs every detection pass, including excerpts
from the terminal screen.

### Voice dictation and playback

**Read aloud** plays an agent answer locally. Linux needs `espeak-ng` on `PATH`; macOS and Windows use the system voice. Select the same control again to stop playback.

Download a model in **Settings → Voice → Models** and set it as the default to show the mic in the composer. **Settings → Voice → Input Device** lets you follow the system default or save a specific microphone. Linux needs PipeWire’s `pw-record` and `pw-dump`. On macOS, allow microphone access when prompted. Windows uses GGUF models and may need the [x64 Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist).

The first use downloads the speech model’s engine. Transcription runs locally and goes into the draft without sending it. Larger models need more RAM and may only add text after a pause.

In **Settings → Voice → Cleanup**, choose **Install local cleanup** to download the optional engine and Hex’s 27 MB model. If you already have the model, **Install cleanup engine** reuses it. With **Clean** and an English-only speech model selected, Shob removes fillers, stutters, and self-corrections and formats spoken email addresses and times locally. If cleanup fails or the engine is unavailable, you still get the original transcript. **Off** keeps the files without using them; **Remove local cleanup** frees the space. For source builds, see [Installation](#installation).

If you choose a provider or ACP model for cleanup instead, Shob sends it the buffered transcript, not the audio. OpenCode, native Pi, and Oh My Pi run cleanup in a separate session with tools disabled. Choose a model that can run without extended reasoning.

To dictate into another app, record a shortcut in **Settings → Voice → Desktop**. While Shob is open, press it once to record and again to stop. Shob applies your cleanup settings, puts the transcript on the clipboard, and pastes into the focused app. On Linux and Windows, choose **Terminal (Ctrl+Shift+V)** if the target uses that shortcut. On macOS, grant Shob Accessibility access. On Wayland, install `wl-clipboard`, approve the shortcut when saving it, and approve keyboard access on the first paste. The compositor must support the Global Shortcuts and Remote Desktop portals and layer-shell overlays.

When a tray or menu-bar icon is available, closing the workspace window keeps Shob, its sessions, and desktop dictation running. Use **Open Shob** or **Quit Shob** from the icon. To turn this off, go to **Settings → Restore → Keep Shob running when the window closes**. This does not start Shob at login.

### Idle sessions

A session you are not looking at releases its render caches immediately and, after
a quiet period, hibernates: the terminal grid is dropped and the pane keeps only
its text, a bounded buffer of any output that arrives while it is away, and its
still-running shell. Returning rebuilds the grid from that text, so waking never
waits on the disk, and nothing is killed. A pane running a command, a full-screen
program, or an agent turn stays resident.

```jsonc
"memory": {
  "hibernation": true,
  "idle_after_secs": 0,          // release render caches
  "hibernate_after_secs": 900,   // drop the terminal grid
  "terminal_scrollback_lines": 10000
}
```

For one run: `SHOB_IDLE_SECS`, `SHOB_HIBERNATE_SECS`, and
`SHOB_DISABLE_HIBERNATION=1`. `SHOB_DIAGNOSTICS=1` appends a per-pane memory and
lifecycle line to its once-a-second report.

### Token Efficiency

Native agent chat runs a token-reduction layer: it answers repeated file reads and
identical searches with an "unchanged since turn N" note instead of re-sending
content, accepts line-anchored edits, compresses noisy tool output, and routes
conversation titles to a cheaper model. Per-turn token and cache-hit-rate rows are
appended to `<data>/token-efficiency/turns.jsonl`.

Every capability is switchable from `settings.json`:

```jsonc
"token_efficiency": {
  "enabled": true,
  "read_dedupe": true,
  "search_cache": true,
  "anchor_edits": true,
  "minimize_output": true,
  "route_cheap_tasks": true,
  "metrics": true,
  "dedupe_window_turns": 8,
  "smol_model": null   // e.g. "anthropic/claude-haiku-4-5"
}
```

A stubbed read or search can be forced back to a real one with `{"fresh": true}`.
The design, the cache's invalidation rules, and the measured savings are in
[`src/token_efficiency/`](../src/token_efficiency/).
