# Nightwire for Windows in Rust

On a prepared Windows checkout, use `/update` in Discord. Wait for **Nightwire is back online · Rust**, then check `/health`. The worker reuses your registered Discord commands, private channel, credentials and thread database. The scheduled task, Python supervisor and compatibility launcher stay in place. See [preparation, verification and rollback](UPDATES.md).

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

- `/ask` starts a solo thread at C:\Projects. Codex is the default. `/resume` locates an existing session or links to its bound thread. Koji uses a Python bridge. Claude uses the native CLI.
- `/status`, thread read/write `/permissions`, text and image prompts, live Codex steering, `/stop` and `/resend` for the last native answer. Other agents queue text follow-ups.
- `/recover` and periodic history catch-up, `/queue` with resume or flush, `/health` with text metrics, `/usage` with weekly pace and hourly reports, `/help`, `/restart`, `/update` and `/rollback`.

## Remaining migration work

The Python release still covers additional commands and features including session discovery, context details, external session sync, review and compare, approval controls, scheduling and thread reminders, general files, voice, desktop links, rich output rendering and API credit estimates. Existing registrations can still show commands that the worker cannot handle. The Rust dashboard measures the worker, excluding descendant memory and GPU utilization. Compare complete process trees at matched workloads before drawing memory conclusions.
