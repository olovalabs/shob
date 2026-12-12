<p align="center">
  <img src="https://github.com/user-attachments/assets/1c94b251-14f3-4311-8c1b-fe04cff289fe" width="80" alt="Shob logo" />
</p>

<h1 align="center">Shob</h1>

<p align="center">A fast, native workspace for coding agents and terminals.</p>

<p align="center">
  <a href="https://github.com/olovalabs/shob/releases"><strong>Download</strong></a> ·
  <a href="docs/guide.md">User guide</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
  <img src="https://github.com/user-attachments/assets/0493d9f2-9a6a-4cde-9572-477047bff1c1" width="100%" alt="Shob desktop workspace" />
</p>

Run Claude Code, Codex, Pi, OpenCode, and other coding agents alongside Shob’s built-in chat. See which agents are working, waiting for you, or finished without checking every terminal.

## What you get

- **One workspace.** Organize sessions by project, split terminal panes, and switch between shells and chat.
- **Alerts when they matter.** Know when an agent needs input or finishes while you’re away.
- **Pick up where you left off.** Shob restores your layout, scrollback, drafts, and conversations.
- **Git and files built in.** Browse and edit project files, review diffs, and stage and commit changes.
- **Native performance.** Built with Rust and GPUI, with GPU-accelerated terminals.

## Install

