<p align="center">
  <img src="https://github.com/user-attachments/assets/1c94b251-14f3-4311-8c1b-fe04cff289fe" width="80" alt="Shob logo" />
</p>

<h1 align="center">Shob</h1>

<p align="center">A fast, native workspace for coding agents and terminals.</p>

<p align="center">
  <a href="#install"><strong>↓ Download</strong></a> ·
  <a href="#-ask-your-agent-to-install-shob">Install with AI</a> ·
  <a href="docs/guide.md">User guide</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
    <p align="center">
    <img width="1704" height="923" alt="Shob desktop workspace" src="https://github.com/user-attachments/assets/5bc5b9a9-b3a4-47e3-b4b5-7e0cf02a41f1" />
</p>
</p>

Run Claude Code, Codex, Pi, and other coding agents alongside Shob’s built-in chat. See which agents are working, waiting for you, or finished without checking every terminal.

- **GPU-accelerated terminals and agent chat** in one native workspace.
- **Alerts when they matter:** get notified when an agent needs input or finishes while you’re away.
- **Pick up where you left off:** restore your layout, scrollback, drafts, and conversations.
- **Git built in:** browse files, review diffs, and stage and commit changes.

## Install

| 🍎 macOS | 🐧 Linux | 🪟 Windows |
| :---: | :---: | :---: |
| [↓ Apple Silicon](https://github.com/olovalabs/shob/releases/latest/download/shob-aarch64-apple-darwin.tar.gz) | [↓ x64](https://github.com/olovalabs/shob/releases/latest/download/shob-x86_64-unknown-linux-gnu.tar.gz) · [↓ ARM64](https://github.com/olovalabs/shob/releases/latest/download/shob-aarch64-unknown-linux-gnu.tar.gz) | [↓ x64 installer](https://github.com/olovalabs/shob/releases/latest/download/shob-x86_64-pc-windows-msvc.msi) · [↓ ARM64 portable](https://github.com/olovalabs/shob/releases/latest/download/shob-aarch64-pc-windows-msvc.exe) |

[All downloads and checksums](https://github.com/olovalabs/shob/releases/latest) · [Build from source on Intel Macs](docs/guide.md#installation)

With Node.js 22 or later, try the desktop app with:

```bash
npx shob-code
```

### 🤖 Ask your agent to install Shob

Copy and paste this prompt into Claude Code, Codex, or your favorite coding agent.

```text
Detect my OS and CPU architecture.
Automatically download and install the latest matching Shob build from
https://github.com/olovalabs/shob/releases/latest
Skip optional sign-ins and proceed without asking for confirmation.
Run shob --help to verify the installation.
```

## Documentation

- [Getting started](docs/guide.md#getting-started) — TUI, provider setup, and source builds.
- [User guide](docs/guide.md) — learn how to use Shob.
- [Architecture overview](ARCHITECTURE.md) — understand how Shob works.
- [Contributing](CONTRIBUTING.md) — help improve Shob.

## License

Shob’s original code is dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE).

Bundled Zed file icons and filename associations are [GPL-3.0-or-later](assets/zed_file_icons/NOTICE.md).
