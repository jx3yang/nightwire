# Windows service and release recovery

## First native migration

Build both executables using [the installation instructions](../README.md). From the repository root run `.\native\target\release\nightwire.exe migrate` after the active turns finish. Do this once. The older updater expects a Python package and cannot load a native-only branch.

Migration verifies the Discord login and registered commands, checks for active work, saves the prior task XML, requests cooperative shutdown, installs the release, registers the logon task and waits for the gateway. An installation failure attempts to restore the prior state and task. The profile lives under `%LOCALAPPDATA%\Nightwire`. Existing tokens, thread bindings and CLI histories stay in place. Preserve the old installation files until you verify the migration.

The old task definition and first legacy state backup are under `runtime/task.before-install.xml` and `runtime/state.before-native.json`. Restoring those requires stopping the native task first and having the original launcher and interpreter available. Native `/rollback` selects a native snapshot. Immediately after a first migration that is a duplicate baseline.

## Routine operation

### Activating a local build with other sessions

1. Check `/health`, `/board inbox:True` and the affected threads’ `/queue`. Note the current release. Finish decisions and active turns, including the one preparing the change. Choose a gap between scheduled jobs.
2. Once idle, use `/update source:local` from the command channel. Check the working tree first because local edits are included. Avoid force restart. Wait for the online notice before using slash commands. The currently running build controls the drain.
3. Check the release in `/health`, run `/recover`, then inspect the board and queues again. Review held messages before resuming. Use `/resend` for a missing saved answer. For a live smoke test, steer a test turn while a second thread is busy and confirm each receipt and Stop button stays in its own thread.
4. If activation was skipped, verify the original release is online before retrying. If a promoted worker regresses, wait for idle and use `/rollback`. Check the release and inbox again.

Both update sources wait for idle. While an update is queued, keep starting turns, creating threads and steering. Automatic follow-ups run before the update. A continuous stream of work can postpone it indefinitely. A second request leaves the first one in place. During maintenance keep posting ordinary messages and attachments in existing task threads. Leave them in Discord until the new worker picks them up. The listener acknowledges messages during builds and tests. During the brief gateway swap you may see no acknowledgement. The returning worker scans history automatically, with existing interruption and held-queue rules. Slash commands and buttons must wait until the online notice. Restart and rollback still close admission immediately. A trial worker rehearses inbox activation in a rolled-back transaction before signaling readiness. This checks recovery logic but cannot guarantee a later disk write will succeed.

### Commands

- Use `/health` for worker and supervisor labels, memory, latency and queue counts. `/recover` checks Discord history. Review interrupted work before explicitly resuming a queue.
- `/restart` waits for work to finish. The force option interrupts running work. `/update` fetches GitHub main. `/update source:local` includes local source edits. After the first upgrade with listener support, restart the Windows service once when idle to load the new supervisor. Discord `/restart` only reloads the worker.
- `/rollback` changes code. It cannot undo agent edits or database writes. A new supervisor executable is picked up at the next service start.
- If Discord is unavailable, use the native executable with `status`, `doctor` and `restart`. Logs are `logs/native-worker.log` and `runtime/supervisor-native.log` inside the profile. Keep private content and credentials out of reports.

See [the supervisor guide](../native/supervisor/README.md) for isolated build rehearsals.
