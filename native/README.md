# Nightwire for Windows in Rust

This is an opt-in preview for an existing Nightwire installation. The normal Windows scheduled task and the Python release remain unchanged. The Rust worker runs without a Python interpreter. It uses the existing registered Discord commands, owner, guild, private channel, token file, SQLite database and Codex CLI.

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

Follow the [supervisor invocation](supervisor/README.md#invocation). Never start two workers for the same bot. The supervisor uses the legacy lock for the same profile. Before switching a real profile, finish all turns, drain pending work, stop the existing task and back up the stopped profile privately. Never copy the token or database into source control. To return to Python, finish native work, stop the trial with the runtime stop marker, wait for exit, then start the original task. The original task remains the default at login. A Python /update does not perform a Rust cutover.

The native worker updates the existing thread, session, permission, receipt, usage and metrics tables. It adds native_answers for the last answer in each thread and native_queue for rejected text steers. These contain private content. Python ignores these two tables. Resolve saved native follow-ups before changing workers.

## Command coverage

- /ask creates a solo Codex thread at C:\Projects. /resume locates a UUID from local Codex rollout metadata or links to its existing thread. An existing binding retains its access. /status shows settings. /permissions reads the thread mode or sets read or write on an idle thread. Approval-required threads cannot run here.
- Text messages steer a running turn. An idle thread accepts a text or image prompt. Image downloads use Discord CDN URLs and temporary files removed after the turn. /stop requests cancellation. /resend uses the saved native answer. /queue shows rejected steers and resume or flush submits one saved prompt. Ambiguous delivery is never automatically replayed.
- /health displays worker resources and latency as text. /usage reads Codex quota and weekly pace. Its hourly switch controls combined reports. /help lists native commands.

## Remaining migration work

Use Python for Koji, Claude, review and compare, approval controls, scheduling, history catch-up, full durable queue management, active-turn image steering, general files, voice, desktop links, rich output rendering, credit estimates and in-chat deployment. The Rust worker has no native installer, registration, crash replay or full diagnostic log yet. The dashboard does not measure descendant memory or GPU utilization. First text measures worker dispatch through the first observed commentary or answer. The CLI can report a completed message instead of a streaming delta.

The offline tests use synthetic protocol messages, process trees and SQLite profiles. Before making Rust the default, verify a real Discord round trip, login, resumable turns, active steering, clean exit, interruption recovery and rollback with a disposable thread. Compare complete process trees at matched workloads before drawing memory conclusions.
