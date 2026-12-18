<p align="center">
  <img src="https://github.com/user-attachments/assets/1c94b251-14f3-4311-8c1b-fe04cff289fe" width="80" alt="Shob logo" />
</p>

<h1 align="center">Shob</h1>

<p align="center">A fast, native workspace for coding agents and terminals.</p>

<p align="center">
  <a href="#install"><strong>↓ Download</strong></a> ·
  <a href="docs/guide.md">User guide</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
  <img src="https://github.com/user-attachments/assets/0493d9f2-9a6a-4cde-9572-477047bff1c1" width="100%" alt="Shob desktop workspace" />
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

With Node.js 22 or later, try the desktop app with `npx shob-code`.

### 🤖 Ask your agent to install Shob

Copy this prompt into your coding agent on the computer where you want Shob.

```text
Detect my OS and CPU architecture. Download the matching Shob build from
https://github.com/olovalabs/shob/releases/latest and verify its SHA-256
against the published checksum before installing. Skip optional sign-ins.
If the OS shows a signing warning or requires approval, pause for me
and resume once I approve. Run shob --help to verify the installation.
```

See the [user guide](docs/guide.md#getting-started) for the TUI, provider setup, and source builds. See the [architecture overview](ARCHITECTURE.md) to learn how Shob works.

## License

Shob’s original code is dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE). Bundled Zed file icons and filename associations are [GPL-3.0-or-later](assets/zed_file_icons/NOTICE.md).
