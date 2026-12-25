# Nightwire for Windows in Rust

On a prepared Windows checkout, use `/update` in Discord. Wait for **Nightwire is back online · Rust**, then check `/health`. The worker reuses your registered Discord commands, private channel, credentials and thread database. The first successful update also transfers the existing Windows logon task to the Rust supervisor when Task Scheduler permits it. See [preparation, verification and rollback](UPDATES.md).

## Build and check

Run from the checkout in PowerShell with stable Rust MSVC, rustfmt, Clippy, Visual Studio C++ build tools and the Windows SDK. The script also discovers a sibling workspace toolchain in C:\Projects\.tools. The first Cargo build downloads dependencies.

~~~powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\native\verify.ps1
~~~

This builds the three executables under native\target\release and runs tests. If installed, the offline check reads config.toml and counts the owner's Codex bindings with SQLite opened read-only. It does not open the token, connect to Discord, run a model, or verify individual rollouts. For another profile use -Config with an absolute path. The helper and supervisor have separate [process tests and benchmarks](jobs/README.md) and [recovery tests](supervisor/README.md).

## Which executable does what?

- nightwire-supervisor.exe owns the worker job and handles startup, retry and stop. With --worker it runs the native worker. Without that flag it can supervise a provisioned Python release, including its update protocol.
- nightwire.exe handles the Discord gateway, REST requests and Codex over stdio. Each turn runs in its own Windows Job Object. The power request is released when the turn ends. The worker samples its own memory and CPU every 30 seconds.
- nightwire-job.exe is a compatibility helper for Python checkouts. The Rust worker uses the job library directly. The compatibility helper benchmark measures only wrapper overhead.

## Trial and rollback

Use a provisioned test profile first. The bot must already have Nightwire commands registered and message content enabled. Keep the profile private to your Windows user. The native worker requires an explicit View Channel deny for the default role on the configured text channel. Only the configured owner can run commands. A writable session with network and full host enabled can change the whole machine.

Use `nightwire.exe --preflight CONFIG` to verify the Discord login, private channel and command registration over HTTPS without opening a gateway or sending messages. Never run two workers for the same profile. Direct testing of the [native supervisor](supervisor/README.md#invocation) is separate from the Discord update path.

The worker uses the shared SQLite profile. It adds private tables for saved answers, pending follow-ups and automatic recovery. Before rolling back with `/rollback`, resolve any native follow-ups with `/queue`. Python cannot process pending entries in the native queue. Ambiguous interrupted work needs manual review. Legacy attachments and approval requests remain in the Python queue.

## Supported workflows

The worker routes the existing Discord commands. Use `/help` for topics and `/health` to identify both the worker and supervisor.

- Start, resume, browse or hand back sessions. Use Codex, Koji or Claude and compare or review a result with `/swarm`.
- Inspect context and settings, choose a persona, change access, approve individual turns, steer, redirect, stop or manage a queue.
- Upload files, stage batches with `!add` and `!send`, transcribe configured voice messages and open or attach local artifacts. Use `/resend` to repeat an answer without model costs.
- Schedule work, configure thread reminders, check the board and digest, and monitor account pace, resource use and latency.
- Use the existing update, restart, rollback and `/ship` workflows. The last command deploys a local checkout and requires matching prepared artifacts for Rust edits.

## Implementation boundaries

The normal Windows worker, Discord gateway, supervisor, scheduler, Codex transport and process tracking run in Rust. Python remains installed for setup, verified release builds, Koji, some history and administration commands, and complex rendering. HTML previews can keep a helper alive for an hour. GPU metrics depend on available Windows performance counters. Live steering is specific to solo Codex turns. A held legacy binary queue entry may need a resend or rollback.

A command route check covers registration names. It does not prove every option, button or remote provider works. Test actual delivery with a disposable thread after cutover. The offline suite exercises synthetic Discord events, session data, command handling and process trees. Run `native/task_trial.py` on Windows to test a disposable scheduled task without Discord. It has no logon trigger and the script unregisters it on completion.
