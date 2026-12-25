# Windows supervisor

The native supervisor replaces the resident Python watchdog, supervisor and worker job wrapper. It runs either a native executable or an existing Python release. It does not install itself or change the scheduled task. Run these checks from the repository root with Rust stable, MSVC build tools and a Python virtual environment.

~~~powershell
cargo build --manifest-path native/Cargo.toml --locked --release -p nightwire-supervisor
cargo test --manifest-path native/Cargo.toml --locked -p nightwire-supervisor
.\.venv\Scripts\python.exe native\supervisor\tests\bridge.py
~~~

The native test compiles a temporary stand-in worker. It exercises an offline exit, a crash, startup, restart and cooperative shutdown. The bridge tests create disposable releases and verify build rejection, rejection of a damaged native executable, direct native launch, rollback to a Python release and notice acknowledgement. These tests run without a bot token.

## Invocation

Use a separate private configuration directory and bot for trials. A live worker connects to Discord. The following example assumes the native worker is already built and the trial configuration has been provisioned.

~~~powershell
$source = (Get-Location).Path
$cfg = Join-Path $env:LOCALAPPDATA 'NightwireTrial\config.toml'
.\native\target\release\nightwire-supervisor.exe --source $source --config $cfg --worker .\native\target\release\nightwire.exe
~~~

The supervisor holds the same exclusive runtime/supervisor.lock used by the Python supervisor. To stop a trial from a second shell, create the runtime/stop marker under its configuration directory. It requests a graceful worker shutdown, allows 15 seconds for cleanup, then drops the Windows Job Object. The next supervisor launch removes the marker. Windows also terminates the worker tree if the supervisor dies. Restarting the supervisor process itself requires an external policy such as Task Scheduler's restart-on-failure setting.

The worker receives --config PATH, NIGHTWIRE_SOURCE, NIGHTWIRE_RELEASE and a unique NIGHTWIRE_CONTROL directory. It signals ready, waits for accepted after three seconds of probation and observes stop. A missing ready signal times out after 90 seconds. Offline exit 76 retries with exponential delays capped at 60 seconds. Other failures consume a five-crash budget. Accepted exit 75 requires a valid request.json with an allowed action and positive Discord IDs. Events use epoch seconds in runtime/supervisor-native.log, rotated at 5 MiB with one backup. Raw child output is discarded.

## Compatibility and limits

Native executable mode uses runtime/native-state.json. It supports restart handoff. Automatic builds, upgrades and rollback of the Rust binaries are not implemented. Replace those executables while stopped.

Omitting --worker selects an existing profile with runtime/state.json, runtime/launcher and runtime/releases. This mode keeps the existing restart, update, local and rollback control protocol. For local or GitHub updates the supervisor invokes the frozen Python release builder once from the checkout virtual environment. During that build the worker stays offline. Candidate startup failure restores the recorded current release. The Rust supervisor preserves the legacy history field but does not prune old releases. For releases containing native_boot.py or native_build.py, the supervisor starts a short-lived Python process from the release to check the configuration, file permissions and worker hash. A missing or invalid worker fails startup. After verification exits, the supervisor launches nightwire.exe directly from the release directory with the original control and release variables. No Python process waits for this worker. Rollback to an older Python-only release uses that release?s original Python entry point. Each worker handles its own Discord notices.

## Local benchmark

Two short Windows runs used an optimized supervisor and a temporary compiled worker waiting for stop. Ten samples at 250 ms intervals after acceptance gave median supervisor private committed memory of 0.68-0.71 MiB and working set of 4.80-5.10 MiB. These figures exclude the worker and console hosts. The second run also showed a console host for the supervisor using 1.15 MiB private and 6.91 MiB resident. This measures idle supervision only.
