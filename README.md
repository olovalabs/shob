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

[Download Shob](https://github.com/olovalabs/shob/releases) for Linux, macOS, or Windows. If you have Node.js 22 or later, you can also launch the desktop app with:

```sh
npx shob-code
```

With `shob` on your `PATH`, run `shob` for the terminal UI or `shob gui` for the desktop app. Use `/login` in the terminal UI or `/auth` in desktop chat to connect a model provider.

See the guide for [building from source](docs/guide.md#prerequisites), [connecting existing agents](docs/guide.md#connect-your-agents), and [configuration](docs/guide.md#configuration).

### Charts and diagrams

In desktop agent chat, ask for an inline stacked bar chart. For example: “Chart weekly merged PRs by model, with switches for PR count and lines added.” Shob renders `shob-chart` blocks as interactive cards, `mermaid` blocks as expandable diagrams, and `carousel` blocks as Markdown slides separated by `<!-- slide -->` on its own line. The source is saved with the reply; chart and carousel selections are temporary. Diagrams render locally without JavaScript, and unsupported Mermaid blocks remain readable as source.

### Browser

Open **Browser** from an agent thread’s right panel on Linux, macOS, or Windows. See the [Browser setup requirements](docs/guide.md#right-panel-and-git).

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

### Voice dictation

Download a model in **Settings → Voice → Models** and set it as the default to show the mic in the agent composer. **Settings → Voice → Input Device** lists connected microphones and updates when devices are plugged in or removed. **System Default** follows your OS; choosing a specific microphone saves that preference. If it disconnects, reconnect it or choose another input before recording.

**VoxNexus ASR English 24M** uses the local sherpa-onnx CPU runtime. Select **Setup** on its model card to open the gated Hugging Face model page and see your model directory. Accept the model terms there, install Python 3 and run `python -m pip install sherpa-onnx numpy huggingface_hub` (use `python3` on Linux/macOS). Sign in locally with `hf auth login`, then run:

```sh
hf download voxnexusai/VoxNexus-ASR-en-24M-v1 offline-int8/encoder.onnx offline-int8/decoder.onnx offline-int8/joiner.onnx offline-int8/tokens.txt offline-int8/SHA256SUMS --local-dir /path/to/speech-models/voxnexus-en-offline-int8
```

Replace the example directory with the parent of the `offline-int8` path shown in Settings. Verify the files against `SHA256SUMS`, reopen Voice settings, and set VoxNexus as the default. It transcribes after pauses, entirely locally. Commercial use requires registration under the model license. Powered by VoxNexus.

Voice dictation runs on Linux, macOS, and Windows. Linux needs PipeWire’s `pw-record` and `pw-dump` tools. On macOS, allow microphone access when prompted. Windows uses the GGUF models and may need the [x64 Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist).

The first use downloads the model’s local engine. Audio is transcribed locally, and text goes into the draft without sending it. Larger models need more RAM and may only add text after a pause. With **Transcript cleanup** enabled, the draft stays unchanged while you speak. After you press Stop, Shob sends only the buffered transcript to your chosen AI provider and inserts the finished rewrite once, without sending a chat message. If cleanup fails, Shob inserts the original transcript instead. Cleanup is off by default. With ACP agents enabled, OpenCode, native Pi, and Oh My Pi can also run cleanup in a separate session with tools disabled. Choose a model that can run without extended reasoning.

## Contributing

Read the [contributing guide](CONTRIBUTING.md) to get started or the [architecture overview](ARCHITECTURE.md) to see how Shob works.

## License

Shob’s original code is dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). Bundled Zed file icons and filename associations are [GPL-3.0-or-later](assets/zed_file_icons/NOTICE.md).