[Download Shob](https://github.com/olovalabs/shob/releases) for Linux, macOS (Apple Silicon), or Windows. If you have Node.js 22 or later, you can also launch the desktop app with:

```sh
npx shob-code
```

With `shob` on your `PATH`, run `shob` for the terminal UI or `shob gui` for the desktop app. Use `/login` in the terminal UI or `/auth` in desktop chat to connect a model provider.

See the guide for [building from source](docs/guide.md#prerequisites), [connecting existing agents](docs/guide.md#connect-your-agents), and [configuration](docs/guide.md#configuration).

The embedded desktop agent can [navigate code, debug programs, verify fixes and recall project notes](docs/agent-workbench.md). Debuggers and language servers run locally with your permissions. Notes are stored in plain text; don’t save secrets.

### Agent content search

The agent’s `grep` tool requires [bgrep](https://blood-lang.org/bgrep). Install it on `PATH` or set `SHOB_BGREP_BIN` to its absolute path. From a source checkout, `python3 scripts/install-bgrep.py` verifies and installs bgrep 0.1.7 in `~/.local/bin`, which Shob also checks when launched from the desktop. Use `--baseline` on older x86-64 Linux CPUs. The installer requires curl and does not overwrite an existing binary.

### Charts and diagrams

In desktop agent chat, ask for an inline stacked bar chart. For example: “Chart weekly merged PRs by model, with switches for PR count and lines added.” Shob renders `shob-chart` blocks as interactive cards and `carousel` blocks as Markdown slides separated by `<!-- slide -->` on its own line. The source is saved with the reply; chart and carousel selections are temporary.

Simple Mermaid flowcharts and sequence diagrams in `mermaid` blocks open as expandable previews. Shob renders them locally without JavaScript. More complex diagrams, including loops and subgraphs, remain readable as source.

### Browser

Open **Browser** from an agent thread’s right panel on Linux, macOS, or Windows. See the [Browser setup requirements](docs/guide.md#right-panel-and-git).

Start a chat request with `@browser` to let the agent use the Browser pane for that turn. This also works with ACP agents that support HTTP MCP, including Antigravity CLI. `/plan` works with ACP agents that expose a reversible Plan Mode; leave Plan Mode before using `@browser`.

To install the shared Chromium engine without opening the panel, run
`shob browser install` (or `cargo run --locked -- browser install` from source).
Chromium's terminal logs are quiet by default. To see them when troubleshooting,
start Shob with `SHOB_DIAGNOSTICS=1`.

### Canvas

Open **Canvas** from an agent thread’s right panel, or start a chat request
with `@canvas`, for example `@canvas build an interactive checklist`. Chat
shows a generation card instead of streaming HTML, then previews the
artifact inline. Past artifacts can be reopened from their chat cards.
Canvas HTML, CSS, and JavaScript run in the same Chromium engine as Browser.
Frameworks such as React must be bundled locally; external requests aren’t
supported.

For multi-file artifacts, the agent can create a named folder under
`.shob/canvas/` in the active project. The folder needs an `index.html` and
local, relative asset URLs. The preview gets a private copy of the folder,
not access to the rest of the project. Bundles are limited to 128 MiB and
256 entries. The agent can use installed tools such as FFmpeg to generate
WebM clips under its normal tool permissions.

Canvas saves its source with the thread. Inline chat and the right panel
share one live Canvas preview. Temporary page state,
such as form values or JavaScript variables, resets when you reopen it. The
first non-empty Canvas may download the browser engine.

### Voice dictation and playback

**Read aloud** plays an agent answer locally. Linux needs `espeak-ng` on `PATH`; macOS and Windows use the system voice. Select the same control again to stop playback.

Download a model in **Settings → Voice → Models** and set it as the default to show the mic in the agent composer. **Settings → Voice → Input Device** lists connected microphones and updates when devices are plugged in or removed. **System Default** follows your OS; choosing a specific microphone saves that preference. If it disconnects, reconnect it or choose another input before recording.

Voice dictation runs on Linux, macOS, and Windows. Linux needs PipeWire’s `pw-record` and `pw-dump` tools. On macOS, allow microphone access when prompted. Windows uses the GGUF models and may need the [x64 Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist).

The first use downloads the speech model’s local engine. Audio is transcribed locally, and text goes into the draft without sending it. Larger models need more RAM and may only add text after a pause.

In **Settings → Voice → Cleanup**, choose **Install local cleanup** to download the optional engine and Hex’s 27 MB model. If you already have the model, **Install cleanup engine** reuses it. With **Clean** selected and an English-only speech model, Shob removes fillers, stutters, and self-corrections and formats spoken email addresses and times locally. No transcript goes to a provider. Without the engine or if cleanup fails, you still get the original transcript. Choose **Off** to keep the files without using them, or **Remove local cleanup** to free the space.

For [source builds](docs/guide.md#installation), set `SHOB_CLEANUP_WORKER` when building Shob to use a locally built cleanup engine.

You can still select a provider or ACP model instead. Shob sends that model the buffered transcript, not the audio, and inserts the result without sending a chat message. If cleanup fails, Shob inserts the original transcript. With ACP agents enabled, OpenCode, native Pi, and Oh My Pi run cleanup in a separate session with tools disabled. Choose a model that can run without extended reasoning.

To dictate into another app, go to **Settings → Voice → Desktop**, click **Record shortcut**, press a key combination (for example, `Ctrl+Alt+D`), and save it. While Shob is open, press it once to record and again to stop. Shob applies your Voice cleanup settings and pastes into the app that has focus when processing finishes. It places the latest transcript on the clipboard. On Linux and Windows, choose **Terminal (Ctrl+Shift+V)** if your target uses that shortcut instead of `Ctrl+V`. On macOS, grant Shob Accessibility access. On Wayland, install `wl-clipboard`, approve the desktop shortcut when you save it, and approve keyboard access on the first paste. Changing the shortcut may ask for approval again. The Desktop tab shows the active key and any recording or paste error. Wayland compositors must provide the Global Shortcuts and Remote Desktop portals and support layer-shell overlays.

When a menu-bar or system tray icon is available, closing the workspace window keeps Shob, its sessions, and desktop dictation running. Use **Open Shob** or **Quit Shob** from the icon. On KDE Wayland, closing removes the window from the taskbar and the window switcher. Other Linux desktops may keep a minimized taskbar entry. To turn this off, go to **Settings → Restore → Keep Shob running when the window closes**. This does not start Shob at login.

### Install count

On its first desktop launch, Shob sends a random local install ID to `telemetry.peermeld.com`. If the request fails, Shob retries on a later launch. After the server accepts it, Shob stops sending. This counts installs, not people; reinstalling only creates a new count if the local ID is lost. No usage or device details are collected, and the server uses the source IP only for rate limiting. Scratch development launches using `SHOB_DISABLE_RESTORE=1` do not register.

## Contributing

Read the [contributing guide](CONTRIBUTING.md) to get started or the [architecture overview](ARCHITECTURE.md) to see how Shob works.

On Linux and macOS, the agent runs simple literal `echo` and `printf` commands without spawning Bash when it can preserve their behavior. Set `SHOB_NATIVE_SHELL=0` to disable this fast path. It does not affect shells in terminal panes.

## License

Shob’s original code is dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). Bundled Zed file icons and filename associations are [GPL-3.0-or-later](assets/zed_file_icons/NOTICE.md).
