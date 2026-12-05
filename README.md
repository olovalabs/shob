
<div align="center">

<img src="https://github.com/user-attachments/assets/1c94b251-14f3-4311-8c1b-fe04cff289fe" alt="Shob Logo" width="110" />

# Shob

**One workspace. Every agent.**

A fast, lightweight, native workspace for AI coding agents, terminals, and projects.

Built with Rust and GPUI.

[Getting Started](#getting-started) · [Features](#features) · [Contributing](CONTRIBUTING.md)

</div>

---

<div align="center">
  <img src="https://github.com/user-attachments/assets/0493d9f2-9a6a-4cde-9572-477047bff1c1" alt="Shob Application Preview" width="100%" />
</div>

## Why Shob?

Working with multiple AI coding agents shouldn't mean juggling terminals, windows, and disconnected conversations.

**Shob brings everything into one place.**

Run your favorite coding agents, manage multiple projects, track active sessions, and switch between terminal workflows and native AI chat without losing context.

Built from the ground up with Rust and GPUI, Shob focuses on native performance, low resource usage, and a smooth developer experience.

## Features

### Multiple Agents, One Workspace

Run your favorite AI coding agents side by side.

- Claude Code
- OpenAI Codex
- Pi
- OpenCode
- OMP
- Command Code
- Shob's built-in AI agent

New sessions use Shob’s built-in agent by default. To run a shell or a terminal-based agent, choose **Terminal** from **New thread** (`Ctrl/Cmd+N`). Agent and terminal sessions share the same sidebar, and switching between them keeps your conversations, drafts, and running shells in place.

### Native Performance

Built with Rust and GPUI instead of Electron or a browser-based interface.

- Native desktop interface
- Lightweight resource usage
- Responsive terminal rendering
- Fast workspace navigation
- Efficient session management

Terminal shells and their I/O threads start when a pane is first shown or sent input, rather than for every restored tab. Native agent runtimes start on the first prompt. Idle background tabs release disposable view caches and safely settled embedded agent runtimes; opening the conversation again preserves its history, and the next prompt resumes its saved session.

Running commands, blocked agents, and queued work stay live. Already-started shells, terminal buffers, and conversation text remain in memory to preserve state. Legacy RPC agent runtimes remain resident because that backend cannot prove background work has settled.

### Smart Agent Tracking

Know exactly what your agents are doing.

- Track running, blocked, and completed agents
- Get notified when an agent needs attention
- See unread completions
- Switch between active sessions

### Project & Workspace Management

Keep your development environment organized.

- Manage multiple projects
- Split terminal panes
- Organize agent sessions
- Browse project files with Zed’s default file icons, edit text, and review Git diffs
- Stage or unstage files and commit staged changes
- Restore previous workspaces
- Preserve terminal scrollback and conversations

An empty right panel in Agent mode opens a surface picker for Terminal, Files, Diff, and Browser (Linux x86-64 and ARM64). **+** opens the same picker from an existing tab. Terminal tabs take input directly at the shell prompt. Hiding the panel keeps its shells running; restarting Shob restores the tabs and their selection, not the shell processes.

The Files surface restores open files, unsaved drafts, expanded folders, and the commit message. Use Refresh to pick up external changes. Editing supports UTF-8 files up to 1 MiB and eight open tabs; saves refuse to overwrite a file changed on disk. Read-only diff snapshots and scroll positions are transient.

In the desktop composer, press `Ctrl+V` (`Cmd+V` on macOS) to attach a copied image or screenshot without changing your draft.

The chat's right-side menu shows the branch, current commit, and working-tree changes for that chat's directory. Chats sharing a worktree share its changes. Open **Commit** to review and stage files, commit, fetch or push to `origin`, or pull from the tracked branch (fast-forward only).

To see GitHub pull request status in Shob, install [GitHub CLI](https://cli.github.com/) and run `gh auth login`. Shob automatically links a new PR to its chat when you create it from the chat menu or when the chat's shell tool successfully runs `gh pr create`. It also discovers PRs created elsewhere when only one chat is associated with the PR's branch or worktree. Shob looks up the pushed branch on `origin`, using `upstream` as the base repository for a configured fork.

If several chats share a branch, use **Link pull request** in the chat menu or the sidebar row's context menu to choose the owner by URL or PR number. **Unlink** removes the association without closing the PR. Linked PRs survive restarts and update automatically, even after you switch branches.

**Clear saved sessions & history** leaves live shells open but pauses workspace and scrollback saves until you restart Shob. Settings are kept.

The Browser address bar opens HTTP and HTTPS URLs directly, including local development servers, and sends keywords to Google Search. The first page downloads and verifies the OpenCode Rune Chromium engine (about 130 MB). Install `bubblewrap` and enable unprivileged user namespaces to run it: Shob isolates that engine from your home directory and desktop session because the upstream Linux bundle disables Chromium's own sandbox. The engine shares host networking for localhost access. Shob caps the browser render resolution at roughly 2 megapixels to limit frame memory and keep large panes responsive. Pages can appear softer in a very large pane. Tabs you open yourself and their site data restore from Shob's workspace and browser profile; back/forward history does not.

Browser audio plays through the local PulseAudio server or PipeWire’s PulseAudio compatibility service. The sandbox can play sound but cannot record from your microphone or system audio.

### Sidebar

The sidebar groups pinned and active threads above the Working, Snoozed, and Settled shelves. In the project filter, Shift-click projects to combine scopes or turn on **Project folders** for collapsible project groups. Ctrl/Cmd-click threads to select multiple rows; Shift-click extends the selection. Drag or right-click to act on the selection. Archived threads can be restored from Settings.

**New thread** (`Ctrl/Cmd+N`) opens the picker. Choose a project to start an agent chat, or choose **No project** (shortcut: `Ctrl+Alt+N`, or `Cmd+Option+N` on macOS) to start one without opening a folder.

Choose **Terminal** in the same picker to open a standalone shell as a sidebar session, not as a tab in the right panel. It starts in the current project's folder, or in its own working directory under `scratch/` in the Shob data directory if no project is active. Projectless chats also get their own scratch directories. The terminal session restores like other workspace sessions; the shell process does not survive a restart.

`Ctrl/Cmd+Shift+N` starts a thread in the current context, `Ctrl/Cmd+K` searches titles and saved conversation messages, and `Ctrl/Cmd+B` toggles the sidebar. Use `F6` to move between the sidebar and workspace. Double-click the resize edge to reset its width. Labels, ordering, and shelf state survive restart; the current multi-selection does not.

In the **New thread** picker, choose **Create bot** below **No project**. The bot’s projectless chat can be renamed independently of the bot profile and follows the same drag ordering, pins, and shelves as other threads. Profiles are saved in `workspace.json`; chats follow the session and history restore settings. Editing instructions applies to the next turn. Deleting a bot also deletes its dedicated chat.

### Make It Yours

Customize Shob to match your workflow.

- Desktop and terminal palettes in Settings → Themes, with independent light, dark, and system modes in Appearance. The Gradient ASCII welcome artwork is shown in dark mode.
- Custom light and dark colors in `settings.json`; use **Reload theme** in Settings → Themes to apply edits
- Flexible terminal layouts

### Keyboard shortcuts

Open **Settings → Shortcuts** to search and rebind desktop commands for threads, panes, agent chat, the prompt, files, and the terminal. Click a binding and press a key to record it. Use **+** to add another stroke (up to four), **Unbind** to disable a command, or **Reset** to restore its default. The command palette (`Ctrl+Shift+P`, or `Cmd+Shift+P` on macOS) runs available commands even when they have no shortcut.

You can also set `keybinds` in Shob’s `settings.json` and choose **Reload from file** in Shortcuts:

```jsonc
"keybinds": {
  "prompt.submit": "mod+enter",
  "pane.splitRight": "mod+; right, f8",
  "terminal.copy": "none"
}
```

`mod` is Command on macOS and Control elsewhere. `+` combines modifiers with a key, spaces separate consecutive strokes, commas separate alternatives, and `none` unbinds an action. Use `comma` or `plus` to bind those literal keys. Shortcuts apply only in their relevant views; ordinary editor input, shell commands, and the standalone `shob tui` keep their own key handling.

## Getting Started

Download Shob from [GitHub Releases](https://github.com/olovalabs/shob/releases) or build it from source.

On launch, supported official desktop builds check for a stable update and download it in the background. Watch the progress beside the right-panel button, then choose **Restart to update** when you’re ready to close your running terminals. Shob never restarts itself automatically. You can also check manually in **Settings → Updates**, including from source builds. From your shell, run `shob update --check` to check without installing, or exit the TUI and run `shob update` to install. Portable x64 and ARM64 builds on Linux, macOS, and Windows, plus Linux x64 AppImages, use verified binary deltas when available and fall back to the full package. Windows x64 MSI installs upgrade through Windows Installer. Update Linux DEB, RPM, and Arch installs through their package manager.

If your current release predates the updater, install the first release that includes it using your usual installation method.

With `shob` on your `PATH`, run `shob` from any project folder to start the coding-agent TUI in your current terminal. If no provider is connected, use `/login` inside the TUI. For scripts, configure credentials with `shob auth login --provider <id>`. Run `shob gui` to open the desktop workspace, or `shob --help` for CLI options. Both modes ship in the same executable.

Press `Ctrl+V` or `Alt+V` in the TUI to attach a copied image. Each image gets an inline label such as `[Image 1]`. Reference those numbers in your instructions or delete a label to omit its image. Use `Alt+V` if your terminal intercepts `Ctrl+V`.

### npm launcher

The launcher in [`cli/`](cli/) requires Node.js 22 or later. It downloads and verifies the
latest Shob binary from GitHub Releases on first run. It uses the x64 and ARM64 portable
builds for Linux (glibc), macOS (Intel and Apple Silicon), and Windows.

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
by `npm run build` in [`cli/`](cli/). Vite builds both CLI entry points into `dist/`.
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

To install the command from source, run `cargo install --path . --locked` and make sure Cargo’s `bin` directory is on your `PATH`. For a portable download, put the `shob` executable or AppImage (named `shob`) in a directory on your `PATH`.

### Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org). Shob's [repository contributors](https://github.com/olovalabs/shob/graphs/contributors) develop the source; release requests require approval from the approvers configured in the [Shob SignPath project](https://app.signpath.io/Web/61cfd03f-8ef9-4901-b822-eeb51545687f/Projects).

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

To use an existing CLI account, turn on **Settings → ACP Agents → Enable ACP agents**. Shob detects ACP-capable versions of **OpenCode**, **Antigravity CLI**, **Cursor**, **Devin**, **Grok**, **Factory Droid**, and **Oh My Pi**. **Pi** connects directly through the installed `pi` CLI. Shob applies the selected permission mode to Pi’s built-in tools and disables third-party Pi extensions in these sessions. Update Pi if it can’t load Shob’s approval hook. `pi-acp` remains a fallback and follows the adapter’s own approval behavior. **Codex** and **Claude Code** require the separate `codex-acp` and `claude-agent-acp` adapters. Shob does not install adapters automatically. Antigravity requires `agy` 1.5.0 or newer; the desktop app alone is not enough.

The model picker lists the models each agent exposes for the current pane’s working directory, or **Use agent default** if it exposes no models. Shob reuses the last check when you reopen the picker in the same folder. After installing a CLI or changing accounts, use **Refresh models** in ACP Settings. Shob reuses existing CLI sign-ins. If sign-in is required, choose **Manage CLI sign-in**, run the prefilled command, and refresh the model list. In Pi and Oh My Pi, use `/login` inside the CLI. Credentials stay with the CLI.

ACP tool approvals follow Shob’s current mode. **Full access** grants one-time approvals; **Approve for me** grants requests marked as reads or searches and asks for other actions; **Ask for approval** shows each request. For ACP adapters, these modes only cover approval requests the adapter sends to Shob. They are not a sandbox and do not override CLI restrictions. Shob’s Plan Mode and `@browser` are not available for ACP chats.

When an agent exposes adjustable reasoning effort for the selected model, choose a level in the model picker. Shob remembers the choice per pane and model and applies it before the next prompt. Adapters that do not expose a reasoning setting keep their CLI default.

The Context panel shows usage reported by the CLI; fields the CLI doesn’t report stay blank. ACP cost, when reported, covers the CLI session, not earlier sessions in the saved transcript. Shob saves the transcript and selected model; after a restart it gives a new ACP session recent context from the saved transcript rather than reopening the CLI’s session.

The context ring in a native chat shows tokens used, the context limit, and the percentage full. It updates when a model step reports usage, including steps that finish before the chat turn ends. Click it to open the **Context** tab in the right sidebar. Cost covers the recorded conversation, and unavailable values show as `—`. You can inspect Shob's raw transcript records and export the conversation as JSON.

On Linux x86-64 and ARM64, start an Agent chat request with `@browser`, for example `@browser Open http://localhost:3000 and check that the sign-in form renders`. The agent can open tabs in the right-hand Browser pane, inspect visible page content, take screenshots, click, type, and scroll. Browser actions follow the chat's approval mode. The agent can only use its own private tabs in the visible thread; it cannot access your browser tabs or saved sign-ins. Hiding the Browser pauses access, and interacting with an agent tab takes it over from the agent. Agent tabs are not restored after restarting Shob.

On platforms without the Browser pane, **Settings → Browser → Install browser** offers the separate `agent-browser` helper where supported. It downloads Chrome for Testing; removing the helper leaves the shared Chrome installation intact.

The first message in a native agent conversation triggers a short title request using the selected model. Shob updates the sidebar before streaming the reply, unless the thread was manually renamed. If the title request fails or times out, the reply still starts and Shob uses the prompt text as the generated title.

Reasoning starts folded and can be expanded while the agent runs. If an unfinished Markdown block exceeds 8 KiB, chat temporarily shows its latest 8 KiB as plain text; copying keeps the full message, and full Markdown returns when the message finishes.

For an OpenAI-compatible Chat Completions service, choose **OpenAI-compatible API** in `/auth`. Enter a unique provider ID, display name, base URL (including `/v1` if required), API key, and comma-separated model IDs. The provider and models are saved for future sessions; keys use the same credential store as other providers.

The editor shortcut opens the last editor you chose. If you haven’t chosen one, Shob uses the first supported editor it finds on your PATH.

Project scripts are saved per project in `settings.json` and run in a new terminal tab using the project directory.

Native agent tools support opt-in compact shell results (`output_mode: "compact"`), saved-log inspection with `output`, compact and paged ripgrep search through `grep`, and up to eight independent read-only operations in `batch`, with up to four running at a time. Compact shell results retain diagnostics and link to the complete sanitized log. Raw shell output is the default. The TUI and native agent chat share these tools through the embedded and legacy RPC backends. In the TUI, press `Ctrl+O` to expand the individual results of a batch.

**Codemode** is the default way the model calls workspace tools. Shob keeps interactive tools such as asking a question or proposing a plan separate. It runs JavaScript in Shob’s embedded QuickJS sandbox (no Node.js or Bun needed), so the agent can search, read based on the results, and return a summary without another model request. Use `searchTools()` and `describeTool()` to discover tools, `Promise.all()` for independent calls, and `return`, `text()`, or `image()` to show results. An optional first line such as `// @options: {"timeout_ms":5000,"max_output_tokens":2000}` sets the script deadline and an approximate text output limit, within Shob’s hard caps. The sandbox has no direct shell, filesystem, or network access. Calls through `tools` still go through the active tool set and normal permissions, including Plan Mode. Native chat groups nested calls under one Codemode card; completed call statuses are saved with the conversation. The transcript shows tool progress and a short output preview as results arrive. Expand a tool card for full output; the transcript doesn’t display scripts or raw tool arguments. For the standalone agent or TUI, `--exclude-tools codemode` restores direct workspace tool calls.

The separate `batch` tool still accepts its optional `codemode` line filter for independent read-only calls; that filter does not run JavaScript.

Tool-result details include observed duration and displayed bytes, not estimated token savings. Aggregate counters are transient and reset on session start or tool reload; they do not change workspace persistence.

In native Agent chat with the embedded backend, the agent can delegate independent tasks to subagents in parallel. Open a worker to see its live preview and saved transcript. The parent receives each worker’s report and a transcript path for detailed output; if a worker stops without a report, the parent sees why and receives recent partial text when available. Workers inherit the parent’s tools and approval rules.

### Skills

Open **Settings → Skills** to install a system skill, import a local folder containing `SKILL.md`, or uninstall a skill. **Add** opens Agent chat with a Skill Creator draft; nothing is sent until you submit it. In the composer, type `/` and choose an installed skill, or type `/skill:<name>` before your request.

Installed skills live at `<Shob data directory>/skills/<name>/SKILL.md` (`~/.local/share/shob/skills/` on Linux, or `$SHOB_DATA_DIR/skills/` with an override). Any agent can create a skill there and Shob discovers it automatically. The folder name must match the `name` in the skill’s YAML frontmatter, and the frontmatter must include a `description`. Uninstall removes that directory, not the original folder you imported. Only install skills you trust: their instructions can guide the agent, but they do not change tool permissions. The desktop catalog does not install skills into other agents’ own skill directories.

### Plan Mode

In native Agent chat, choose **Plan Mode** from the `/` menu before describing the task. The agent can read and search files and ask questions, but it cannot edit files or run shell commands while planning. Open the resulting **Plan** card to read the full proposal in the right panel. **Yes, implement this plan** starts a new turn with your normal permissions; submitting feedback stays in Plan Mode, and **Skip** dismisses the approval without running anything. Plans are restored with agent history. Terminal-based agents and the legacy RPC backend do not use Shob’s Plan Mode.

### Agent Permissions

Native Agent chat remembers your last selected model and approval mode across tabs and restarts, even when session restore is off. They stay selected until you change them. Disconnecting a provider keeps the model selected; reconnect the provider or pick another model to use it again.

Terminal-based agents manage their own permissions independently.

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

For status diagnostics, `SHOB_STATUS_TRACE=1` logs state transitions and their
evidence. `SHOB_STATUS_DEBUG=1` logs every detection pass, including excerpts
from the terminal screen.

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
[`src/token_efficiency/`](src/token_efficiency/).

## Built With

- **Rust** — Core application and performance
- **GPUI** — Native desktop interface
- **AI Agent Integrations** — Terminal-based and native agent workflows

## Contributing

Shob is open source, and contributions are welcome.

Whether you're fixing bugs, improving performance, adding integrations, or suggesting features, your contributions help make Shob better.

Read [CONTRIBUTING.md](CONTRIBUTING.md) to get started.

## Documentation

- [Architecture](ARCHITECTURE.md)
- [Contributing Guide](CONTRIBUTING.md)

## License

Shob's original code is dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE).

Bundled Zed file icons and filename associations are licensed under GPL-3.0-or-later. See the [icon notice](assets/zed_file_icons/NOTICE.md).

---

<div align="center">

**Built for developers who work with AI.**

If you find Shob useful, consider giving the project a star.

</div>
