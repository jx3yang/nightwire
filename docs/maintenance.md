# Windows service and release recovery

## First native migration

Build both executables using [the installation instructions](../README.md). From the repository root run `.\native\target\release\nightwire.exe migrate` after the active turns finish. Do this once. The older updater expects a Python package and cannot load a native-only branch.

Migration verifies the Discord login and registered commands, checks for active work, saves the prior task XML, requests cooperative shutdown, installs the release, registers the logon task and waits for the gateway. An installation failure attempts to restore the prior state and task. The profile lives under `%LOCALAPPDATA%\Nightwire`. Existing tokens, thread bindings and CLI histories stay in place. Preserve the old installation files until you verify the migration.

The old task definition and first legacy state backup are under `runtime/task.before-install.xml` and `runtime/state.before-native.json`. Restoring those requires stopping the native task first and having the original launcher and interpreter available. Native `/rollback` selects a native snapshot. Immediately after a first migration that is a duplicate baseline.

## Routine operation

In [unified mode](session-api.md#one-supervisor-for-discord-and-the-session-api), one service update replaces the Discord adapter and Session API together. Confirm the API with `.\desktop.cmd Status` after the online notice. A supervisor stop or migration affects both sets of runners. Check desktop activity as well as Discord before using either command.

### Activating a local build with other sessions

1. Check `/health`. If **Independent runners** is missing, wait until idle and run `.\native\target\nightwire-ready\nightwire.exe migrate` once after a READY build. This replaces the supervisor too.
2. Use `/update source:local` for a verified checkout or `/update` for GitHub main. Both can proceed during active agent work. A second request leaves the first in place. Initial approvals, startup, and in-flight delivery can delay the handoff.
3. During maintenance keep posting messages and attachments in existing threads. Leave them in Discord. Agent work continues, but delivery and steering pause until the app reconnects. Slash commands and buttons must wait for the online notice.
4. Check `/health` for the release and reconnected count. Steer a test turn and check its original card and receipt. Check `/queue` for held replies and use `/resend` for a missing saved answer. If a release regresses, wait until idle and use `/rollback`.

Only the accepted Discord app runs schedules. Hourly reports and daily digests claim their time slot in SQLite before sending. If delivery is uncertain, that occurrence can be skipped to avoid sending twice. A supervisor or machine shutdown still interrupts agent processes. Review interrupted turns before retrying.

### Commands

- Use `/health` for worker and supervisor labels, memory, latency and queue counts. `/recover` checks Discord history. Review interrupted work before explicitly resuming a queue.
- `/restart` waits for work to finish. The force option interrupts running work. `/update` fetches GitHub main. `/update source:local` includes local source edits. After the first upgrade with listener support, restart the Windows service once when idle to load the new supervisor. Discord `/restart` only reloads the worker.
- `/rollback` changes code. It cannot undo agent edits or database writes. A new supervisor executable is picked up at the next service start.
- If Discord is unavailable, use the native executable with `status`, `doctor` and `restart`. Logs are `logs/native-worker.log` and `runtime/supervisor-native.log` inside the profile. Keep private content and credentials out of reports.

See [the supervisor guide](../native/supervisor/README.md) for isolated build rehearsals.
