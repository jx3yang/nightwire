# Nightwire

Prepared Windows installations can switch to the [Rust worker](native/README.md) with `/update`. See [activation and rollback](native/UPDATES.md). Fresh installations still start on Python.

Talk to local Codex, Claude Code and Koji sessions from a private Discord channel. Start one thread per task. You can have several going at once, including multiple conversations with the same agent.

Nightwire should be at least as easy to use as starting the same agent in your terminal. Discord should save steps and preserve the agent’s capabilities.

**Full host access is the default for new installations.** A Discord message can run commands and change files anywhere your OS account can, including other repositories and personal files. On WSL this includes Windows. Only connect a trusted account and channel. Use `/ask write:False` for a read-only chat.

![Simulated Nightwire demo showing how to browse saved Codex sessions with /sessions, resume one in a Discord thread and ask a follow-up question.](docs/nightwire-demo.gif)

[Feature and reliability backlog](docs/backlog.md) · [Current limits](docs/limits.md)

## Get help from your coding agent

Open the Nightwire checkout in Codex or Claude Code. [AGENTS.md](AGENTS.md) maps the code and tests. The repository includes two skills.

- [Nightwire setup](.agents/skills/nightwire-setup/SKILL.md) — Try `$nightwire-setup Help me connect Codex to my private Discord channel.`
- [Nightwire debugging](.agents/skills/nightwire-debug/SKILL.md) — Try `$nightwire-debug My resumed thread is read-only. Keep its history intact.`

In Claude Code use `/nightwire-setup` or `/nightwire-debug`. These are coding agent skills, separate from the bot’s Discord commands. Keep tokens out of chat.

For a local diagnostic summary without connecting to Discord, run this from the checkout with Python 3.11+.

```sh
python3 -I -B .agents/skills/nightwire-debug/scripts/check.py
```

Windows is the primary host. See the [Windows migration guide](docs/windows-migration.md) for prerequisites and cutover. **If another installation serves this token, keep it running during preparation. Wait until cutover to install the logon task or start the Windows worker.**

## Connect Discord once

