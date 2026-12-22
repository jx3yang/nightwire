# What can interrupt a Nightwire session?

Nightwire sets no overall turn deadline. A busy agent can run overnight. So can a hung process. Check `/status`, `/board inbox:True` and `/queue` before interrupting work. **Stop and `/stop` cancel the turn and clear pending replies.** Neither undoes edits. Use `/unschedule` separately to cancel future runs.

## Work and decisions

| Area | Behavior |
| --- | --- |
| Concurrent work | Each thread runs one turn at a time. Independent threads run concurrently, subject to the machine and provider. A live Codex writer must release a saved session before another process resumes it. |
| Follow-ups | Live steering sends one request at a time to preserve order. During decisions, eligible text and screenshots wait for the turn to continue. Other attachments, explicit separate turns and maintenance can queue replies for later turns. There is no fixed count cap. SQLite and available disk space matter, especially for images. `/queue` shows six previews per page. Drop numbers refer to the current queue and shift as work starts. |
| Decisions | Buttons last for the active turn. Silence grants nothing. Work waiting on a decision releases its keep-awake request. A pending decision can delay a graceful update indefinitely. A worker restart ends the old controls. |
| Structured questions | Multiple batches are supported. Each question has up to 25 distinct button choices. Free-form, multi-select and secret requests are unsupported. An unsupported blocking request can end the turn. A normal text message cannot grant permission. |
| Access | Owner, server, private channel, project grants, workspace checks and explicit approvals still apply. Compare, reviewer and architect remain read-only. Native elevation requests are declined. Writable Codex with Windows and network defaults to unrestricted [full host](../README.md#windows-powershell-from-wsl2). The fallback PowerShell tool runs outside the Linux sandbox and has a 60-second script timeout, a 16,384-character input and 32 KiB output limit. |
| CLI and provider | CLI errors, provider quotas, context limits and process exits can still end work. A single CLI protocol line over 8 MiB can fail a turn. Review mode sends up to 24,000 characters of the lead answer to the reviewer. Model support for a chosen effort level varies. |
| Schedules | One finite read-only schedule per thread. First delay is 1 minute to 365 days. Daily or weekly repeats require a positive count. After downtime only one missed occurrence runs. A claimed job is never automatically repeated. |

## Delivery and recovery

| Area | What happens at the limit |
| --- | --- |
| Discord outage | An expired slash command must be resubmitted. A failed working-card send leaves the prompt queued for retry. A failed final send can leave completed edits with no answer in Discord. Inspect the workspace before resending. |
| Live updates | Card edits are throttled to once per two seconds. Progress and commentary delivery have five-second budgets. Slow updates can be skipped. After a turn finishes, Nightwire waits up to two seconds for a pending steering acknowledgement. Uncertain input is never replayed. |
| History | Four concurrent reads, 100 messages per thread per page, 30 seconds for each page fetch. Full pages trigger another pass. Attachment processing runs outside the page deadline. Checks run on reconnect and roughly once a minute. Failed or interrupted work holds pending replies for review. |
| Attachments | A download has 20 seconds. Send up to 10 files per message or stage up to 100 with `!add`. Each turn accepts 40 MiB total, including PNG/JPEG images up to 4 MiB each. The first 64 KiB of whole UTF-8 text files can go inline. A single configured voice note can be up to 2 MiB and two minutes. A failed download may need resending. Replies over 50,000 characters use a Markdown attachment when possible. |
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
- [Setup](../nightwire/setup.py) refuses to overwrite an existing configuration. [Configuration](../nightwire/config.py) validates numeric IDs, existing directories, boolean flags and local voice model paths. A token file cannot be group or world accessible. Project aliases use 1–32 lowercase letters, digits, underscores or hyphens. [Discovery](../nightwire/projects.py) scans immediate visible Git directories and worktrees, skips symlinks and protects the config and token. Existing aliases retain their assignments.

### Working directories and project selection

The working directory is the folder where the agent starts running commands. For example, `git status` in `~/Projects/nightwire` checks the Nightwire repository. In `~/Projects` the same command may fail because the parent folder contains several repositories and has no Git history of its own.

- `/ask` starts in `~/Projects` when you omit the project. Choosing a project starts in its mapped folder. `/swarm` requires a project.
- `/sessions` can filter by project. `/resume` uses the saved directory and checks that any selected project matches it. More than one alias for that folder can require an explicit choice.
- A general chat can have write access across `~/Projects` while a named chat in a subfolder opens read-only. Nightwire checks the named folder’s write grant separately. Full-host access also depends on the thread being writable.

**Preferred behavior, pending implementation.** Start all new chats and swarms in `~/Projects` without a project picker. Preserve the original folder for existing and resumed sessions. This would also require deciding how folder-specific write grants, `/diff` and `/ship` should work.

### What can run

- [Threads](../nightwire/manager.py) retain their original directory and agent session. A general chat needs an existing real ~/Projects directory outside private state. Saved folders must exist. Private state and its ancestors and descendants are excluded from unregistered imports. Project mappings must still match their path and permissions. Removed interactive grants can block an existing writer.
- General writes require the host setting general_writable. They cover every repository below ~/Projects. Existing exact-folder grants govern separately resumed folders. Ambiguous or unregistered folders default to read-only. An explicit per-thread choice overrides the write default. Changing defaults skips read-only, explicitly configured, busy or unavailable threads. A permission change may require an idle thread, an empty queue and removal of a schedule.
- Write mode runs automatically. Ask mode requires a Discord decision for each writable turn. Read mode still allows reading accessible files. Online access is separately granted for writable Codex and Koji turns. Windows grants require a successful PowerShell probe. Enabling network, Windows or full host checks for queued writable work. Current turns retain their original settings. Disabling Windows or full host globally clears positive overrides and preserves opt-outs.
- Full host is the default for writable Codex turns with both grants. It removes the Linux workspace boundary and uses native WSL interop. Disabling full host alone leaves the separate Windows grant in place. The fallback grants just the PowerShell tool to the turn, which still permits arbitrary Windows user commands. Remove Windows access separately to disable that route.
- [Codex](../nightwire/interactive.py) interactive turns disable apps, hooks and plugins, set native approval to never and verify the returned session, folder, sandbox and approval policy before sending the prompt. Restricted modes also verify the network flag. Unsupported protocol requests can stop a turn. The [exec path](../nightwire/runners.py) ignores user configuration. Nightwire passes a limited process environment, validates model names, effort and session IDs, and rejects missing or invalid results. Full host does not imply inheritance of all shell variables.
- [Koji](../nightwire/koji_bridge.py) and delegated workers use sandboxed Bash. The Windows route recognizes a specific PowerShell command prefix. Koji has its own session format and API costs. Claude runs restricted, with read/search tools and optional Edit and Write, without Bash, MCP or slash commands. Interactive Claude edits require an absolute path inside the working directory and approval.
- [Session handoff](handoff.md) checks agent, session ID and original directory. A session cannot be bound twice, including as a comparison peer. A live Codex writer blocks resume. An already linked session points back to its thread. Unregistered imports cannot reset or switch agents. Switching requires a different agent and a brief. Reset clears schedules, staged uploads and peer sessions. Closing or deleting a thread cancels work and releases the binding. Archiving alone preserves it.

### Messages, files and output

- [Steering](../nightwire/steering.py) is available during eligible solo Codex turns. Text and image-only follow-ups can steer. A recovered message, explicit separate turn or non-image attachment can put subsequent messages behind it. Steering pauses for decisions. Receipt confirms delivery to the turn and cannot prove the model used the input.
- [Recovery](../nightwire/recovery.py) deduplicates by message ID. Invalid uploads and rejected replies can be marked handled and need resending. Held queues can block new replies. A changed server, channel, interactive setting, unavailable directory or unexpected attachment can prevent queue restoration. The idle connection watchdog can request a restart after two failed probes. Active tasks defer that restart.
- [Uploads](../nightwire/uploads.py) reject empty files, path separators, control characters and invalid declared images. Whole UTF-8 files fitting the inline budget become untrusted JSON. Other files use numbered temporary paths for the turn. A single OGG or Opus is treated as a voice note and rejected when transcription is disabled. Transcripts are capped at 8,000 characters.
- [Exports](../nightwire/exports.py) recognize Markdown links outside fenced code, deduplicate paths and reject traversal, symlinks, hard links, empty files, changed snapshots and oversized uploads. Under ~/Projects any extension can be offered. Elsewhere files must be inside the thread folder with a supported extension and no hidden components. Media and newly modified supported documents can attach automatically. Other files need an owner click within one hour. Batches hold up to ten files and just under 25 MiB, subject to the server limit.
- [HTML previews](../nightwire/previews.py) use loopback links with random tokens, verify the host and thread folder, restrict asset types and paths and sandbox browser content. External requests, hidden assets and parent paths may fail. Opening the original file on the host uses a separate owner action. [Math rendering](../nightwire/equations.py) falls back to text for unsupported or oversized expressions.
- Progress exposes public commentary and activity labels. It omits raw command streams and internal reasoning. Final answers split to fit Discord messages. A delivery failure can occur after the CLI finishes. Check the working directory and use /resend for an available previous answer before spending another model turn.

### Automation and updates

- [Background jobs](../nightwire/clockwork.py) skip inaccessible, locked or busy threads for scheduled work. Keepalive checks use the last activity time and a 23-hour-50-minute interval, skip locked or opted-out threads and pause during maintenance. Repeated unavailable hourly usage reports may be suppressed.
- [Maintenance](maintenance.md) requires a supervisor and completed startup checks. Only one action can be pending. Force applies only to restart. Rollback requires a previous healthy release. /ship requires an idle writable editing thread in the Nightwire checkout. Only an explicit owner command requests deployment.
- [GitHub builds](../releases.py) require the official origin, clean release inputs and a main branch containing both local HEAD and prior tracked history. Local builds can include uncommitted changes. Release inputs are limited to selected source, test and packaging files. Symlinks, unexpected file types, missing files, changed snapshots, invalid dependencies and nested builds can fail validation. Staged tests and startup checks must pass.
- [Supervisor](../supervisor.py) and worker locks prevent duplicate instances for one configuration. Startup verifies database and channel access. A failed trial may roll back. Active code runs from a snapshot, so editing the checkout or pushing a commit alone does not change a running worker.
