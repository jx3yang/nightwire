# Restart and update Nightwire from Discord

## Enable the supervisor

Wait for active work on the old version to finish. Stop the old foreground bot with Ctrl+C once, then run the following in the checkout.

```sh
cd ~/Projects/nightwire
./start
```

For a background service, use [the one-time installation command](../README.md#keep-it-running-on-linux) instead. If closing the terminal left a worker behind, use `./status` and `./stop` in WSL. Never delete the lock file. The service installer also handles that handoff. Run only one instance. In the private channel, check that `/health` says **supervised**. A direct `nightwire run` starts a standalone bot without restart controls.

## Choose what should happen

| Command | Effect |
| --- | --- |
| `/restart` | Finish active turns and reload configuration on the current release. |
| `/restart force:True` | Interrupt active turns, including during a pending restart. Existing edits remain. |
| `/update source:local` | Stage and test the current checkout, including uncommitted and nonignored untracked Python files in nightwire and tests. |
| `/update` | Fetch main from jx3yang/nightwire on GitHub. Require clean release inputs and fast-forward history. Leave the working tree and local branch untouched. |
| `/rollback` | Switch to the previous healthy release if one exists. |
| `/ship prompt:Show the current release in /help` | Request the edit in a writable Nightwire thread and deploy the local checkout after a successful turn. |

Only the configured owner can issue these commands in the private channel or its threads. Plain messages and model output never request deployment. For review before deployment, request the edit in a normal message, inspect `/diff`, then run `/update source:local`. Check the checkout before local deployment, especially if a GitHub release has advanced beyond the local branch.

## Let Nightwire edit itself

If Nightwire is under the default projects folder, open a writable chat with `/ask prompt:Explain how Nightwire handles /help`. Use `/ship` in that thread. Review the approval request. A completed turn triggers deployment even if the answer says no files changed. An agent error, cancellation, failed answer delivery or another active turn failing during the drain cancels the update. Stop the edit with `/stop` before completion to cancel.

**Only deploy trusted code.** The launcher uses a private copy of supervisor.py and releases.py. It builds a separate environment and runs tests with a temporary home and filtered environment. Code and tests still run as your OS user and can access that user’s files. A release includes Python application and test modules, the two launcher modules and pyproject.toml. Updating the running launcher itself requires a local stop and `./start --refresh-launcher --refresh` from a trusted checkout.

## During a restart

Nightwire waits for active turns, saves pending replies, then disconnects for the build and reconnect. Answer any outstanding approvals while it waits. Wait for the **back online** notice before using slash commands. The history check catches ordinary thread messages sent while offline once tracking has started. Nightwire reports the outcome to the requesting thread or the private parent if the thread disappeared.

A replacement must connect, sync commands, check SQLite and verify channel permissions before activation. Failed builds keep the current version. Failed trial startup restores it. Repeated early crashes can trigger an automatic rollback. The supervisor limits repeated crashes. A refreshed launcher retries recognized connection outages, HTTP 429 and server errors on a known-good release with backoff up to one minute. Bad login credentials or persistent configuration errors still require intervention.

### If release tests fail

The worker disconnects while the supervisor builds and tests a candidate. If tests fail, the supervisor starts the working release again. The updated launcher allows five minutes for the suite and reports up to two failing test names when unittest supplies them. Raw test output stays out of Discord. A timeout is reported separately.

On Windows, `/update` replaces the worker. To pick up launcher changes, wait until all threads are idle, then run `.\windows.ps1 stop`, `.\windows.ps1 refresh-launcher` and `.\windows.ps1 start` from the trusted checkout in PowerShell.

### If a tested release rolls back

Run `python3 -I -B .agents/skills/nightwire-debug/scripts/check.py` from the checkout. **Latest trial** shows the last stage reached by a replacement worker and a safe error category when available. The local record at `~/.config/nightwire/runtime/last-trial.json` contains no Discord messages or credentials. Older releases may have no record. The worker retries temporary connection failures up to three attempts before activation, subject to the launcher's startup deadline. A refreshed launcher can retry an offline candidate once without rebuilding it. Login rejection and permission failures still stop the trial.

Only an accepted worker activates history tracking. The first upgrade from a release without tracking starts a fresh history boundary at worker startup. Wait for the online notice during that upgrade. Later upgrades keep the last scanned position when the preceding release tracked messages.

## Recovering missed replies

After upgrading, use `/health` to check the last history scan. The bot needs Read Message History on the private parent and access to each thread. `/recover` checks immediately. A locked thread or temporary Discord failure defers that thread. Resolve the issue, then wait for the next check or use `/recover`. Messages deleted from Discord before receipt are unavailable.

After a disconnect, `/health` shows disconnects and expired commands since startup. A watcher delay means a scheduled check ran late. Sleep, a clock change or a busy event loop can all cause this. Nightwire checks up to four histories at once, preserving the order within each thread.

A connected gateway can still have stalled Discord API requests. After 90 seconds without a successful history page or API check, a separate watcher checks the private parent on its next one-minute tick. Two consecutive connection failures or timeouts trigger a fresh worker on the same release under the supervisor. Active turns and maintenance take priority. A successful history fetch or a response from the parent endpoint clears the failure count. Check `worker.log` for the probe results and `supervisor.log` for retry timing.

History recovery covers regular replies in tracked threads. If Discord expires a slash command before Nightwire acknowledges it, Nightwire skips the command. Resubmit it once the bot is responsive. If only an update or the final response went missing, check `/board` and `/status` before repeating any work.

Nightwire tracks a per-thread position in SQLite. A live reply gets a Discord message ID receipt in the same transaction as the queued prompt. History scans run oldest first and discard receipts once they pass them. A newer live delivery cannot hide an earlier missing reply. Missed replies become separate turns. A live turn that already started can finish before earlier missed messages are found. `/stop` and `/reset` start a new recovery boundary for the thread. Closing a thread deletes its tracking state.

A prompt stays queued until Discord accepts the working card. If that send fails, the next scan retries before launching the agent. Once work starts, Nightwire never repeats the claimed request automatically, even if its final answer fails to reach Discord. Follow-ups after a failure or interruption are held for review. A recovered prompt can edit files under the thread's current grants, just like a normal message.

The power helper receives a heartbeat every 20 seconds while work continues. It exits when the pipe closes or after 90 seconds without a heartbeat. With WSL, run `/awake test:True` from the deployed bot to verify Windows interop in its launch environment. The ordinary Discord update activates history recovery and power management. To install the supervisor outage retry logic as well, wait for active turns to finish, stop the running launcher and run `./start --refresh-launcher --refresh` once from a trusted checkout.

Check `/board inbox:True` for interrupted work. Inspect the files before continuing. Nightwire removes each prompt from the queue before execution so a crash cannot automatically repeat edits. For held follow-ups, review `/queue`, then choose `/queue resume:True` or `/stop`. Changed permissions or missing directories can prevent resumption.

## Logs after a crash

The worker and supervisor append UTC timestamps, process IDs, startup events, warnings and errors beside the selected config. The supervisor records releases, exits, retries and rollbacks. Check the end of both logs around the failure, including the previous file (`.1`) if necessary.

```sh
tail -n 100 ~/.config/nightwire/logs/{worker,supervisor}.log
```

Each file rotates at 5 MiB with four backups. The directory is private (0700) and files are owner-only (0600). Stack traces keep file names, line numbers and function names. Library messages are summarized to avoid storing credentials, Discord payloads and prompts. Console output remains available if file logging fails. A hard kill can leave only the supervisor exit record.

An existing installation gets worker logging with `/update source:local`. To enable both logs, let active turns finish, stop the running launcher, then run `./start --refresh-launcher --refresh` once from the checkout. A standalone worker produces only `worker.log`.

## Local recovery

If Discord stays offline, check the terminal or `journalctl --user -u nightwire -n 100`. Stop the service before running another copy. Run `.venv/bin/nightwire doctor` and check tokens, permissions and the CLI installation. A plain `./start` reuses the active release through the service if installed. Explicit refresh flags launch in the foreground, so stop the service first and stop the foreground process before returning to the service. Use `./start --refresh` to rebuild from a repaired checkout.

Releases and supervisor state live under `~/.config/nightwire/runtime`. Rollback changes application code only. It preserves project edits, local Git history, configuration and the shared sessions database. Keep schema changes backward compatible and back up private state before migrations.
