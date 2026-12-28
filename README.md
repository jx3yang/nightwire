# Nightwire

Run local Codex, Claude Code and Koji sessions from a private Discord channel on Windows. Each conversation gets a thread. Different threads can work concurrently.

![Nightwire session picker and follow-up demo](docs/nightwire-demo.gif)

Nightwire and its agent integrations run in Rust. No Python installation is required. Koji runs as a separate native process using its JSONL bridge.

## Codex starts while you type

Starting Codex takes time, and so does writing a message. Nightwire uses those same seconds twice. When Discord signals that you're typing in an idle solo Codex thread, Nightwire verifies access and starts a local Codex app-server. By the time you press **Send**, the process can already be waiting for work.

~~~text
                         You press Send
                               │
Cold   You      ── typing ─────┤
       Codex                   ├── start + initialize ── resume ── run
                               │
Warm   You      ── typing ─────┤
       Codex      start + init ├── resume ── run
~~~

Discord's typing signal contains no draft text. During warmup Nightwire only performs the startup handshake. It opens no conversation, takes no session writer lock and makes no model request. When you send, Nightwire applies the current model and effort. It checks the folder, permissions and local Codex configuration before using the process.

- **Change your mind?** Nightwire keeps one unused process for up to 30 seconds. It exits if unused.
- **Send immediately?** Nightwire can join an initialization in progress. If no compatible process is ready in time, it starts normally.
- **Already working?** Your follow-up goes to the active turn for steering. Approval-required turns skip speculative startup.
- **Starting with `/ask`?** Warmup starts after submission and overlaps Discord thread creation.

Check **Warm coverage** on the dashboard. If every observed start was warm, that's 100% coverage even if some drafts expired. Compare warm and cold resume times to estimate how much waiting this saves. [Implementation details](native/README.md#codex-startup)

## Messages sent while Nightwire is offline

Keep posting in your existing threads during downtime or maintenance. When Nightwire reconnects, it combines missed messages in each thread into one prompt, oldest first, with a blank line between messages. Attachments travel together in order. Voice notes and file commands (`!add`, `!send`, `!clearfiles`) are processed separately.

Live replies still steer the running turn. If earlier work needs review, check `/queue`. When idle, use `/queue flush:True` to combine all queued replies into one turn or `/queue resume:True` to run them separately. Use `/recover` to check for missed messages manually.

## Phone previews on Windows

Open an HTML studio from Discord and stream its videos from your PC. See the [phone preview guide](docs/phone-previews.md) for setup, an example studio, connection checks and troubleshooting.

After a release build, double-click [setup-phone.cmd](setup-phone.cmd). Sign in to Tailscale on Windows and connect the [mobile app](https://tailscale.com/download) with the same account. The launcher pairs the only matching Android or iOS device. If several match, set `NIGHTWIRE_PHONE_ID` to the desired peer's stable `ID` from `tailscale status --json` locally before running the launcher. Keep that output private.

With the updated worker running, use `/resend` on a reply linking an HTML file and tap **Open on phone**. Use `/health` for **Open dashboard on phone**. Keep both devices connected and the PC awake. Links last up to one hour or until the worker exits. Run `native\target\release\nightwire.exe phone-off` to stop accepting new phone requests.

The HTTP listener binds to the PC's Tailscale IPv4 address on a dynamic port and checks the paired phone's source address and a random URL token. Your firewall and tailnet policy must allow the connection. Pairing only controls these previews. It does not restrict other services on your tailnet. Desktop **Quick preview** stays local.

Use relative paths like `media/demo.mp4`. The sandboxed studio preview can serve supported media, scripts, styles and fonts anywhere beneath the HTML directory, including assets not referenced by the page. Use a dedicated folder. Absolute Windows paths and parent directories won't load. Dashboard links only serve the dashboard.

## Performance dashboard

After a release build, double-click [dashboard.cmd](dashboard.cmd) in the Windows checkout. It reads the local metrics database and opens the report in your browser. Bookmark `%LOCALAPPDATA%\Nightwire\dashboard.html`. A worker with dashboard support regenerates it roughly once a minute. For older workers, run the launcher again to update the snapshot.

Choose 1, 6 or 24 hours to compare latency, memory and Codex startup. Warm coverage counts acknowledged starts. An unused warmup can expire without a cold start. The Python figures are a fixed historical reference from three Windows health reports, with the calculation shown in the dashboard. [Measurement notes](docs/discord-ux.md#codex-warmup-measurements) explain the timing boundaries.

The report contains 24 hours of numeric samples, including timestamps, even when viewing a shorter window. The desktop report opens directly from disk. With phone pairing enabled, `/health` also provides a temporary link to the report over Tailscale. Keep the file and links private if you don't want to share activity times.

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
.\build.cmd
~~~

Wait for **READY** before requesting `/update`. The build runs the locked release suite against an isolated snapshot while your sessions keep running. See `native\target\nightwire-ready\status.json` for the result, failed test names and hashes. A plain `cargo build` compiles code without certifying it.

The [supervisor](native/supervisor/README.md#updates) reuses the tested binaries when the requested source and both executables match. Otherwise it builds and tests before activation.

**One-time upgrade from a supervisor without independent runners** — After a successful build, wait for all turns to finish. From the checkout, run `.\native\target\nightwire-ready\nightwire.exe migrate` to install the verified Discord app and supervisor together. This restarts the Windows service. Confirm **Independent runners** in `/health`.

**Updating during a turn** — Use `/update` while agents work. Each active turn finishes on its original release. The new Discord app reconnects to those turns and starts new ones on the new release. Output and steering pause during maintenance. Keep posting in existing threads and wait for the online notice before using buttons or slash commands. See [handoff and recovery](docs/maintenance.md).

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
