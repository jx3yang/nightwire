# What can interrupt a Nightwire session?

Nightwire sets no overall turn deadline. A busy agent can run overnight. So can a hung process. Check `/status`, `/board inbox:True` and `/queue` before interrupting work. **Stop and `/stop` cancel the turn and clear pending replies.** Neither undoes edits. Use `/unschedule` separately to cancel future runs.

## Work and decisions

An active Codex turn can be waiting for its response stream. The working card reports time since the last visible agent activity. Nightwire posts an update when Codex reports a retry for that turn. Silence alone does not establish a connection failure. Nightwire leaves the turn running unless you stop it.

| Area | Behavior |
| --- | --- |
| Concurrent work | Each thread runs one turn at a time. Independent threads run concurrently, subject to the machine and provider. A live Codex writer must release a saved session before another process resumes it. |
| Follow-ups | Live steering sends one request at a time to preserve order. During decisions, eligible text and files wait for the turn to continue. Staged batches with non-image files, explicit separate turns and maintenance can queue replies for later turns. There is no fixed count cap. SQLite and available disk space matter, especially for images. `/queue` shows six previews per page. Drop numbers refer to the current queue and shift as work starts. |
| Decisions | Buttons last for the active turn. Silence grants nothing. Work waiting on a decision releases its keep-awake request. A pending decision can delay a graceful update indefinitely. A worker restart ends the old controls. |
| Structured questions | Multiple batches are supported. Each question has up to 25 distinct button choices. Free-form, multi-select and secret requests are unsupported. An unsupported blocking request can end the turn. A normal text message cannot grant permission. |
| Access | Owner, server, private channel, workspace checks and explicit approvals still apply. Compare, reviewer and architect remain read-only. Native elevation requests are declined. A writable agent with full host enabled defaults to unrestricted [full host](../README.md#windows-powershell-from-wsl2). The fallback PowerShell tool runs outside the Linux sandbox and has a 60-second script timeout, a 16,384-character input and 32 KiB output limit. |
| CLI and provider | CLI errors, provider quotas, context limits and process exits can still end work. A single CLI protocol line over 8 MiB can fail a turn. Review mode sends up to 24,000 characters of the lead answer to the reviewer. Model support for a chosen effort level varies. |
| Schedules | One finite read-only schedule per thread. First delay is 1 minute to 365 days. Daily or weekly repeats require a positive count. After downtime only one missed occurrence runs. A claimed job is never automatically repeated. |

## Delivery and recovery

| Area | What happens at the limit |
| --- | --- |
| Discord outage | An expired slash command must be resubmitted. A failed working-card send leaves the prompt queued for retry. A failed final send can leave completed edits with no answer in Discord. Inspect the workspace before resending. |
| Live updates | Card edits are throttled to once per two seconds. Progress and commentary delivery have five-second budgets. Slow updates can be skipped. After a turn finishes, Nightwire waits up to two seconds for a pending steering acknowledgement. Uncertain input is never replayed. |
| History | Four concurrent reads, 100 messages per thread per page, 30 seconds for each page fetch. Full pages trigger another pass. Attachment processing runs outside the page deadline. Checks run on reconnect and roughly once a minute. Failed or interrupted work holds pending replies for review. |
| Attachments | A download has 20 seconds. Send up to 10 files per message or stage up to 100 with `!add`. Nightwire preserves original uploads without a per-image or total byte cap. Discord and agent limits still apply. Large batches use memory and queued or staged files use local disk. The first 64 KiB of whole UTF-8 text files can go inline. A single configured voice note can be up to 2 MiB and two minutes. A failed download may need resending. Replies over 50,000 characters use a Markdown attachment when possible. |
| Lookups | The session browser expires after five minutes of inactivity. Reopen it with `/sessions`. Autocomplete returns up to 25 matches. `/diff` reads up to 1,700 bytes in eight seconds. `/usage` and `/gpu` each have a 15-second probe. Context estimates inspect the last 2 MiB of a transcript and may be unavailable. |

## Service lifecycle

- The sleep helper starts within 12 seconds and receives a pulse every 20 seconds. A 90-second lapse releases the sleep request so a crash cannot keep the laptop awake indefinitely.
- Graceful maintenance waits for active turns. A failed or stopped turn can cancel an update. A forced restart interrupts work. See [maintenance and recovery](maintenance.md).
- The supervisor allows 90 seconds for worker startup, with a separate 30-second acceptance wait inside the worker. Git operations, dependency installation and release tests have separate deadlines. A failed build leaves the previous release available. Repeated early failures can trigger rollback, and five consecutive failures can stop the supervisor. Recognized connection outages on a known-good release retry with backoff.
- Check `~/.config/nightwire/logs/worker.log` and `supervisor.log` for the failed operation and time in UTC. Each log rotates at 5 MiB with four backups.

## Nightwire policy inventory

The tables above cover numeric limits and timeouts. The following checks are enforced by Nightwire itself. Discord permissions, API rate limits, CLI capabilities, account quotas, operating system permissions and WSL availability also affect what succeeds.

### Who can act and where

- [Discord routing](../nightwire/discord_bot.py) requires a single configured human owner, guild and parent channel hidden from the default role. Other roles with explicit channel access may still read messages. New chats and session browsing use the parent. Thread actions use owned threads under that parent. Buttons and autocomplete recheck access. Normal replies and messages are accepted from the owner. Bot messages, webhooks, edits and duplicate deliveries do not launch turns.
- Commands require a valid initial Discord acknowledgement. Expired interactions must be sent again. Thread names are single-line, nonempty and limited to 100 UTF-16 units. Mentions in agent output are suppressed. Nightwire controls owner notifications. Avatar changes require an explicit apply request.
- [Setup](../nightwire/setup.py) refuses to overwrite an existing configuration. [Configuration](../nightwire/config.py) validates numeric IDs, existing directories, boolean flags and local voice model paths. A token file cannot be group or world accessible. Legacy project settings are ignored.

### Working directories and permissions

- New chats and swarms start in `C:\Projects` on Windows and `~/Projects` on Linux and macOS. Resumes keep their original folders. Nightwire scans no repositories. `/diff` requires a Git checkout in the starting folder. `/ship` accepts a writable editing thread in the Nightwire checkout or in the default projects folder containing it.
- [Threads](../nightwire/manager.py) keep their original directory and access choices. Missing folders, symlink substitutions and directories overlapping private state block work. Default changes skip busy, unavailable, explicitly configured and read-only threads. Permission changes may require an idle thread, an empty queue and removal of a schedule.
- New installations default to automatic writes, networking and full access as the OS user, including Windows on WSL. Existing saved preferences survive updates. Current turns keep their original settings. A Windows opt-out on WSL or disabling networking prevents native full host. Disabling full host alone leaves the separate PowerShell grant for Codex and Koji.
- [Codex](../nightwire/interactive.py) verifies app-server session, folder, sandbox and approval policy before sending a prompt. Restricted turns disable apps, hooks and plugins and verify network access. Unsupported protocol requests can stop a turn. [Runners](../nightwire/runners.py) filter the inherited environment, validate model names, effort and session IDs and reject missing or invalid results.
- [Koji](../nightwire/koji_bridge.py) and workers use native Bash by default. Restricted turns use Codex sandbox. Koji retains its command limits and API costs. Claude uses its native tool set in full host. Restricted Claude uses read/search and optional file edits without Bash, MCP or slash commands.
- [Session handoff](handoff.md) checks agent, session ID and original directory. A session cannot be bound twice, including as a comparison peer. A live Codex writer blocks resume. An already linked session points back to its thread. Switching requires a different agent and a brief. Reset clears schedules, staged uploads and peer sessions. Closing or deleting a thread cancels work and releases the binding. Archiving alone preserves it.

### Messages, files and output

- [Steering](../nightwire/steering.py) is available during eligible solo Codex turns. Text and ordinary file uploads can steer. A recovered message, explicit separate turn or staged batch with non-image files can put subsequent messages behind it. Steering pauses for decisions. Receipt confirms delivery to the turn and cannot prove the model used the input.
- [Recovery](../nightwire/recovery.py) deduplicates by message ID. Invalid uploads and rejected replies can be marked handled and need resending. Held queues can block new replies. A changed server, channel, unavailable directory or unexpected attachment can prevent queue restoration. The idle connection watchdog can request a restart after two failed probes. Active tasks defer that restart.
- [Uploads](../nightwire/uploads.py) reject empty files, path separators, control characters and invalid declared images. Whole UTF-8 files fitting the inline budget become untrusted JSON. Other files use numbered temporary paths for the turn. Only Discord voice messages require transcription. Regular OGG or Opus uploads remain files. Transcripts are capped at 8,000 characters.
- [Exports](../nightwire/exports.py) recognize Markdown links outside fenced code, deduplicate paths and reject traversal, symlinks, hard links, empty files, changed snapshots and oversized uploads. Under the default projects folder any extension can be offered. Elsewhere files must be inside the thread folder with a supported extension and no hidden components. Media and newly modified supported documents can attach automatically. Other files need an owner click within one hour. Batches hold up to ten files and just under 25 MiB, subject to the server limit.
- [HTML previews](../nightwire/previews.py) use loopback links with random tokens, verify the host and thread folder, restrict asset types and paths and sandbox browser content. External requests, hidden assets and parent paths may fail. Opening the original file on the host uses a separate owner action. [Math rendering](../nightwire/equations.py) falls back to text for unsupported or oversized expressions.
- Progress exposes public commentary and activity labels. It omits raw command streams and internal reasoning. Final answers split to fit Discord messages. A delivery failure can occur after the CLI finishes. Check the working directory and use /resend for an available previous answer before spending another model turn.

### Automation and updates

- [Background jobs](../nightwire/clockwork.py) skip inaccessible, locked or busy threads for scheduled work. Keepalive checks use the last activity time and a 23-hour-50-minute interval, skip locked or opted-out threads and pause during maintenance. Repeated unavailable hourly usage reports may be suppressed.
- [Maintenance](maintenance.md) requires a supervisor and completed startup checks. Only one action can be pending. Force applies only to restart. Rollback requires a previous healthy release. /ship requires an idle writable editing thread in the Nightwire checkout. Only an explicit owner command requests deployment.
- [GitHub builds](../releases.py) require the official origin, clean release inputs and a main branch containing both local HEAD and prior tracked history. Local builds can include uncommitted changes. Release inputs are limited to selected source, test and packaging files. Symlinks, unexpected file types, missing files, changed snapshots, invalid dependencies and nested builds can fail validation. Staged tests and startup checks must pass.
- [Supervisor](../supervisor.py) and worker locks prevent duplicate instances for one configuration. Startup verifies database and channel access. A failed trial may roll back. Active code runs from a snapshot, so editing the checkout or pushing a commit alone does not change a running worker.
