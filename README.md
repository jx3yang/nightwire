# Nightwire

Run local Codex, Claude Code and Koji sessions from a private Discord channel on Windows. Each conversation gets a thread. Different threads can work concurrently.

![Nightwire session picker and follow-up demo](docs/nightwire-demo.gif)

Nightwire and its agent integrations run in Rust. No Python installation is required. Koji runs as a separate native process using its JSONL bridge.

## Upgrade an existing Windows installation

Run this once from the checkout after building both executables. Finish active turns first. The old updater requires a Python package and cannot install the native release directly.

~~~powershell
.\native\target\release\nightwire.exe migrate
~~~

The installer reuses the private profile, credentials, CLI histories and SQLite thread bindings. It checks Discord connectivity and registration before stopping the old service. It then installs a Windows logon task and waits for the replacement worker to connect. Use `/health` to check both Rust processes. Subsequent upgrades use `/update`.

**The first native rollback target is a second copy of the native baseline.** See [maintenance and recovery](docs/maintenance.md) for legacy backups.

## Build

Use Git for Windows, stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK. Run from the repository root.

~~~powershell
cargo build --manifest-path native/Cargo.toml --release --workspace --locked
cargo test --manifest-path native/Cargo.toml --release --workspace --locked
~~~

Keep Cargo and Git available to your Windows user for subsequent updates. The supervisor also recognizes a workspace toolchain in the checkout's sibling `.tools` directory.

## New installation

1. Sign in to at least one local agent CLI. Codex is the default. For Koji, install Git Bash and run `cargo build --release --locked` from `C:\Projects\koji-code\rust`. Verify with `.\target\release\koji-code.exe doctor`. Nightwire uses that executable directly. Existing Koji checkpoints and Windows credentials carry over.
2. Create a dedicated application in the [Discord Developer Portal](https://discord.com/developers/applications), enable Message Content Intent and install the bot with the `bot` and `applications.commands` scopes.
3. Create a private server text channel. Deny **View Channel** to @everyone. Allow the bot to view, read history, send messages, create public threads, send in threads and attach files. Give it thread management access if it should archive threads. Anyone with access to the parent may see the conversations.
4. Enable Developer Mode in Discord. Copy your user ID, server ID and channel ID. Run the installer and enter those IDs and the hidden bot token when prompted. This registers the dedicated application's guild commands.

~~~powershell
.\native\target\release\nightwire.exe install
~~~

Keep the token and profile out of Git. The installer stores them in `%LOCALAPPDATA%\Nightwire`. **New writable sessions can run commands as your Windows account.** Use `/ask write:False` for read-only work. Restrict access to the Discord account and host accordingly.

## Everyday use

| Goal | Discord |
|---|---|
| Start in C:\Projects | `/ask` with a prompt and optional thread name |
| Browse, resume or return to a terminal | `/sessions`, `/resume`, `/handback` |
| Inspect the session, model or usage | `/status`, `/context`, `/usage`, `/health` |
| Change permissions or settings | `/permissions`, `/tune` |
| Follow up | Send text or images directly to the active Codex thread |
| Run another turn later | `/queue prompt:…`, `/schedule` |
| Manage work | `/board`, `/stop`, `/redirect`, `/close` |
| Compare or review | `/swarm` |
| Resend an answer without model usage | `/resend` |
| Keep threads visible | `/keepalive` |
| Find command details | `/help` with an optional topic |

Use `!add` with each attachment batch, then `!send` with the instructions. Clear a batch with `!clearfiles`. Voice notes optionally use FFmpeg, whisper-cli and a local ggml model. See [presentation](docs/presentation.md), [operating limits](docs/limits.md) and [handoff](docs/handoff.md).

## Local controls

From the repository root, use `.\native\target\release\nightwire.exe` followed by `status`, `doctor`, `register`, `start`, `stop`, `restart` or `uninstall`. Doctor performs read-only Discord and database checks. Register synchronizes the dedicated bot's guild commands. Uninstall removes the task and preserves the profile.

See [developer workflow](AGENTS.md), [architecture](native/README.md), [operating scenarios](docs/discord-ux.md) and [backlog](docs/backlog.md).
