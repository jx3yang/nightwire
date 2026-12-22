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
