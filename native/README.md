# Native Windows architecture

The Windows logon task starts a [supervisor](supervisor/README.md) that owns the profile lock. It verifies the selected release and runs the Discord worker in a Windows Job Object. The worker acknowledges gateway readiness and waits for supervisor acceptance before processing work. Task Scheduler restarts the supervisor on failure.

- `worker/src/main.rs` handles Discord dispatch, per-thread sequencing and active turns.
- `worker/src/service.rs`, `setup.rs`, `schema.sql` and `commands.json` handle setup, the scheduled task, SQLite and guild command registration.
- `agent` speaks Codex app-server JSON over stdio. `worker/src/claude.rs` streams the Claude CLI. `worker/src/koji.rs` launches `koji-code.exe bridge` for a single turn with JSONL on stdin and stdout.
- `worker/src/providers.rs` reads Claude metadata and local Koji DPAPI checkpoints. `history.rs` handles Codex session discovery and writer locks.
- `worker/src/output` handles local rendering, attachments and loopback HTTP previews. `admin` implements settings, optional native voice transcription and account tools.
- `jobs` tracks child processes and terminates descendants on cancellation or abrupt exit.

Use the [root build instructions](../README.md) and [release guide](UPDATES.md). The release profile does not require a virtual environment.

Nightwire requests optional Koji events with `KOJI_NIGHTWIRE_EVENTS=1` on the bridge process. Older builds can ignore it. New builds report settings, temporary streaming drafts, and numeric request and command timings. Health sums reported input tokens and replay bytes trimmed across requests in the selected period. These are cumulative measurements, not the current context size.
