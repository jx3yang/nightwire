# Nightwire

Use **Codex, Claude Code, and Koji** from [Windows](docs/machines.md), [Android](docs/android.md) or a private Discord channel. Each computer runs its own signed-in agent CLIs. Switch machines to keep work running on both.

![Nightwire desktop showing a sample conversation, a session tree, and model controls](docs/desktop.png)

*Example conversation with illustrative numbers.* [Start the desktop client](docs/machines.md#try-it-locally) to continue a session. [Paste screenshots](docs/machines.md#send-and-view-images), drag chats and folders into order, [see unread replies in Latest](docs/machines.md#folders-latest-and-unread-messages) and [inspect tool calls and context summaries](docs/machines.md#read-the-activity-timeline). You can [update the window](docs/machines.md#update-the-client-while-agents-work) and [replace the session API](docs/session-api.md) during a turn.

On [Android](docs/android.md), scan a one-time QR code from **Settings → Pair phone** on Windows. Open the same folders and conversations, and steer a running turn with text or photos. The native Kotlin app can [build and install its next version](docs/android.md#develop-from-your-phone) from your PC. Your agents keep working when you close the app.

From Discord, start a task, steer it while it runs and open the result in the same thread. Each thread has its own session.

Ask one session to [message another on the same PC](docs/session-api.md#agent-messages). For example, “Send the Audio chat the timestamp of the glitch and ask it to check the mix.” Both chats show who sent the message and where it went. Contacting an idle chat starts a turn and can use quota.

[Install](#install-on-windows) · [Use Discord](#working-in-discord) · [Update](#updates-and-recovery) · [Troubleshoot](#troubleshooting)

![Nightwire demo showing session selection and a follow-up in Discord](docs/nightwire-demo.gif)

The Windows client and host run in Rust and use the agent CLIs already signed in on your PC. Codex is the default. You only need the agents you use. The PC must stay awake and connected for live replies.

> **Full host is the default.** Paired clients can start agents that run commands as your Windows user without routine approvals. Only pair trusted devices. Check **Settings → Desktop default** on the selected machine. For a scoped standalone host, use `.\desktop.cmd Start -Mode workspace`. Linked Discord threads keep their own permissions. Keep the channel private and use `write:False` for a read-only Codex session.

## Install on Windows

**Already running Nightwire?** Go to [updates and recovery](#updates-and-recovery). The steps below are for a new installation.

### 1. Build the app

Install Git for Windows, stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools, and the Windows SDK. Sign in to your preferred agent CLI and check that it works in PowerShell.

Run these commands in PowerShell. Nightwire starts new sessions in `C:\Projects`.

~~~powershell
New-Item -ItemType Directory -Force C:\Projects | Out-Null
Set-Location C:\Projects
git clone https://github.com/jx3yang/nightwire.git
Set-Location nightwire
.\build.cmd
~~~

Wait for **READY**. The build tests an isolated snapshot and records the results and binary hashes in `native\target\nightwire-ready\status.json`. Keep the checkout, Git, and Cargo available for updates.

<details>
<summary>Using Koji</summary>

Install Git Bash. From `C:\Projects\koji-code`, run `cargo build --release --locked` and then `.\target\release\koji-code.exe doctor`. Nightwire launches the native JSONL bridge directly. Existing Windows credentials and checkpoints carry over. Return to the Nightwire checkout before installing.

For **local Qwen4**, start Basalt on `127.0.0.1:18212` with the model alias `qwen4`. On a host with the local launcher, run `C:\Projects\.llama-tools\engines\start-basalt.cmd` and wait until the model loads. Choose **Koji** and then **qwen4** in a new Nightwire chat. The bridge uses local inference only, needs no OpenAI key, and stores separate checkpoints under `koji-basalt`. If the server stops, restart it and retry. Use a new chat or `/clear` to switch between cloud and local inference. The local model accepts text only. Tool access still follows the host settings.

</details>

### 2. Connect Discord

1. Create a dedicated application in the [Discord Developer Portal](https://discord.com/developers/applications). Enable **Message Content Intent** under **Bot**. Install the bot on your server with the `bot` and `applications.commands` scopes.
2. Create a private text channel. Deny **View Channel** to `@everyone`. Give yourself and the bot access. The bot needs **View Channel**, **Read Message History**, **Send Messages**, **Create Public Threads**, **Send Messages in Threads**, and **Attach Files**. Add **Manage Threads** for archiving.
3. Enable **Developer Mode** in Discord. Copy your user ID, server ID, and channel ID. Have the bot token ready for the hidden installer prompt. Keep it out of chat and Git.
4. From the Nightwire checkout, run the installer.

~~~powershell
.\native\target\nightwire-ready\nightwire.exe install
~~~

The installer registers the application's server commands, stores the private profile under `%LOCALAPPDATA%\Nightwire`, and creates a Windows logon task. You can close the terminal.

### 3. Try one turn

In your private channel, run `/health`. Look for **Independent runners**. Then use `/ask` with these options.

~~~text
/ask prompt:List the folders in C:\Projects and summarize what you see. write:False name:first-look
~~~

Nightwire creates a thread. Open it and send a follow-up as a normal Discord message. Try `/status` to see the session settings or `/context` to check context usage.

## Working in Discord

Use the parent channel to start or find sessions. Use the task thread for follow-ups and controls. For command details, use `/help` or `/help topic:effort`.

| Goal | What to use |
|---|---|
| Start a conversation | `/ask` with a prompt, optional agent and thread name |
| Pick up a local CLI session | `/sessions` to search, then `/resume` with the session ID |
| Return to the terminal | `/handback` |
| Steer a running Codex or Claude turn | Send text, an image, or both in the thread. Watch the follow-up receipt for its delivery state. |
| Save work for later | `/queue prompt:Run the tests` for the next turn or `/schedule` for a specific delay |
| Clear pending replies in this thread | `/queue drop_all:True` leaves the active turn and schedules alone |
| Change model, effort, or access | `/tune` and `/permissions` |
| Check remaining context and auto-compaction | `/context` in a thread, or in the private channel for a page of sessions |
| Start fresh in the same chat | `/clear` while idle keeps settings, history, staged files and schedules |
| Compare approaches or request a review | `/swarm` |
| Check work across threads | `/board` or `/board inbox:True` |
| Stop work or close a thread | `/stop` or `/close` |
| Check quota and performance | `/usage` and `/health` |
| Keep a thread visible | `/keepalive` |

Use `/usage hourly:True` in the private channel to get hourly usage and system health. The same `/usage` report shows live Codex limits and the latest local Claude Code quota snapshot. Claude Code controls when the snapshot refreshes. Nightwire shows its age, marks snapshots at least an hour old as stale, and omits expired windows. Weekly pace is calculated at the time of the snapshot. No Claude prompt or extra credentials are required.

[Optional OpenAI API credit tracking](integrations/openai-credits/README.md) shows the remaining USD balance on Windows and Android Home and in the Discord usage report. It reads the signed-in credit grants page in a background Edge or Chrome tab. Nightwire saves the amount and reading time. The balance is marked stale after two hours and hidden after 24 hours.

### Share a backend with Discord

[Switch to one supervisor](docs/session-api.md#one-supervisor-for-discord-and-the-session-api) to steer linked Codex and Claude turns from Discord or the Windows client. Linked responses go to the original Discord thread. Local-only chats stay separate.

In the Windows client, click **+** beside a [folder](docs/machines.md#folders-latest-and-unread-messages) to start a session there. Click the [context meter](docs/machines.md#session-context) in a chat header to see exact counts, the usable window and when the model may summarize its history. **Clear context** and typing `/clear` have the same effect.

If Codex asks a question while it keeps working, pick a [suggested reply](docs/machines.md#steer-a-running-turn) in the desktop transcript. Edit it if needed and press **Enter** to send. For a paused turn, use **Answer** above the composer.

Existing Discord installations need one command refresh after activating a version that adds `/clear`. Run `.\native\target\nightwire-ready\nightwire.exe register` from the repository root. The desktop command works without this step.

### Continue a linked session outside Discord

When you continue the same Codex or Claude session in another local client, Nightwire checks its transcript about every five seconds while the thread is idle. It posts new prompts as Discord block quotes under **You / External session** and visible assistant text as **Codex / External session** or **Claude / External session**. These are silent Discord messages. Nightwire never submits them to the agent. Anyone with access to the thread can see that text.

Sync starts at the end of an existing log and stores a read position across restarts. It skips prior history, tool events, private reasoning and attachment data. During a Nightwire turn the runner owns delivery. The next idle check establishes a fresh position to avoid echoes. Changes made before that check can be skipped. Unavailable logs are checked again after five minutes. An interrupted Discord send is not replayed automatically.

### Claude subscription limits

Nightwire watches %LOCALAPPDATA%\RealityMarble\claude-limits.json for changes and polls every 30 seconds. The status line supplies the five-hour and weekly windows. Discord shows local reset times and the age of the file. Expired or missing windows are omitted. If you already use Reality Marble's exporter, no setup is needed.

For standalone Windows installations, run the following once from the repo in PowerShell, then start an interactive Claude Code session.

~~~powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\setup-claude-usage.ps1
~~~

The installer adds a small filter to your Claude status line. If a command already exists, the filter forwards the original JSON on stdin to that command and leaves its output in place. Only percentages and Unix reset times go into the shared file. Without an interactive status line refresh, the reading ages even while headless sessions run. Reading limits makes no additional model requests.

### Continue after a five-hour limit

Auto-resume is off by default. In a saved Codex or Claude lead, open **Session context → Five-hour auto-resume** on Windows, or the conversation menu on Android. In a solo Discord thread, use `!autoresume on` or `/tune autoresume:True`. Send `!autoresume` to check the setting or `!autoresume off` to cancel.

Already hit the limit in Claude Code? You can still opt in before the reset. Nightwire checks the latest provider error against the five-hour status line snapshot and the failed turn. A quota reading alone never starts work. To review and then enable only the affected Claude sessions on this PC, run these commands with the tested local binary.

~~~powershell
& .\native\target\nightwire-ready\nightwire.exe mesh autoresume check-claude
& .\native\target\nightwire-ready\nightwire.exe mesh autoresume enable-claude
& .\native\target\nightwire-ready\nightwire.exe mesh autoresume status
~~~

The linked scheduler checks every 30 seconds and the desktop API checks every five seconds while online. Both catch up after sleep. A continuation uses the same provider session and normal permissions, consumes quota and asks the agent to check completed work first. Starting another turn cancels that pending continuation. Clearing context or disabling the setting cancels it too. A weekly limit or unrelated failure does not qualify. An older desktop API needs the updated backend to dispatch desktop continuations automatically.

### Claude Code in Discord

Start with `/ask agent:claude`. In an idle thread, /tune suggests Claude models and their supported effort levels from the local Claude Code catalog. The card starts with the selected settings or cached defaults and updates when Claude reports settings. /context shows the most recent saved token count, estimated percentage of the catalog input limit, and reported effort when available.

Use /sessions agent:claude to find saved sessions. Close a terminal session before continuing it in Discord. Nightwire checks Claude's local session registry against the Windows process start time, so stale entries with reused process IDs do not block a resume.

On supervised installations, typing in an idle solo Claude thread or submitting a Claude /ask can prepare the independent Nightwire runner. Claude itself starts after submission so session hooks only run for real requests. Approval-required turns skip warmup.

Claude posts visible progress before tool calls and shows tool activity on the working card. During solo turns you can send follow-ups, including images, or use /queue flush:True. **Sent to Claude** confirms a write to the CLI. **Acknowledged** means the CLI echoed that message ID. Claude can pick up a correction after a tool finishes. If Claude queues it while finishing an answer, Nightwire posts that answer as an update and keeps accepting follow-ups during the continuation. Subagent activity appears on the working card without forwarding private subagent text. Check the response for what actually changed. Nightwire never automatically retries unconfirmed delivery.

### Choose a Codex effort

In an idle task thread, select the model first in `/tune`. The effort suggestions follow the selected model. For example, use `/tune model:gpt-6.3-astra effort:persistent` when your CLI advertises Persistent mode. The setting applies to subsequent turns in this thread. Reset it with `/tune effort:default`. Switching to a model that does not support the saved effort clears that effort override.

Nightwire reads Codex's local model catalog on demand. If it cannot identify the model, it suggests known levels across models. If the catalog is missing, you can still type a level manually. Codex makes the final decision. When upgrading from the fixed menu, run `.\native\target\nightwire-ready\nightwire.exe register` once after activation to refresh Discord's command definitions.

### Reply to a specific message

Use Discord's **Reply** on your own message or Nightwire's in the same thread. For example, reply “Use this version” to a proposed design. The agent receives the quoted message as context followed by your new instruction. Only the direct parent is quoted. Regular messages work as before.

Nightwire includes the original Discord attachments when available and supported by the turn. If the message was deleted or its files cannot be fetched, the agent gets an availability note with your reply. When missed replies are combined after downtime, each quote stays with its own instruction.

### Files and previews

Send an image on its own or attach files with a prompt. For more than one Discord batch, send each batch with `!add`, then send `!send` with your instructions. Use `!clearfiles` to discard the staged files.

When an agent links a local HTML file in an update or final answer, **Quick preview** opens it in your desktop browser. **Open original** and **Show in Explorer** act on the Windows PC. **Attach file** sends a copy to Discord when it fits. Use `/resend` to render the last saved answer again without another model call.

To view an HTML page with local videos on your phone, follow the [Tailscale pairing guide](docs/phone-previews.md). Keep the page and its assets in a dedicated folder with relative links. The paired phone can request supported assets anywhere under that folder. Preview links expire after an hour or when the Discord app exits.

For a running application, ask the agent to link its local URL, such as `http://localhost:5173`. Tap **Open on phone** for that port. For an HTML file with an inline localhost URL, choose **Phone + API**. Only enable this for trusted apps because the entire selected server accepts requests from the paired browser, including writes. See [server-backed previews](docs/phone-previews.md#open-a-running-local-app).

## Updates and recovery

On a [desktop-owned host](docs/session-api.md#one-supervisor-for-discord-and-the-session-api), use **Settings → Update all** or **Update component** on This PC. You can replace the API, Discord gateway, scheduler or future runners individually. **Ctrl+Shift+R** reloads the window. Active agents stay in their own processes.

The following table covers the original Discord service.

| What you want | How to do it |
|---|---|
| Update from GitHub main | Run `/update` in the parent channel. |
| Activate a local change | Run `.\build.cmd`, wait for **READY**, then use `/update source:local`. Local edits are included. |
| Return to the previous release | Wait for idle and run `/rollback`. This changes code only. |
| Upgrade from Python or an older supervisor | Follow the one-time migration below. |

**During an update**, the Windows supervisor keeps each active agent runner alive on its original release. The replacement Discord app reconnects to those runners and starts new turns on the new release. Only the active Discord app schedules reports. The supervisor reuses verified binaries when the source and hashes match.

Delivery and steering pause during maintenance. Keep posting in existing threads and wait for the online notice before using buttons or slash commands. A PC or supervisor shutdown interrupts the agents.

**After downtime**, Nightwire combines missed messages per thread in order, with their attachments. Voice notes and file commands are handled separately. Use `/recover` to check history and `/queue` to inspect held replies. When idle, `/queue flush:True` combines them into one turn and `/queue resume:True` runs them separately.

### One-time migration

If `/health` already shows **Independent runners**, skip this step. Otherwise, build the current checkout, wait for **READY** and finish active turns. Run the following from the repository root.

~~~powershell
.\native\target\nightwire-ready\nightwire.exe migrate
~~~

This restarts the service and replaces the supervisor and Discord app together. It preserves the profile, credentials, CLI histories, and thread bindings. Verify the new release in `/health`. For a first migration from Python, the initial rollback target is another copy of the native baseline. See [maintenance and backups](docs/maintenance.md).

## Codex starts while you type

When Discord signals typing in an idle solo Codex thread, Nightwire checks access and can start the local Codex app-server while you compose your message.

~~~text
                         You press Send
                               │
Cold   You      ── typing ─────┤
       Codex                   ├── start + initialize ── resume ── run
                               │
Warm   You      ── typing ─────┤
       Codex      start + init ├── resume ── run
~~~

The typing signal contains no draft text. Warmup performs only the startup handshake. It opens no session, takes no writer lock, and makes no model request. Nightwire keeps one unused process for up to 30 seconds. When you send, it checks compatibility and applies the current model and effort. Approval-required turns skip warmup. For `/ask`, startup can overlap thread creation after you submit.

Open [dashboard.cmd](dashboard.cmd) after building to compare warm and cold starts, memory, and latency over 1, 6, or 24 hours. **Warm coverage** counts actual starts, so an expired draft does not count as a cold start. The Python baseline comes from three historical Windows health reports. The report contains 24 hours of timestamps even in shorter views. See [measurement notes](docs/discord-ux.md#codex-warmup-measurements).

## Troubleshooting

**Installed Claude Code while Nightwire was running?** Start a new turn. Nightwire checks the PATH it inherited, then the current Windows machine and user PATH entries, then `%USERPROFILE%\.local\bin` for `claude.exe`. Run `doctor` below to check discovery. Existing agent processes keep their environment. If you replaced a CLI and an older executable still comes first on the inherited PATH, restart the supervisor when idle.

If Discord is silent, run these read-only checks from the checkout.

~~~powershell
.\native\target\nightwire-ready\nightwire.exe status
.\native\target\nightwire-ready\nightwire.exe doctor
~~~

`status` checks the supervisor lock. `doctor` checks the profile and Discord configuration. If commands are missing, check the bot's installation and use `register` to synchronize the dedicated application's server commands. The same executable supports `start`, `stop`, `restart`, and `uninstall`. Uninstall removes the task and preserves the profile.

[Architecture](native/README.md) · [Supervisor](native/supervisor/README.md) · [Discord UX](docs/discord-ux.md) · [Operating limits](docs/limits.md) · [Developer workflow](AGENTS.md) · [Backlog](docs/backlog.md)
