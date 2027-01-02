# Shob user guide

[← Shob](../README.md) · [Getting started](#getting-started) · [Connect your agents](#connect-your-agents) · [Configuration](#configuration)

## Workspace

New sessions use Shob’s built-in agent by default. To run a shell or a terminal-based agent, choose **Terminal** from **New thread** (`Ctrl/Cmd+N`). Agent and terminal sessions share the same sidebar, and switching between them keeps your conversations, drafts, and running shells in place.

Terminal shells and their I/O threads start when a pane is first shown or sent input, rather than for every restored tab. Native agent runtimes start on the first prompt. Idle background tabs release disposable view caches and settled native sessions; opening the conversation again preserves its history, and the next prompt resumes its saved session.

Running commands, blocked agents, and queued work stay live. Already-started shells, terminal buffers, and conversation text remain in memory to preserve state.

### Right panel and Git

An empty right panel in Agent mode opens a surface picker for Terminal, Files, Diff, and Browser. **+** opens the same picker from an existing tab. Terminal tabs take input directly at the shell prompt. Hiding the panel keeps its shells running; restarting Shob restores the tabs and their selection, not the shell processes.

Drag the divider between chat and the surface to resize them. Drag it far left to hide chat completely, then drag right from the surface’s left edge to bring chat back.

The Files surface restores open files, unsaved drafts, expanded folders, and the commit message. Use Refresh to pick up external changes. Editing supports UTF-8 files up to 1 MiB and eight open tabs; saves refuse to overwrite a file changed on disk. When you open a file, Tab follows the indentation detected in the file or restored draft. The status bar shows the syntax language and indentation. Read-only diff snapshots and scroll positions are transient.

In the desktop composer, press `Ctrl+V` (`Cmd+V` on macOS) to attach a copied image or screenshot without changing your draft.

Sending a native chat message passes up to four attached PNG or JPEG files (8 MiB total) to the Shob runtime and the selected model provider. Choose a vision-capable model. Shob may keep the image in its session history. Other attachments, terminal sessions and ACP agents still use paths. Image turns aren't automatically queued behind a running turn; wait, then send the staged draft.

In agent chat, writes and edits show a diff while the tool works. On success the preview folds into an **Edited** or **Wrote** row alongside other tool calls. Click the row to reopen the diff, the filename to open the file, or **Tool output** to inspect the original result. Hover over an expanded header to copy its diff. Switch between unified and side-by-side views, including on proposed edits in approval requests. When an agent supplies only replacement text, Shob shows the snippet without guessing file line numbers.

Expand a tool call to inspect source lines, grouped matches, directories, web results, test failures, Git changes, notebook results or MCP arguments. **Raw output** shows the underlying text. Shell commands open while running. The **Worked** line summarizes reported changes, tests and costs. Diagnostics appear when the tool supplies them. Click an image to enlarge it. For privacy, Shob keeps only the four most recent tool image previews per pane in memory, not in its conversation log. The agent’s own session may retain images.

In agent chat, open **Context → Tools** in the right panel. Activity, Jobs and Changes are always visible. Open **More** for Developer tools, Compare and Manage. Switch back to **Overview** for usage and exports. In a terminal split, choose **⋯ → Agent tools** instead.

- **Activity** shows the timeline, task progress, parallel agents, their relationships and summaries of visible reasoning.
- **Jobs** inspects and stops background work in the connected bundled agent. **Manage** uses that same connection for memory, skill discovery and installation, and MCP servers. Review publishers and commands before installing or enabling anything.
- **Changes** lets you review edits and undo eligible journaled writes. Save a checkpoint before a risky change. Checkpoints store project files locally, not the conversation or running processes. In Git projects they cover tracked and non-ignored untracked files. Limits: eight checkpoints, 8,192 files and 64 MiB per snapshot. Review differences before restoring; extra files are kept by default.
- **Developer tools** lists problems, finds symbols and references, and launches a debugger with breakpoints, stepping, stack frames and variables. Language servers and debug adapters must be available for the project. Launch only programs you trust.
- **Compare** sends a prompt to two models independently and can incur charges for both. **Conversation branches** lets you fork from earlier messages without replacing the original thread.

The chat's right-side menu shows the branch, current commit, and working-tree changes for that chat's directory. Chats sharing a worktree share its changes. Open **Commit** to review and stage files, commit, fetch or push to `origin`, or pull from the tracked branch (fast-forward only).

To see GitHub pull request status in Shob, install [GitHub CLI](https://cli.github.com/) and run `gh auth login`. Shob automatically links a new PR to its chat when you create it from the chat menu or when the chat's shell tool successfully runs `gh pr create`. It also discovers PRs created elsewhere when only one chat is associated with the PR's branch or worktree. Shob looks up the pushed branch on `origin`, using `upstream` as the base repository for a configured fork.

If several chats share a branch, use **Link pull request** in the chat menu or the sidebar row's context menu to choose the owner by URL or PR number. **Unlink** removes the association without closing the PR. Linked PRs survive restarts and update automatically, even after you switch branches.

**Clear saved sessions & history** leaves live shells open but pauses workspace and scrollback saves until you restart Shob. Settings are kept.

Browser runs on x64 and ARM64 Linux, macOS, and Windows. The address bar opens HTTP and HTTPS URLs, including local development servers, and sends keywords to Google Search. At desktop startup, Shob installs the verified OpenCode Rune engine approved for this Shob release in the background (about 134–157 MB on first install). Chromium only starts when needed. **Settings → Browser** shows progress. Interrupted downloads resume automatically. If setup fails, opening a page retries it. Shob updates that use the same Chromium runtime need only the smaller browser wrapper. Shob removes superseded split installations once they are no longer in use.

On Linux, install `bubblewrap` and enable unprivileged user namespaces: Shob isolates the browser from your home directory and desktop session. Windows may require the [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist). Shob caps Browser frames at roughly two megapixels; pages can look softer in large panes. Your tabs and site data restore; back/forward history does not.

Use **Browser menu → Unload background tabs** to free memory. Shob keeps the URLs and reloads each tab when selected. Unsaved edits, playback position and page history are lost. The current tab, tabs playing audio, loading pages and shared agent tabs stay open.

If YouTube stops with “Something went wrong” or another site rejects embedded playback, use **Open in default browser** beside the address bar. This opens the page URL, not your Shob sign-in or playback position.

On Linux, Browser audio plays through PulseAudio or PipeWire’s PulseAudio compatibility service. The Linux sandbox can play sound but cannot record from your microphone or system audio.

On Linux, open **System monitor** at the bottom of the sidebar to adjust **Shob volume**. Drag the slider or use **−** and **+** for 5% steps. The level is saved and applies to playing Browser tabs and video previews, and to new alerts and Read aloud sessions. For Browser audio, 75% plays at the original level and 100% (the default) boosts quieter audio by up to 6 dB while limiting peaks. At 0% Shob is muted. Other apps, terminal commands and the desktop mixer are unchanged.

To install the shared Chromium engine without opening the panel, run `shob browser install` (or `cargo run --locked -- browser install` from source). On Linux and Windows, Shob skips unused Chromium interface language packs without changing which languages websites can display. To see Chromium’s terminal logs, start Shob with `SHOB_DIAGNOSTICS=1`.

### Images and videos in agent chat

Ask the agent to show a picture, compare screenshots, or embed a clip. A single Markdown image gets its own card. Put images on consecutive lines for a two-column grid, or leave a blank line between them for separate cards. Use the same syntax for videos:

```markdown
![Before](screens/before.png)
![After](screens/after.png)

![Walkthrough](demo.webm "poster:screens/cover.jpg")
```

Images appear while the reply streams. Paths resolve from the pane’s working directory. Remote images and video thumbnails load when displayed. YouTube, Vimeo and Dailymotion links get automatic thumbnails. For local files and direct HTTP(S) videos, use the optional `poster:` title above to supply a still.

Click an image or video to open a larger preview that fits the window. **Esc**, the close button, or a click outside the preview closes it and stops playback. Videos use the shared Chromium engine. Use the external-link button in the preview if the host blocks embedding or Chromium lacks the codec. Replies save the source links, not copies of the media or playback position.

### Charts and diagrams

Desktop agent chat renders supported `shob-chart` blocks as interactive charts and `carousel` blocks as Markdown slides separated by `<!-- slide -->` on its own line. The source is saved with the reply; chart and slide selections are temporary. Fenced `mermaid` blocks show simple layered flowcharts and sequence diagrams inline, with options to expand the diagram or copy its source. Use `&` to group branches, for example `A & B --> Hub --> C & D` under `flowchart TD`. Rendering is local, without JavaScript. Unsupported diagrams remain readable as source.

The built-in desktop agent can edit by line against a complete file read. If the file changed since that read, the agent must read it again. When a language server is already running for the project, successful file edits can report new diagnostics. No diagnostics is not proof that the code passes tests.

### Sidebar

Choose a layout in **Settings → Sidebar**:

- **Inbox** shows active threads together, with working threads on a separate shelf.
- **Project folders** groups threads by project. Enable **Multi-line folder rows** to show Git branches.
- **Project rail** shows project icons on the left. Select an icon to return to that project's last session or use **+** to add a project. Search still covers all projects.

In Inbox and Project folders, Shift-click projects in the project filter to combine scopes. Ctrl/Cmd-click threads to select multiple rows; Shift-click extends the selection. Drag or right-click to act on the selection. Archived threads can be restored from Settings.

**New thread** (`Ctrl/Cmd+N`) and **New session** open the same picker in every layout. The rail preselects the active project. A folder's **+** or **New thread** menu item preselects that folder. Press Enter to confirm, choose another project, or press Escape to cancel. Choose **No project** (shortcut: `Ctrl+Alt+N`, or `Cmd+Option+N` on macOS) to start a chat without opening a folder.

Choose **Terminal** in the same picker to open a standalone shell as a sidebar session, not as a tab in the right panel. It starts in the current project's folder, or in its own working directory under `scratch/` in the Shob data directory if no project is active. Projectless chats also get their own scratch directories. The terminal session restores like other workspace sessions; the shell process does not survive a restart.

`Ctrl/Cmd+Shift+N` or Shift-clicking **New thread** opens the picker with the current project selected. `Ctrl/Cmd+K` searches titles and saved conversation messages, and `Ctrl/Cmd+B` toggles the sidebar. Use `F6` to move between the sidebar and workspace. Double-click the resize edge to reset its width. Labels, ordering, and shelf state survive restart; the current multi-selection does not.

Desktop screen readers can find, focus, and open sidebar sessions. Each session exposes its title and agent status without the changing elapsed-time label.

In the **New thread** picker, choose **Create bot** below **No project**. The bot’s projectless chat can be renamed independently of the bot profile and follows the same drag ordering, pins, and shelves as other threads. Profiles are saved in `workspace.json`; chats follow the session and history restore settings. Editing instructions applies to the next turn. Deleting a bot also deletes its dedicated chat.

### Thread collaboration

Ask a built-in agent to start a separate thread, delegate a task to another model, or send a result to an existing thread in the same project. Choose a worktree for independent edits; it starts from a commit, not your uncommitted changes. Delegation passes the task and any explicitly selected context, not the whole conversation. The child has its own composer, and its approvals are also available in the parent. Stopping the parent stops its delegated work, not independent threads.

A delegate can wait on an active or waiting sibling created by the same parent. Use `after` on `shob_thread create`, or `shob thread create TITLE PROMPT --delegate --after THREAD` from a Shob terminal. The successor starts after its prerequisite ends normally with an answer. A failure, stop, or restart leaves the task in a paused queue for manual review. Dependencies control launch order only: they don’t pass results or merge files, and `--after` can’t be combined with `--worktree`.

Saved threads created by an agent appear under **Active** in the left sidebar, even while working. A worker started by a runtime tool or extension is not a saved Shob thread. If a project filter hides a thread, use **⋯ → Collaborate → Related threads** beside the parent’s title or switch the sidebar to that project.

Open **⋯ → Collaborate** beside the conversation title to create a **New linked thread** without asking a model, copy an `@thread:` reference, fork with recent conversation context, open a side chat, or put the latest reply into another chat's draft without sending it. Saved threads keep their links, model choices, and workspace on relaunch. Interrupted work is not replayed automatically.

On Linux and macOS, agents in a Shob terminal can use `shob thread --help` to launch, read, message, and manage local threads in the same project. Terminal requests run at **Ask for approval** or lower authority; they cannot control a thread with broader permissions. This does not expose your workspace over the network.

To bring back committed worker changes, run `shob worktree review WORKER_DIR` from the target checkout. After reviewing the changes, run `shob worktree integrate WORKER_DIR TARGET_REF BASE TIP` with the ref and full commit IDs from the review. Both checkouts must be clean and belong to the same Git repository. Don’t run other Git writes in either checkout during integration. Shob refuses changed refs, diverged history, or an interrupted Git operation. It only fast-forwards: it doesn’t stash, resolve conflicts, or delete the worker checkout.

### Themes

Shob uses **Inter** for the interface and chat, and **OpenMono** for code, diffs and terminal text by default. Both fonts are bundled. Saved font choices take precedence.

Open **Settings → Appearance** to choose a color mode and theme, adjust the accent, background and foreground, and set the font for menus and controls. The font selection doesn't change terminal text. The download and copy buttons beside **Theme** export only appearance settings as JSON.

Expand **Appearance → Advanced** to set interface, chat and code fonts, sizes and styles. Press Enter or leave a size field to apply it. Terminal text is independent. You can also adjust contrast, widen chats, show +/− diff markers or turn off pointer cursors. **Reduce motion** keeps animated clouds still and reduces interface animations. **System** uses the desktop preference at launch.

Turn on **Separate light and dark modes** to choose different palettes and fonts for each mode. Switch color mode to edit the other one. Turning it off shares the current palette and fonts. Color overrides always stay specific to light or dark mode.

Choose **Settings → Appearance → Advanced → Customize colors** to edit General, Chat, Sidebar, Terminal and Status colors or restore appearance defaults. Click a color to pick a swatch or enter a hex value and press Enter. Use **Reload theme** after editing `settings.json`.

**Reset** removes one override. **Reset light colors** or **Reset dark colors** clears all overrides for that mode, including terminal colors. **Restore appearance defaults** clears both modes, selects Shob, restores system mode and the default fonts, turns shaders off, and clears the wallpaper selection. Both bulk resets ask for confirmation.

Customize `theme_colors.dark.style` and `theme_colors.light.style` separately. For example, add `"primary": "#ff00ff"` to change buttons, active controls, focus rings, links and the terminal cursor together. Other shared colors are `secondary`, `background`, `surface`, `text`, `muted`, `border`, `success`, `warning` and `danger`. Use `#RRGGBB` or `#RRGGBBAA`; terminal colors must be opaque.

A specific edit such as `ring`, `sidebar.bg`, `card.bg` or `terminal.cursor` takes precedence over its inherited color. Unchanged generated entries don't pin colors. Delete a custom entry to inherit again. Custom colors survive switching palettes.

Shob preserves JSONC comments and reads the latest saved overrides when you change appearance or palette. If a recognized color is invalid, **Reload theme** reports what to fix and leaves the active theme in place. For more control, use roles such as `primary.btn.pressed`, `link.hover`, `scrollbar.thumb`, `terminal.scrollbar`, `switch.thumb.off`, and `welcome.ink`. Programs in the terminal can still emit their own colors.

Press **Ctrl+Shift+X** (**Cmd+Shift+X** on macOS), or run **Toggle theme switcher** from the command palette. **←** and **→** immediately apply the previous or next theme and its randomly paired wallpaper. **R** changes only the wallpaper. Press the same shortcut again or **Esc** to close the switcher and keep the current selection. The shortcut can be remapped in **Keyboard shortcuts**.

### New chat background

Open **Settings → Appearance → Wallpapers** to choose a built-in image, or switch to the **Wallpaper options** tab and choose **Upload image…** to use your own. The gallery loads previews from GitHub; Shob downloads a full-size wallpaper only when you use it on the new chat screen. Downloaded images are cached for offline use, and custom uploads stay local. Wallpapers are still images, even when the source is animated. They don't appear in conversations or terminals. Choose **No wallpaper** to clear the selection.

**Match wallpaper colors**, at the bottom of the **Wallpaper options** tab, is on by default. It tints the title bar, sidebar, and composer when a wallpaper is visible on the new chat screen. Your normal theme returns when the conversation starts.

Choose **Use current desktop wallpaper** to copy your desktop's static image into Shob. You can refresh that copy anytime without replacing your custom upload. **Set as desktop wallpaper** applies the selected Shob image to your device's desktop, not the lock screen. On Linux, reading the current image is supported on KDE Plasma, GNOME, Cinnamon, MATE, and Xfce. Other desktops can apply images if they provide the wallpaper portal; upload an image manually if your desktop doesn't expose its current wallpaper.

With no wallpaper selected, **Settings → Appearance → Visual style → Shader** can show **Dithered clouds** or **Animated clouds** on the new chat screen. Animated clouds pause when the window is inactive.

### Keyboard shortcuts

Open **Settings → Keyboard shortcuts** to search and rebind desktop commands for threads, panes, agent chat, the prompt, files, and the terminal. Click a binding and press a key to record it. Use **+** to add another stroke (up to four), **Unbind** to disable a command, or **Reset** to restore its default. The command palette (`Ctrl+Shift+P`, or `Cmd+Shift+P` on macOS) runs available commands even when they have no shortcut.

**New Terminal** (`Ctrl+Shift+T`, or `Cmd+Shift+T` on macOS) opens a separate terminal tab at the active project's root. If no project is active, choose a project or a scratch terminal. The folder badge in the terminal input bar switches to an existing terminal in another project, or opens one there if needed. Your original shell stays open. Use **New Tool Panel Terminal** to add a terminal beside the current chat instead.

You can also set `keybinds` in Shob’s `settings.json` and choose **Reload from file** in Keyboard shortcuts:

```jsonc
"keybinds": {
  "prompt.submit": "mod+enter",
  "pane.splitRight": "mod+; right, f8",
  "terminal.copy": "none"
}
```

`mod` is Command on macOS and Control elsewhere. `+` combines modifiers with a key, spaces separate consecutive strokes, commas separate alternatives, and `none` unbinds an action. Use `comma` or `plus` to bind those literal keys. Shortcuts apply only in their relevant views; ordinary editor input and shell commands keep their own key handling.

## Getting Started

Download Shob from [GitHub Releases](https://github.com/olovalabs/shob/releases) or build it from source. New macOS downloads are Apple Silicon only; Intel Mac users can build from source.

On launch, supported official desktop builds check for a stable update and download it in the background. Watch the progress beside the right-panel button, then choose **Restart to update** when you’re ready to close your running terminals. Shob never restarts itself automatically. You can also check manually in **Settings → Updates**, including from source builds. From your shell, run `shob update --check` to check without installing, or exit Shob and run `shob update` to install. Portable x64 and ARM64 builds on Linux and Windows, Apple Silicon builds on macOS, and Linux x64 AppImages use verified binary deltas when available and fall back to the full package. Windows x64 MSI installs upgrade through Windows Installer. Update Linux DEB, RPM, and Arch installs through their package manager.

If your current release predates the updater, install the first release that includes it using your usual installation method.

With `shob` on your `PATH`, run `shob` to open the desktop workspace. Use `/auth` in native chat to connect a provider. `shob --help` lists Shob’s desktop and integration commands. To use a standalone terminal agent, install it separately and run it in a terminal pane.

### Install count and daily launch statistics

By default, Shob sends a random local install ID to `telemetry.peermeld.com` once on desktop launch and retries on later launches until acknowledged. This counts installs, not people. The server retains a keyed digest and first registration day, not the raw ID, and uses the source IP for rate limiting. Scratch launches with `SHOB_DISABLE_RESTORE=1` send nothing.

Daily launch statistics are on by default. To opt out, set `"share_launch_stats": false` in `settings.json` before the next launch. This does not affect the install count.

The first successful report each UTC day sends the same ID, OS family, CPU architecture, Shob version, theme preference, GUI startup-to-workspace-load time range, restore setting, saved project/tab/pane count ranges, split presence and pane modes (terminal/chat/both/neither). It does not track sessions left running or collect providers, models, agent names, paths, commands or conversations. These reports are pseudonymous, linked by install digest for up to 30 days. The private dashboard hides launch groups below 10 installs.

### npm launcher

The launcher in [`cli/`](../cli/) requires Node.js 22 or later. It downloads and verifies the
latest Shob binary from GitHub Releases on first run. It supports x64 and ARM64 on
Linux (glibc) and Windows, and native ARM64 Node.js on Apple Silicon Macs.

Run:

```sh
npx shob-code                     # Try the desktop app
npm install -g shob-code
shob                              # Open the desktop app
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

Install [Rust](https://www.rust-lang.org/tools/install) 1.97 or newer through rustup, CMake, and Ninja. Use native builds for your CPU. On macOS install Xcode Command Line Tools; on Windows install MSVC with the C++ desktop workload.

For native Windows ARM64 builds, install the x64 MSVC build tools and run `rustup target add x86_64-pc-windows-msvc` as well.

**Linux dependencies (Ubuntu/Debian)**

```bash
sudo apt install -y build-essential clang libclang-dev cmake ninja-build pkg-config \
  libasound2-dev libfontconfig1-dev libfreetype-dev libssl-dev libvulkan1 \
  libwayland-dev libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev
```

### Installation

Clone the repository:

```bash
git clone https://github.com/olovalabs/shob.git
cd shob
target=$(rustc --print host-tuple)
cargo build --locked --release --manifest-path tools/rust-agent/Cargo.toml \
  --target "$target" --target-dir "$PWD/target/agent-build"
mkdir -p "target/shob-desktop/$target"
worker=shob-rust-agent
case "$target" in *-windows-*) worker="$worker.exe"; esac
cp "target/agent-build/$target/release/$worker" "target/shob-desktop/$target/$worker"
cargo run --locked
```

Rebuild and copy the worker after changing `tools/rust-agent/` or cleaning `target/`. Cargo embeds the worker. `cargo run` opens the desktop app.

For static analysis without building the desktop worker, prefix `cargo check` or `cargo clippy` with `SHOB_CHECK_ONLY=1`. Leave it unset for running, testing, and packaging Shob. Release builds reject this setting.

For an optimized release build:

```bash
cargo build --release
```

The default build includes common syntax highlighters. For C++, C#, Scala, SQL, and Swift highlighting in files, diffs, and chat code blocks, build with `cargo build --release --features full-highlighting`. Without those grammars, code displays as plain text.

Files and diffs larger than 256 KiB skip syntax highlighting. You can still edit files up to 1 MiB. Switching away from an editor frees its syntax tree, not its draft or cursor position. Highlighting resumes in the background when you return.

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

If a native chat is interrupted, Shob keeps the partial reply and, with agent history enabled, makes the last request available through **Restore prompt as draft** after reopening. Recovery saves up to 64 KiB of text, not attachments. Restoring a draft does not send it. Check which tool actions already ran before sending the draft. **Context → Overview** shows the turn status, follow-up queue, and available recovery drafts.

Turn on **Settings → ACP Agents → Show ACP agents in model picker**. Shob detects **OpenCode**, **Antigravity CLI** (`agy` 1.5.0+), **Cursor**, **Devin**, **Grok**, **Factory Droid**, **Oh My Pi**, **Kiro CLI**, **Muse Code**, and **fx** (`fx` 0.0.13+). **Pi** uses the installed `pi` CLI and Shob’s approval hook; update Pi if it can’t load the hook. The `pi-acp` fallback follows the adapter’s own approval behavior. **Codex** and **Claude Code** require `codex-acp` and `claude-agent-acp`.

- Under **Not installed**, search the [ACP Registry](https://agentclientprotocol.com/get-started/registry) or choose **See more**. Choose **Install** for a compatible agent. Only install agents you trust: installers and agents run with your account’s permissions. Shob checks published SHA-256 digests for binary downloads. Package-based agents need npm or uv. Sign in with the agent’s own CLI or configure its environment.
- Progress appears on the agent’s row. Downloads show the percentage transferred, or MiB if the size is unknown. npm and uv percentages track completed installation stages, not bytes. Hover **Retry** for the failure reason.
- Shob makes managed commands available in its terminals without replacing existing commands. On Linux and macOS, other shells can use them when `~/.local/bin` is on `PATH`. For Cline, choose **Sign in** or run `cline auth`, complete authentication, then **Rescan**.
- On Linux and macOS (x86-64 or ARM64), **Install** for **fx** downloads the official release from `releases.fx.sh` into Shob without changing your shell settings. Choose **Installed → fx → ⋯ → Manage sign-in**, run the command, then **Rescan**. Use **Updates** for new versions.
- **Custom command** accepts an executable name or absolute path, literal arguments such as `["acp", "--profile", "work"]`, and environment overrides such as `{"PROFILE":"work"}`. No shell expansion. Values are stored in plain text in `acp-instances.json` alongside settings. Prefer the CLI’s credential store for secrets.
- Under **Installed**, open **⋯** and choose **Duplicate** or **Add instance** for another account. Set the agent’s profile arguments or environment to separate credentials; a new display name alone doesn’t change the CLI login. **Remove** deletes the instance configuration, not its executable.
- Opening ACP settings checks for updates. **Updates** upgrades registry instances and verified global npm installations on request. Changing a managed command or its arguments switches it to manual updates. Other installations use their original installer.

The model picker lists the models each agent exposes for the current pane’s working directory, or **Use agent default** if it exposes no models. Shob reuses the last check when you reopen the picker in the same folder and keeps the selected agent’s initialized session warm. After installing a CLI or changing accounts, use **Rescan**. For detected agents, choose **Manage sign-in** to run the CLI’s sign-in command. In Pi and Oh My Pi, use `/login` inside the CLI. **Usage** shows reported workspace context usage and, when requested, account limits from the local Codex CLI.

ACP tool approvals follow Shob’s current mode. **Full access** grants one-time approvals; **Approve for me** grants requests marked as reads or searches and asks for other actions; **Ask for approval** shows each request. For ACP adapters, these modes only cover approval requests the adapter sends to Shob. They are not a sandbox and do not override CLI restrictions. Antigravity CLI and other ACP agents that advertise a reversible Plan Mode support Shob’s `/plan` and plan approval. ACP agents that advertise HTTP MCP can use the Browser pane automatically. Browser access expires at the end of each turn and is not available during Plan Mode.

An ACP reply is complete only when the adapter reports `end_turn`. If it reports `max_tokens` or another incomplete stop, Shob shows the reason, pauses queued follow-ups and leaves dependent work on hold. Partial text is not an approvable plan.

Click the model pill in the composer to browse or search models. A blue slider beside a model means Shob has confirmed adjustable reasoning. Drag the slider below the model list or click a level. Shob remembers the choice per pane and model and applies it before the next prompt.

With ACP enabled, Shob checks the selected agent’s reasoning options when you return to its chat. Some agents only report options after you select a model. The slider shows the levels the agent offers, including Auto and Persistent when available in Oh My Pi.

The Context panel shows usage reported by the CLI; fields the CLI doesn’t report stay blank. ACP cost, when reported, covers the CLI session, not earlier sessions in the saved transcript. Shob saves the transcript and selected model; after a restart it gives a new ACP session recent context from the saved transcript rather than reopening the CLI’s session.

The usage line shows conversation totals as the provider reports them: **↑** uncached input, **↓** output, **R** cache reads, **W** cache writes, **CH** cache hit rate, and estimated USD cost. Cache hit rate is reads divided by all prompt tokens (input + reads + writes). Hover for exact counts and reasoning tokens when available. Some providers only send counts when a response finishes.

The **Context** surface is available before the first reply. The context ring appears when a model first reports tokens used, even before the turn ends. Click the ring to inspect usage, context categories, estimated transcript sizes, output rate, cache hits and per-model costs. Unavailable values show as `—`. Inspect raw transcript records or export the conversation as JSON or offline HTML. Exports may contain private prompts and tool output.

Ask naturally in Agent chat, for example `Open http://localhost:3000 and check that the sign-in form renders`. The agent can use the built-in Browser when needed outside Plan Mode. `@browser` is optional. **Browser actions, including clicks and form submissions, run without Shob confirmation** even in **Ask for approval** mode. Other tools, including the shell, still follow the chat's approval mode. External adapters may enforce their own permissions.

Tabs marked with the robot icon are shared. You can click, scroll, type, and navigate there without disconnecting the agent. Anything you enter or sign into in a shared tab is available to the agent. Tabs you open separately and their saved sign-ins stay private. Switching tabs or hiding the Browser interrupts the current action. You can return to the shared tab and ask the agent to continue. Shared tabs are not restored after restarting Shob.

For example, try `@browser Replace the search box contents with "Rust", wait for Search to become enabled, then click it and check the results`. The agent can identify visible controls by role and name, inspect states such as checked or expanded, and wait for a CSS selector to become visible, hidden, or enabled. If names repeat, the agent can use a selector or screen position instead.

A separate pointer shows where the agent is working and labels the action without displaying typed text. It disappears after a short pause and never moves your desktop cursor. The agent can double-click, right-click for page menus, drag between points or controls, scroll inside a panel, use keyboard shortcuts, and choose an option from a single-select dropdown.

On platforms without the Browser pane, **Settings → Browser → Install browser** offers the separate `agent-browser` helper where supported. It downloads Chrome for Testing; removing the helper leaves the shared Chrome installation intact.

Shob shows the first prompt as the thread title right away. For unnamed native chats, it sends up to 2,000 characters of that prompt to the same provider in the background for a shorter title. This can incur model charges. If generation fails, the prompt title stays. ACP chats use the agent’s title when available. Rename a thread to keep your own title, or choose **⋯ → Regenerate title** in a native chat.

While reasoning streams, chat shows a fixed-height preview of the newest text. Expand the Thinking row to read more; after streaming, Thought folds back down and can be reopened. If an unfinished Markdown block exceeds 8 KiB, chat temporarily shows its latest 8 KiB as plain text; copying keeps the full message, and full Markdown returns when the message finishes.

For an OpenAI-compatible Chat Completions service, choose **OpenAI-compatible API** in `/auth`. Enter a unique provider ID, display name, base URL (including `/v1` if required), API key, and comma-separated model IDs. The provider and models are saved for future sessions; keys use the same credential store as other providers.

Enable **Reasoning levels** for models that accept effort controls. Select only the supported levels and enter the API value for each, such as mapping Max to a gateway-specific value. OpenAI is the default request format; use the gateway's reasoning format if its request uses a different structure. Enable **Image** for vision models. For an existing provider, use **Edit model capabilities** in its authentication page. These settings update the named models without changing the API key or endpoint.

The editor shortcut opens the last editor you chose. If you haven’t chosen one, Shob uses the first supported editor it finds on your PATH.

Project scripts are saved per project in `settings.json` and run in a new terminal tab using the project directory.

### Shob native chat

The bundled Shob runtime provides models, tools, prompts, skills, extensions and MCP. New profiles use `~/.shob/agent`. Set `SHOB_CODING_AGENT_DIR` to use another agent directory, `SHOB_PROFILE` to select a named profile, or `SHOB_CONFIG_DIR` to select another configuration root. Shob continues to read existing profiles and the previous override for upgrades. Start a new chat after changing the configuration. Extensions that require a standalone terminal UI are not supported.

For the native **Antigravity CLI** provider, place the authorized Google desktop OAuth client JSON in `~/.shob/agent/antigravity-cli-oauth.json` (or your configured agent directory). It must contain `installed.client_id` and `installed.client_secret` for the same client used by `agy`. Keep it private and outside your project. Sign-in and token refresh require this file. If you don’t have that client configuration, use your installed Antigravity CLI through ACP instead.

Only load extensions you trust. Shob checks tool calls and handles confirm, select, input, editor and form dialogs, but extensions run with your account’s permissions outside the approval gate. Forms use desktop controls, without scripts or external resources. Shob rejects forms over 512 KiB, 128 fields or 512 choices.

Use `/thinking inherit` for the runtime’s default reasoning effort, or choose a level offered by the model. When available, `/thinking auto` lets the runtime choose per prompt. Existing saved project notes remain on disk.

Type `/` in chat to browse commands. Use `/model` or `/login` with an optional search term, `/hotkeys` to edit shortcuts, `/resume` to search threads, and `/context` to open the context panel. `/export` offers JSON or offline HTML. During a native turn, `/steer message` guides the current run, `/follow-up message` waits for it to finish, and `/stop` cancels it and pauses the queue.

### Undo, redo and selective rollback

In an idle native chat, hover over or right-click a prompt. Choose **Undo** on the latest prompt or **Revert to here** on an earlier one. If files will change, review the list before confirming. Shob opens a linked thread just before that prompt and puts it back in the composer for editing. The original conversation stays intact. Choose **Fork from here** instead to start from that prompt without changing any files.

Before sending another prompt, choose **Undo** on the **Rewound** notification or **Redo** in the composer to restore the files and return to the original thread. The command palette also offers **Undo last prompt** and **Redo reverted prompts**, or type `/undo` and `/redo`.

File changes affect all chats sharing the working folder. Only supported writes recorded in the agent’s edit journal can be reversed. Shell effects, Git operations and other unrecorded changes are not restored. Shob refuses conflicting edits rather than overwriting newer work. To restore only particular files or hunks without changing the conversation, open **Context → Tools → Changes**.

### Native chat commands

Use `/compact` between turns in an active native conversation to summarize older model context without removing the visible transcript. Add instructions such as `/compact keep file paths and test failures`. This can incur model usage and is unavailable for ACP agents.

Use `/review` for a code review. Select a finding to open its source or draft a fix. `/annotate code-review` opens the project diff for line comments; `/annotate message` lets you quote a line of the last completed answer. Review the resulting draft before sending it.

`/advisor configure` opens advisor preferences. `/advisor status` shows the current setup and `/advisor dump` shows its transcript. `/vibe <task>` puts the agent in charge of directing workers. Check with `/vibe status` and stop the workers with `/vibe off`. Leave Plan mode and clear any active goal before entering Vibe.

Open `/security` to inspect scan history, review findings or cancel a running scan. Scans must be enabled in the runtime configuration.

Use `/share` to review and upload an encrypted snapshot, or `/collab` to manage a live session. `/collab view` allows watching; `/collab interactive` also lets guests propose prompts for your approval. Treat links as sensitive: anyone with the link can read shared content. `/collab stop` closes the room, not previously shared snapshots.

Use `/pin` or `/unpin` for sidebar pins, `/rename` to edit a thread title, `/retry` to reopen interrupted work, and `/move` to choose a working folder. In native chat `/fork` and `/btw` open related threads with recent context, not a copy of the entire runtime session tree.

Use `/tools`, `/session`, `/jobs`, `/usage`, `/todo`, `/plugins`, and `/mcp help` for native session controls. `/reload` (or `/refresh`) replaces `/reload-plugins` and applies context changes immediately. Add `tree` to include live subagents or `keep` to defer changes until the prompt cache refreshes. Start a new chat to reload extension hooks and tools.

The checklist above the input shows completed steps and highlights the current task. In the chat transcript, **Subagents** shows up to three active workers at the point where they were launched. Click **expand** or the group heading to see the rest, including finished workers. `Alt+A` toggles the latest expandable group.

Select a worker to open its own tab in the right panel. Drag the divider to resize the two chats. Each worker has a separate draft; switching tabs leaves the parent input untouched. With agent history enabled, open tabs and drafts return on restart. Opening a worker tab reconnects to the saved native session automatically without sending the draft. If the connection fails, select **Retry** in the composer. Closing a tab does not stop the worker.

Expand an **Eval** result to inspect cell progress, nested operations, tables and JSON. Advisor notes and triggered stream rules appear in the transcript. An advisor blocker is feedback for the agent, not a request for your permission.

Extensions can show text widgets above or below the composer. When an extension suggests a draft, choose **Insert** to add it at the cursor or **Dismiss** to keep your draft unchanged. Neither sends a message. Widgets and suggestions belong to the live session and clear when its worker closes.

Shob automatically prepares the focused new native chat in every project. Extensions and MCP servers can start before you send a message, so open chats only in projects you trust. Shob discards the unused worker after two minutes without input. On Linux x86-64, Shob also loads the runtime for saved chats without opening the session until you send a message.

In native chat, Bash and PowerShell tool calls default to a 10-minute timeout unless the call specifies one. Use a terminal pane for persistent servers. **Stop** also cancels a pending provider retry. After a failure, **Retry** resends the request; once a tool has started, **Resume** asks the agent to inspect prior work before continuing. Neither action runs automatically. Image retries are kept in memory for the failed turn only and require the same model.

While Shob is working in native chat, use `/follow-up your message` to queue one plain-text message after the current work. Shob keeps its normal editable queue for other messages. A native follow-up that cannot be confirmed returns as a paused draft rather than being resent automatically.

Use `/queue`, `->` or `=>` followed by plain text or a sequential list (`1.`, `2.` on separate lines) for the editable queue. Idle chats start the first item immediately. Alt+Up or Shift+Up returns the last local item to the composer. Queue lists accept up to 16 messages and 64 KiB in total, without attachments or slash commands.

`/switch` opens a chat-only model picker; `/model` changes the shared default. `/quick` toggles reduced reasoning without changing the service tier. In connected native chat the model picker shows whether Fast is available or in use. `/fast`, `/ultrafast` and `/slow` request provider service tiers; support and billing depend on the model.

Use `/manage` to open native agent controls. Its tabs cover memory, skills, MCP, runtime settings, plugins, checkpoints, usage, goals, voice and desktop access. Open a tab directly with `/runtime-settings`, `/plugins`, `/mcp`, `/history`, `/usage`, `/goal`, `/live`, or `/desktop`. From a disconnected chat, use **Refresh** to connect without sending a prompt.

**History** branches from a saved checkpoint into a separate native thread, leaving the original intact. The composer’s `/fork` still starts a related thread with a bounded reference to recent context. **Usage** shows the current session’s recorded costs and token counts; provider quota data has its own refresh and may be unavailable. **Runtime settings** edits supported runtime preferences, not Shob’s appearance, and never accepts credentials.

Native chat inherits the bundled Shob runtime defaults and reads existing global and project configuration automatically. `/settings` opens Shob’s desktop settings. Sign-ins stay under provider authentication.

### Skills

Open **Settings → Skills** to see the skills available for the current directory. Add skills to the runtime’s configuration or Shob’s skills directory, then invoke one with `/skill:<name>` followed by your request.

### Plan Mode

In native Agent chat, choose **Plan Mode** from the `/` menu before describing the task. The agent can read and search files and ask questions, but it cannot edit files or run shell commands while planning. Open the resulting **Plan** card to read the full proposal in the right panel. **Yes, implement this plan** starts a new turn with your normal permissions; submitting feedback stays in Plan Mode, and **Skip** dismisses the approval without running anything. Plans are restored with agent history. Terminal-based agents do not use Shob’s Plan Mode.

### Agent Permissions

Native Agent chat remembers your last selected model and approval mode across tabs and restarts, even when session restore is off. They stay selected until you change them. Disconnecting a provider keeps the model selected; reconnect the provider or pick another model to use it again.

Native subagents use the parent chat’s approval mode. You can answer a subagent’s request while viewing its transcript. Allowing an exact action for one subagent does not approve it for its siblings. From the transcript you can steer a running worker or send a message to revive a parked one. Advisor transcripts are read-only.

With agent history enabled, reopening a chat restores the current and previous 8 MiB history segments together. Search covers both segments. Shob saves subagent launches, outcomes, and reports without recording every live progress update.

Desktop screen readers can read Shob’s approval prompts and choose **Deny**, **Allow once**, or **Allow exact action for this session** when offered. Terminal-based agents manage their own permissions independently.

### Desktop agent runtime

Shob bundles a Rust worker for desktop chat. No separate agent CLI, Bun, or Node installation is needed. Shob unpacks the worker under its data directory on first use. Existing transcripts remain visible; compatible Pi sessions can be imported when you resume a chat. If your model is unavailable, select a provider and sign in with `/auth`.

Desktop chat supports PNG and JPEG attachments, context compaction, desktop tool approvals, local skills, auxiliary model requests, and API keys. Browser sign-in is available for Anthropic, Codex, Gemini CLI, OpenRouter, GitHub Copilot, Kimi Code, Cursor, and GitLab Duo. Manage MCP servers in the chat's **Tools → Manage** panel. Connecting explicitly starts the server or opens a remote connection for that chat. Connected server tools are available to the model through `shob_mcp`, subject to chat tool permissions. To test a different Rust worker, set `SHOB_RUST_AGENT_WORKER` to its absolute path and use a scratch `SHOB_CODING_AGENT_DIR`.

To copy eligible credentials into a Rust configuration, run `shob import-agent-credentials /path/to/agent.db /path/to/native-agent-dir` before signing in. Add `--models /path/to/models.yml` to copy compatible desktop-created providers from the same source directory. The destination can be the old configuration directory, but must not contain `auth.json` or, if importing providers, `models.json`. To import sealed rows, add `--unlock-stdin` and supply the old runtime’s owner-exported master key on standard input, not as a command-line argument. The one-time import leaves source files untouched and skips disabled entries, unsupported definitions, and OAuth grants that cannot be used with the same provider and client. Sign in again with `/auth` for skipped providers.

For custom providers with the Rust worker, use Auto or OpenAI as the thinking format. Non-OpenAI thinking formats and vendor-specific Off modes aren't supported.

After moving to the Rust worker, sign in again with `/auth` for providers whose credentials could not be imported.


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

Settings are stored in your platform's configuration directory.

Use the minimap on the left edge of desktop agent chat to preview and jump between prompts.

For status diagnostics, `SHOB_STATUS_TRACE=1` logs state transitions and their
evidence. `SHOB_STATUS_DEBUG=1` logs every detection pass, including excerpts
from the terminal screen.

### Voice dictation and playback

**Read aloud** plays an agent answer locally. Linux needs `espeak-ng` on `PATH`; macOS and Windows use the system voice. Select the same control again to stop playback.

Download a model in **Settings → Voice → Models** and set it as the default to show the mic in the composer. **TinyASR** is available as 38 local language packs. Search by language (for example, **Bangla**, **Bengali**, or `bn`) and download the pack you need. Each pack is about 30–40 MB, plus a shared 2 MB voice-detection download. You can install several packs; transcription uses the one you set as default. A multilingual **Whisper** model is an option if you prefer a single download for many languages.

**Settings → Voice → Input Device** lets you follow the system default or save a specific microphone. Linux needs PipeWire’s `pw-record` and `pw-dump`. On macOS, allow microphone access when prompted. On Windows, GGUF models may need the [x64 Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist).

Some models download their engine on first use. Transcription runs locally and goes into the draft without sending it. Larger models need more RAM and may only add text after a pause.

For hands-free chat, select the **phone icon** in the agent composer and choose **Start call**. Shob transcribes speech on your device with the default model selected under **Settings → Voice → Models** and sends only the transcript to the current conversation. Pause to send, or select **Send now**. The microphone button mutes or unmutes your input; muting discards the utterance you haven’t sent to the agent. Shob reads the agent’s reply aloud with its built-in Heart v4 voice and pauses the mic during playback. **Interrupt** stops the reply; the red **End call** button stops listening and playback without deleting the conversation or cancelling an agent task already underway. If a tool needs approval, end the call and respond in chat. Playback is local with no Node.js installation; on Linux it uses PipeWire’s `pw-play`.

In **Settings → Voice → Cleanup**, choose **Install local cleanup** to download the optional engine and Hex’s 27 MB model. If you already have the model, **Install cleanup engine** reuses it. With **Clean** and an English-only speech model selected, Shob removes fillers, stutters, and self-corrections and formats spoken email addresses and times locally. If cleanup fails or the engine is unavailable, you still get the original transcript. **Off** keeps the files without using them; **Remove local cleanup** frees the space. For source builds, see [Installation](#installation).

If you choose a provider or ACP model for cleanup instead, Shob sends it the buffered transcript, not the audio. OpenCode, Shob native chat, and installed Oh My Pi run cleanup in a separate session with tools disabled. Choose a model that can run without extended reasoning.

To dictate into another app, record a shortcut in **Settings → Voice → Desktop**. While Shob is open, press it once to record and again to stop. Shob applies your cleanup settings, puts the transcript on the clipboard, and pastes into the focused app. On Linux and Windows, choose **Terminal (Ctrl+Shift+V)** if the target uses that shortcut. On macOS, grant Shob Accessibility access. On Wayland, install `wl-clipboard`, approve the shortcut when saving it, and approve keyboard access on the first paste. The compositor must support the Global Shortcuts and Remote Desktop portals and layer-shell overlays.

When a tray or menu-bar icon is available, closing the workspace window keeps Shob, its sessions, and desktop dictation running. Use **Open Shob** or **Quit Shob** from the icon. On Linux, launching Shob again from the applications menu or running `shob gui` brings the existing workspace forward. To turn off background operation, go to **Settings → Restore → Keep Shob running when the window closes**. This does not start Shob at login.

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
