# Operating limits

Nightwire runs on native Windows. A single Discord owner controls one private channel. The default role must have an explicit View Channel deny. People with other explicit access or administrator privileges may still see messages. Writable full-host sessions can change files and run commands as the current account.

Use `/permissions` to inspect thread and default settings. Read-only turns, compare mode and restricted personas can limit changes. Schedules require an idle read-only thread. A session in use by another Codex writer must be released before resuming. Never delete a live writer lock.

Codex supports live follow-ups during solo work. Other agents and swarm turns may queue follow-ups. Uncertain delivery after interruption requires owner review. A held legacy file may need to be resent. Discord controls attachment size and message length. See [presentation](presentation.md) for local preview and voice requirements.

The [maintenance guide](maintenance.md) covers supervisor deadlines and rollback. GPU telemetry depends on available Windows performance counters. API credit estimates depend on the balance and renewal date you supply.
