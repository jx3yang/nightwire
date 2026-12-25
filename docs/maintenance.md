# Windows service and release recovery

## First native migration

Build both executables using [the installation instructions](../README.md). From the repository root run `.\native\target\release\nightwire.exe migrate` after the active turns finish. Do this once. The older updater expects a Python package and cannot load a native-only branch.

Migration verifies the Discord login and registered commands, checks for active work, saves the prior task XML, requests cooperative shutdown, installs the release, registers the logon task and waits for the gateway. An installation failure attempts to restore the prior state and task. The profile lives under `%LOCALAPPDATA%\Nightwire`. Existing tokens, thread bindings and CLI histories stay in place. Preserve the old installation files until you verify the migration.

The old task definition and first legacy state backup are under `runtime/task.before-install.xml` and `runtime/state.before-native.json`. Restoring those requires stopping the native task first and having the original launcher and interpreter available. Native `/rollback` selects a native snapshot. Immediately after a first migration that is a duplicate baseline.

## Routine operation

- Use `/health` for worker and supervisor labels, memory, latency and queue counts. `/recover` checks Discord history. Review interrupted work before explicitly resuming a queue.
- `/restart` waits for work to finish. The force option interrupts running work. `/update` fetches GitHub main. `/update source:local` includes local source edits. The supervisor builds and tests while the bot is offline. Wait for the online message.
- `/rollback` changes code. It cannot undo agent edits or database writes. A new supervisor executable is picked up at the next service start.
- If Discord is unavailable, use the native executable with `status`, `doctor` and `restart`. Logs are `logs/native-worker.log` and `runtime/supervisor-native.log` inside the profile. Keep private content and credentials out of reports.

See [the supervisor guide](../native/supervisor/README.md) for isolated build rehearsals.