1. Create a dedicated application in the [Discord Developer Portal](https://discord.com/developers/applications). On **Bot**, enable **Message Content Intent** and generate a bot token. Keep it private. Leave the Interactions Endpoint URL empty. Nightwire connects outbound over Discord's Gateway.
2. In **Installation**, use **Guild Install** with the `bot` and `applications.commands` scopes. Install it in a server you control using the install link. [Discord setup guide](https://docs.discord.com/developers/quick-start/getting-started)
3. Make a private **text channel**. Deny **View Channel** to `@everyone`. Give only yourself and the bot access. Allow **View Channel**, **Send Messages**, **Read Message History**, **Create Public Threads**, and **Send Messages in Threads**. Optionally allow **Attach Files** for long Markdown answers. No administrator permission is needed. Nightwire checks the default role's visibility. **Anyone who can view this channel, including server admins, can read its threads.**
4. Enable Discord **User Settings → Advanced → Developer Mode**. Right-click the server, channel, and your own account to copy their respective IDs.
5. Sign in to the native CLI under the Windows account that will run Nightwire. From the checkout, use PowerShell with Python 3.11+ and Git for Windows.

```powershell
.\windows.ps1 setup
.\windows.ps1 doctor
```

Setup creates a virtual environment and prompts for three IDs and the token. It stores private configuration, credentials, SQLite state, logs and releases under `%LOCALAPPDATA%\Nightwire`. Doctor checks local configuration. Neither connects Discord. If PowerShell blocks local scripts, use `powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File .\windows.ps1 doctor` with the desired action.

### Start on Windows

For a new installation or after the old worker has stopped, run the following from the same checkout.

```powershell
.\windows.ps1 install
.\windows.ps1 start
.\windows.ps1 status
.\windows.ps1 logs
```

Installation registers a per-user logon task. Start runs it now. Keep the checkout and its virtual environment in place. The task runs while signed in, including when the desktop is locked. Use `stop`, `restart` or `uninstall` with the same script. Uninstall removes the task and retains your data. For an interactive console use `foreground` with the task stopped.

The logon task runs a small watchdog. If the supervisor exits with an error, the watchdog retries after 5, 15 and 60 seconds. Five minutes of uptime reset the retry budget. A normal stop stays stopped. After repeated failures, check `.\windows.ps1 logs` and run `.\windows.ps1 start` once the issue is fixed. A frozen process or a terminated watchdog needs manual intervention. On existing installs, run `.\windows.ps1 install` to register the watchdog for the next launch. Check `WatchdogRegistered` with `.\windows.ps1 status`. Restart only when idle.

The supervisor builds a tested snapshot on first launch. Discord's owner controls stage updates and roll back to the previous healthy release. To replace the frozen launcher after an upgrade, stop the task, run `.\windows.ps1 refresh-launcher`, then start the task. The launcher and the worker release are separate.

Native Codex and Claude use Windows executables on PATH. Restricted Codex turns use the Windows sandbox backend selected in your Codex config, defaulting to the unelevated backend when unset. This does not change your CLI config. The WSL PowerShell bridge is inactive. Use `full_host:False` to restrict a writable thread, or `mode:read` to disable edits. The `windows` switch applies only to WSL. On Windows, `/gpu` checks CUDA on the host. Koji uses native Windows Python and Git Bash. See [Koji](#koji) for setup and session storage.

### Start on Linux or macOS

```sh
cd ~/Projects/nightwire
./start
```

The launcher tests a private snapshot on first use. Later launches reuse the last healthy release. It uses the existing virtual environment or creates one with Python 3.11+ and venv on Linux/macOS. The wizard asks for the three Discord IDs and reads the bot token with hidden input. Wait for “Connected to Discord”. The machine needs to stay awake and online.

The wizard writes `~/.config/nightwire/config.toml` and optionally `~/.config/nightwire/token` with owner-only permissions. You can supply `DISCORD_TOKEN` instead. Edit the config directly after setup. Restart to apply changes. Run `.venv/bin/nightwire doctor` for local checks.

## Koji

Use a trusted [koji-code](https://github.com/jx3yang/koji-code) checkout. On Windows install Git for Windows, keep Koji at `C:\Projects\koji-code` and run `C:\Projects\koji-code\koji-code.cmd doctor` in PowerShell. If the credential is missing, run the same command with `auth` instead of `doctor`. Nightwire uses Koji's saved Windows credential under the signed-in account. On Linux and macOS use `~/Projects/koji-code/koji-code auth` and then `~/Projects/koji-code/koji-code doctor`.

Windows Koji encrypts credentials and checkpoints with current-user DPAPI. Nightwire can discover, resume and report usage for native checkpoints. A Discord thread binding alone cannot restore an old Linux transcript. If the checkpoint is missing, keep the thread and start a separate session with `/ask agent:koji`, or restore a compatible checkpoint first.

**Koji uses paid OpenAI API credits independently of your Codex subscription.** Nightwire starts an isolated Python process that imports your local Koji code on each turn. Changes to that checkout take effect immediately. Only grant write access to it if you trust the agent to change your harness.

- `/ask agent:koji prompt:Check the tests` uses the same defaults as Codex. Check them with `/permissions scope:codex-default`. Use `write:False` for read-only inspection.
- Koji and its workers use their native Bash runner in full-host mode. Restricted turns require the local Codex CLI for `codex sandbox`. The Koji API connection is independent of shell networking.
- Automatic writes also allow delegation, which can spend additional credits. In ask mode you approve once per writable turn. Koji checkpoints saved with `--ask` or interrupted during command execution still require individual approvals.
- Ask naturally or send a plain text message starting with `!agent `, `!zerg ` (also `!swarm `) or `!cook ` with the default persona. Koji chooses worker models and effort for its native modes. Nightwire’s separate `/swarm lead:koji` pairs Koji with Codex. Compare and reviewer roles have read-only tools.
- Replies queue while busy. Use `/stop` to cancel, `/tune` to choose a model or effort, and `/context` for saved API token totals. Exit the terminal session first. Use `/sessions agent:koji`, `/resume session:<32-character ID>` or `/handback`. Finish interrupted delegated workflows in Koji’s terminal before reconnecting. The worker uses the saved API key file and the default state directory or its own `XDG_STATE_HOME`.

## Working folders

New chats and swarms start in `C:\Projects` on Windows and `~/Projects` on Linux and macOS. Nightwire creates the folder if needed. Mention the repository in your prompt or work across folders. The starting folder determines what commands like `git status` see. For a Git summary of a particular repository, ask the agent to run `git -C folder status`.

Existing threads keep their folders and access choices. Saved sessions reopen in their recorded directories. Use `/sessions query:login` to search folder names, titles and session IDs. The old TOML project lists, discovery and per-folder settings are ignored. There is no alias registry to maintain.

## Try it

Only the prompt is required. `/ask prompt:How do rainbows form?` starts a Codex conversation. Reply in the thread to continue.

### Choose how agents handle edits

Check `/permissions` inside a thread or `/permissions scope:codex-default` for shared defaults. The existing scope name applies to Codex, Claude and Koji.

| In a thread | Behavior |
| --- | --- |
| `/permissions mode:write` | Automatic edits. Full host is the default. |
| `/permissions mode:ask` | Approve each writable turn, including live follow-ups. Restricted Claude asks about individual file edits. |
| `/permissions mode:read` | Keep the thread read-only. |
| `/permissions full_host:False` | Restrict the agent. On WSL, Windows PowerShell remains a separate grant for Codex and Koji. |
| `/permissions windows:False` | Disable Windows access and native full host on WSL. |

Use `/permissions scope:codex-default mode:read` to change the default. It also updates idle writable threads without an individual override. Existing read-only threads remain read-only. Busy threads may be skipped. Use `write:False` for an individual new chat or resume. Compare mode, reviewers and architects remain read-only.

New installations enable network access for writable turns. Existing network preferences survive updates, including offline settings. Change this with `/permissions scope:codex-default network:True` or `network:False`. Disabling network access restricts the agent shell. On WSL, Windows PowerShell can still access the network if separately enabled. Active turns keep their original settings.

Nightwire mentions you at the start of each final answer by default. Use `/tune notify:False` to mute a thread or `/tune notify:True` to include failures and decisions.

```text
/ask agent:codex prompt:In app/, which tests cover sign-in? topic:Login tests notify:True
/swarm lead:claude strategy:compare prompt:Where could the login race in app/ originate?
/swarm lead:codex strategy:review prompt:Fix the race in app/ and test it.
```

**Compare** runs both agents read-only in parallel and preserves both conversations for follow-ups. **Review** runs the lead first and gives a fresh read-only reviewer the request, current working tree and up to 24,000 characters of the answer. Both providers receive the prompt and attachments. Only the lead can edit, and only if the thread permits it. Each follow-up repeats the chosen strategy. Each agent consumes its own quota.

### NVIDIA GPUs on WSL2

On WSL2 with an accessible `/dev/dxg`, `/usr/bin/bwrap` and `/usr/bin/python3`, Nightwire enables GPU access in the ordinary Codex shell for new and resumed threads. Existing threads pick it up on the next turn after updating. Run `/gpu` to initialize CUDA and count devices in a disposable read-only Codex shell. Then ask the agent to run `nvidia-smi` and check `torch.cuda.is_available()` with your project's Python environment.

Nightwire places a private bubblewrap launcher first on the Codex process PATH. It adds only the WSL compute device to Codex's minimal device tree. Filesystem, network and approval policies stay in effect. GPU jobs use the thread's working directory and normal output paths. The separate GPU MCP and output folder are no longer used. Previous files remain on disk. No global Codex or WSL settings change.

This depends on Codex's Linux sandbox launcher behavior (tested with CLI 0.177.4). If `/gpu` reports a missing device, compare with `nvidia-smi` in WSL, check worker startup logs and verify the Codex and bubblewrap versions. Hosts without the device keep the normal CPU path.

### Windows PowerShell from WSL2

On WSL, writable turns default to native Windows access with networking enabled. Ask the agent to run `powershell.exe` directly from Bash. Nightwire adds PowerShell and System32 to the child PATH for services that start with a Linux-only PATH. Full host uses no Nightwire Windows MCP.

Use `/permissions windows:False` for a thread or `/permissions scope:codex-default windows:False` globally. A global disable clears positive overrides. Setting `windows:True` tests PowerShell before saving. Thread opt-outs survive changes to the default.

With `full_host:False` and Windows still enabled, Codex can use the fallback PowerShell tool and Koji accepts `powershell.exe -Command` followed by raw script. **This still allows arbitrary Windows commands and Windows networking.** Disable Windows separately to remove that access.

Nightwire needs [WSL interop](https://learn.microsoft.com/en-us/windows/wsl/filesystems#run-windows-tools-from-linux) and Windows PowerShell at `/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe`. If the probe fails, check that `powershell.exe -NoProfile -NonInteractive -Command 'Write-Output OK'` works in the WSL terminal launching Nightwire. A systemd service may have different interop settings. The fallback PowerShell tool is approved for the granted turn and accepts a noninteractive script up to 16,384 characters, returns up to 32 KiB to Codex, and times out after 60 seconds. Avoid sharing secrets in tool output. A timeout or stop cannot undo Windows side effects or guarantee that programs launched separately have stopped.

### Name a new thread

Use `/ask name:Roblox prompt:Review the inventory system` to create a thread called **Roblox**. The optional `name` also works on `/swarm`, `/resume` and `/sessions` (when you pick a session). It replaces the generated title, including any `topic` suffix. Omit it for automatic naming. Opening an already linked session keeps the existing thread name and permissions unless you explicitly change access.

### Follow up during a Codex turn

In a solo Codex thread, send text or up to 10 files together while work is running. Captions are optional. For example, “Why that approach?” or “Keep the current schema.” Nightwire replies silently to your message with the time Codex accepted it. If Codex reports that exact message in the active turn, the same receipt updates to **Recorded in this turn**. These timestamps show when Nightwire saw each event. Only the answer or the resulting work can show whether the agent followed your instruction. Codex progress notes appear automatically as quiet messages in the thread, even before you reply. The status card shows tool activity and plan progress when available. A tool already running may need to finish before Codex responds. Check `/status` for **live replies**.

Live steering is enabled by default for solo Codex. To disable it, set `codex_steering = false` at the top of config.toml and restart.

- Use `/queue prompt:Run the full test suite afterwards` to request a separate turn. It starts immediately if idle.
- Use `/queue flush:True` to send **all** waiting replies, including separate turns, into the current solo Codex turn in order. It waits for any pending decision. Watch for acceptance receipts. If idle, it resumes the queue as normal turns. It never repeats a claimed prompt.
- Use `/redirect` to cancel and replace active work. This clears pending replies.
- Text and files sent while a decision is open wait in the queue. Once you answer the questions and approve any requested edits, Nightwire sends those replies to the continuing Codex turn in order. Text never counts as approval. If you decline writes, check `/queue` for held replies.
- Staged `!send` batches containing non-image files, recovered messages, replies during maintenance, Claude turns and multi-agent workflows use the queue. Subsequent messages respect an existing queue boundary.

### Bot avatar and agent icons

Use `/avatar` for a private preview of the Nightwire waveform. Choose `style:nightwire` (cyan), `style:aurora` (mint) or `style:sunset` (gold), or supply your own PNG or JPEG up to 4 MiB with `image`. Add `apply:True` to set the bot’s public profile picture across all servers. For example, `/avatar style:aurora apply:True`. Only the configured owner can change it. The bot never changes your personal avatar.

The bot shares one profile picture across its messages. Status cards and replies use 🔷 Codex and 🔶 Claude labels so you can distinguish agents without webhooks or additional permissions.

### Context and Codex usage

| Command | What you get |
| --- | --- |
| `/status` inside a thread | Current task, queue, settings and a compact context meter. |
| `/context` inside a thread | Last recorded request, model when available, tokens used and free, context percentage and cumulative Codex usage. Compare threads show both sessions. |
| `/context` in the private parent | Five linked threads per page, most recently active first. Use `/context page:2` for more. |
| `/usage` | Live Codex limits, API credit snapshot, expected renewal date and next hourly post. |
| `/usage hourly:True` or `/usage hourly:False` | Enable or disable combined usage and system health reports in the configured private parent channel. |

Command replies are private to the owner. Scheduled reports are visible to everyone who can view the private channel. They go out around the top of the hour while the bot is connected. After downtime Nightwire sends at most one catch-up report. It announces a limits outage once and checks again each hour. To default a new installation to hourly reports, set `codex_hourly = true` above `[projects]` in config.toml. An explicit Discord setting takes priority and survives restarts.

**System health.** Use `/health` in the private channel or a linked thread. The text dashboard uses ten-cell bars. Memory bars show the share of total host RAM. A thin mark shows a small nonzero value. Use `/health hours:24` to extend peak memory and latency statistics from one hour to 24. Hourly reports include the same text dashboard, even during a Codex quota outage. The first CPU reading needs two samples, about 30 seconds apart. A dash means unavailable.

- Nightwire includes the worker and recognized launcher ancestors. Worker children include agent wrappers, CLIs and their tools. RSS is summed resident memory and can count shared pages twice. The one-hour high is the largest sample. Windows private memory is committed memory, which can be paged out. Host RAM is total minus available.
- CPU is a percentage of the whole machine for processes present in consecutive samples. Windows GPU shows the busiest single process/engine counter during a short sample and dedicated allocations across both groups. Short bursts can be missed.
- Timings show successful operations over the selected window, with the median, 95th percentile and sample count. Intake measures live inbox handling including attachment processing. Slash ACK measures Discord deferral. Agent dispatch covers turn setup from the Discord start card through queue claim. First Codex text measures from confirmed interactive turn start to the first observed text delta or completed text message. Steering ACK measures the CLI response to a live follow-up. Agent turn includes tools and waiting. Final delivery includes formatting and uploads. Loop lag samples a one-second timer. Gateway latency measures heartbeat round trips.
- Update time runs from an accepted local or GitHub update request through the next worker becoming ready, including draining and any fallback. It does not confirm a successful upgrade. Both workers need telemetry support.
- Nightwire stores numeric samples in the local session database for 24 hours with cleanup while running. Samples contain no message text, command arguments or session IDs.

**Weekly pace.** Both `/usage` and hourly posts compare usage with an even 14.3% per day, using the exact time until reset. The pace bar fills as you use quota. The `│` marker shows the target for now. If the fill extends past it, you’ve used more than the target. Within one percentage point counts as on pace. With more than a day left, the report also divides your remaining weekly quota by the days left. This estimate imposes no daily limit. The pace line needs a valid weekly reset time.

**API credits.** Check the linked organization’s [Credit grants](https://platform.openai.com/settings/organization/billing/credit-grants) and the [subscription benefit](https://help.openai.com/en/articles/20001626-api-credits-benefit-for-eligible-chatgpt-subscriptions). Enter the remaining promotional USD balance and expected renewal date together. For example, `/usage api_balance:42.50 renews:2027-01-15`. This preserves your hourly setting. The date uses the Nightwire host’s local calendar. On renewal day Nightwire asks for a new reading. It never assumes another grant was issued. Use `/usage clear_api:True` to remove the reading.

By default this is a timestamped manual reading. Koji’s regular API key and the Codex login do not provide the organization’s grant details. For an optional estimate, Nightwire can subtract the linked organization’s [reported costs](https://developers.openai.com/api/reference/resources/admin/subresources/organization/subresources/usage/methods/costs) since the reading. This requires separate organization admin access to Costs. Only on a host you trust with that access, place a dedicated credential for the same organization in `openai_costs_key` beside the Nightwire config, owned by you with mode 0600. Keep keys out of Discord. Removing the file turns estimates off. An agent with host access could read this credential.

Costs can lag, include other projects, or differ from amounts applied to a grant. Check the dashboard before relying on the estimate. Missing or incomplete cost reports fall back to the timestamped reading. No model requests are made for these reports.

Context is an estimate based on the last recorded model request. It may lag during a turn or after compaction. Nightwire reads a bounded portion of local session logs and displays usage metadata only. Cached input is included in input, and reasoning is part of output. Cumulative usage includes repeated context. Claude sessions show a token count when recorded, without assuming a window size.

Account limits come from the signed-in [Codex app server](https://developers.openai.com/codex/app-server/) via `account/rateLimits/read`. Only reported windows appear. A missing limit is unknown. These commands do not submit a model prompt.

### From your phone

| Goal | Discord action |
|---|---|
| Check Nightwire | /health shows the active release, previous release, running threads and queue size. |
| Deploy a change | /ship in a writable Nightwire thread requests an edit, delivers the answer and deploys the tested local checkout. [Setup and recovery](docs/maintenance.md) |
| Restart or revert | /restart waits for active turns. /rollback switches to the previous healthy release. |
| Follow progress | Open the thread. The status card updates in place. Reply normally or tap a question button when prompted. |
| See everything running | /board shows recent threads, current activity and upcoming jobs. Use /board inbox:True for structured questions, failures and interrupted tasks. |
| Find a session | Use `/sessions` in the private channel for a list visible only to you. Filter by agent or search by folder, title or ID. Choose a numbered button to resume a session or find its existing thread. |
| Change thread access | In the existing thread, use `/permissions mode:write` or `/permissions mode:read`. Check the current mode with `/permissions`. The session ID and history stay in place. |
| Take over a terminal conversation | Exit the terminal CLI. In the private channel use `/resume session:<full UUID>`. The agent filter is optional. Use `write:True` to request edits or `write:False` for read-only access. Use /handback for a local resume command. [Handoff details](docs/handoff.md) |
| Change course | /queue lists pending messages. Use /queue page:2 for more. /queue drop:7 removes the seventh pending reply. /redirect cancels the active turn, clears the queue and sends a replacement prompt. |
| Stop or reset | Tap **Stop and clear queue** or use /stop. Existing edits and unsent staged files remain. /reset starts fresh and clears the schedule, staged files and any undelivered answer. Discord and CLI history remain. |
| End a session | Use /close to terminate all work, release the session and archive the thread. Deleting the thread also terminates it. Archiving alone preserves the session and schedules. |
| Check a project | /status shows elapsed time and settings. /diff shows Git branch and changed filenames, including pre-existing changes. |
| Adjust the lead | /tune accepts a model ID, effort (including Codex `xhigh`), persona and notification switch when idle. Use default to clear overrides. Reviewer and architect personas enforce read-only access. |
| Change provider | /switch takes a new lead and a brief. It clears the schedule, sessions, model and effort, preserves the thread and strategy, and sends only your brief to the new session. |
| Send context | Send up to 10 files per message. For more, caption each group `!add`, then send `!send Review all files` once. [Limits and local transcription](docs/presentation.md) |
| Set a check-in | /schedule in a read-only thread starts after a delay in minutes. Choose once, daily or weekly. Set a positive total run count for repeats. /unschedule cancels future runs. |
| Keep a thread visible | `/keepalive` shows the setting. Use `/keepalive enabled:False` in a thread to opt out or `enabled:True` to restore. |
| Get a daily summary | /digest privately shows 24-hour counts and up to ten recent threads. /digest hour:13 posts daily at 13:00 UTC in the parent channel. Use hour:-1 to turn it off. |
| Receive [files on your phone](docs/presentation.md#receiving-files-on-your-phone) | Ask for a Markdown link to a workspace file. Nightwire groups linked media and fresh documents into attachments. Tap **Attach file** for older documents and other file types anywhere under the default projects folder. |
| Find a Codex output file | Codex output citations become readable paths. Use **Show in Explorer** to select the file on Windows. Older documents offer **Attach file**. Use `/resend` to refresh these actions. |
| Open a Windows folder | Link a directory like `[Wallpapers](<C:/Users/me/Moving Wallpapers>)` under your profile or Projects. Click **Open in Explorer** to open it on the Windows PC running Nightwire. Only the owner can use the button. Use `/resend` after an hour or a restart. |
| Open linked files on Windows | On file offers, **Open original** opens Markdown, text, supported documents and media on the PC running Nightwire. Markdown and text fall back to Notepad if no app is associated. **Show in Explorer** selects the file without opening it. |
| Open an HTML report | Click **Open original** to open a trusted report directly on the desktop running Nightwire. **Quick preview** offers a [sandboxed view](docs/presentation.md#opening-html-on-your-computer). |
| Replay the last answer | `/resend` retries unconfirmed delivery first, then uses Discord history on later requests. No model call. It can recover generated Codex images if the latest saved turn matches the Discord answer and the files still exist. |
| Find a command | `/help` opens a private guide in the parent or a task thread. Search by command or keyword, such as `/help topic:status`, `/help topic:effort` or `/help topic:audio`. |

By default, Nightwire posts a silent reminder after **23 hours and 50 minutes without a message** in each linked thread. Regular messages reset the timer. The reminder uses no agent credits and never mentions you. It can [reopen an archived thread](https://docs.discord.com/developers/topics/threads#active--archived-threads), including one you archived manually. Disable keepalive before archiving a thread you want to stay hidden. Locked and closed threads are skipped. The setting survives restarts. After downtime, Nightwire sends at most one overdue reminder per thread.

Nightwire listens for thread deletions and checks uncached threads at startup and every five minutes. A confirmed deletion clears queued messages, schedules, thread settings, activity and session mappings. Local CLI history and existing edits remain. Reopening a closed thread does not restart the agent. Use /resume in the parent channel to reconnect saved history.

Nightwire places no fixed cap on queued follow-ups or concurrent threads, even when they can all edit the same directory. Host resources and provider rate limits can still affect response times. Separate threads share the files and Git index in a checkout. Use separate worktrees for overlapping edits or Git operations. Nightwire has no overall turn time limit. Use `/status` to check a long run and `/stop` to cancel it. A stalled turn can keep the laptop awake and delay a graceful update until stopped. If final Discord delivery raises an error, the latest undelivered answer per thread stays in the local sessions database until resent, superseded, reset or closed. Pending prompts and images are stored in the local sessions database until claimed or discarded. Failed turns leave pending follow-ups available for review. A graceful restart drains active turns and resumes pending replies after checking permissions. Interrupted turns are never replayed automatically. Check `/board inbox:True`, then inspect `/queue` and use `/queue resume:True` or `/stop`.

### Sleep, reconnects and overnight work

Nightwire automatically requests that the host stay awake while agents are working. One request covers all active threads. It releases when the last agent finishes, fails, stops or waits for a Discord decision. The display can turn off. This leaves your usual power settings in place.

| Command | What it does |
| --- | --- |
| `/awake test:True` | Checks that the host accepts a temporary sleep request. Run this before the first overnight job. |
| `/awake` | Shows whether a request is active, idle, starting, unavailable or disabled. |
| `/awake enabled:False` | Disables automatic sleep prevention across threads. Use `True` to re-enable it. The choice survives restarts. |
| `/health` | Shows the power request, last history scan, number of recovered messages and threads needing a retry. |
| `/recover` | Checks linked threads for missed owner replies immediately. |

Native Windows calls SetThreadExecutionState directly on the worker event loop. Windows under WSL uses [SetThreadExecutionState](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setthreadexecutionstate) through Windows PowerShell. Native Linux uses systemd-inhibit and macOS uses caffeinate. Leave the lid open. Closing it, selecting sleep or a low battery can still suspend the computer. A sleeping machine cannot wake itself in response to Discord. Pending decisions remain open while the turn is active. See [timeouts and limits](docs/limits.md) for individual operation deadlines.

Nightwire checks private thread history on startup, after reconnects, on detecting a sleep gap and about once a minute. It can recover normal owner messages and supported attachments that Discord still retains. It cannot reconstruct offline slash commands or button clicks. On first installation of this feature, tracking starts at startup so old messages cannot unexpectedly execute. See [recovery behavior](docs/maintenance.md#recovering-missed-replies).

Schedules are checked every 30 seconds while connected. A thread has one schedule. New schedules replace old ones. A missed interval leads to one catch-up run when the thread is idle. The scheduler consumes the run before launching it to avoid duplicates after a crash. /stop does not cancel future runs. Scheduled prompts are stored in plaintext in the local SQLite database. Only schedule work you are comfortable sending to the model later.

See the [project comparison and remaining gaps](docs/comparison.md).

## Keep it running on Linux

After the initial setup, wait for active turns to finish. From a regular Linux or WSL terminal with a working systemd user session, run this once.

```sh
cd ~/Projects/nightwire
./service install
```

This enables the user service at login, stops an existing foreground supervisor or orphaned worker for this checkout with SIGTERM, and starts the service using the saved release. **Switching interrupts active turns.** The installer checks for the saved config, token and user service manager first. It preserves sessions and refuses to overwrite a different unit. Check `/health` in Discord after startup.

| Command | Effect |
| --- | --- |
| `./status` | Show service status and the supervisor or worker holding the configuration lock. |
| `./logs` | Follow both local logs. Ctrl+C stops viewing logs and leaves the bot running. |
| `./stop` | Stop Nightwire, including a verified orphan worker. Login startup stays enabled. |
| `./start` | Start the installed service in the background. Without the service this runs in the foreground. |
| `systemctl --user disable --now nightwire` | Stop the service and disable login startup. |

The unit expects this checkout at `~/Projects/nightwire` and the CLIs on its PATH. Closing the terminal leaves the service running while the user manager is active. Shutting down WSL stops it. Without systemd, keep `./start` in a persistent terminal. See [maintenance](docs/maintenance.md) for recovery.

## Permissions and privacy

Use your own authenticated [Codex CLI](https://developers.openai.com/codex/noninteractive/) or [Claude Code](https://code.claude.com/docs/en/cli-reference) installation. Codex was tested with 0.177.4. Claude requires 2.1.248+ for restricted mode. Each CLI uses its normal local login. The runner passes an allowlist including HOME, absolute PATH entries and locale variables, so API-key-only shell setups won't work. Normal model usage charges or quotas apply.

In full-host mode Codex uses `danger-full-access` and loads normal CLI configuration. Claude runs with its native tool set and `bypassPermissions`. Koji uses its own shell and worker permissions. These modes skip command approvals that a terminal client might otherwise display. Existing Koji checkpoints can still require decisions. Nightwire preserves the service environment allowlist. Shell startup files, interactive prompts and terminal-only environment variables can differ. See [interactive permissions](docs/interactive.md).

**Read-only still allows disclosure of readable files.** Codex in particular may read outside the repository. Use a dedicated account or isolated machine with only the files and credentials you trust the agents to access. Keep secrets outside writable projects. Only grant edits to Nightwire itself if you trust the agent with the bot installation. Protect the owner account with MFA. Prompts and replies are visible to Discord and the model provider. The bot stores thread mappings beside the config, and the CLIs may save transcripts.

## Checks

Run `.venv\Scripts\python.exe -X utf8 -m unittest discover -v` on Windows or `.venv/bin/python -m unittest discover -v` on POSIX for offline tests. If no slash commands appear, check the server ID and guild installation. If ordinary replies fail, check [Message Content Intent](https://docs.discord.com/developers/events/gateway#message-content-intent). If an agent fails, verify the CLI version and local login under the service account, check the repo path and use /reset if the session history was removed.
