# Windows supervisor

Nightwire uses a Windows logon task, a Rust supervisor and an independent Rust Discord worker. The supervisor locks the profile and places its worker in a kill-on-close Windows Job Object. A second supervisor cannot operate on the same profile. If the supervisor terminates, Windows closes that worker tree. Task Scheduler handles recovery of the supervisor itself.

## Installation

Use the main Windows installer for normal deployment. The low-level command below requires an existing private profile and a stopped service. The package directory needs only `nightwire.exe` and `nightwire-supervisor.exe`. The checkout retains an empty `nightwire/koji_bridge.py` for old updaters. Delegated supervisors create an empty compatibility marker for fixed launchers that verify three files. Rollback still checks all hashes in older releases.

~~~powershell
$cfg = Join-Path $env:LOCALAPPDATA 'Nightwire\config.toml'
$source = (Get-Location).Path
& $launcher --source $source --config $cfg --install $package
~~~

The launcher should be outside the Cargo target directory. Installation writes a verified release into the private profile and atomically updates `runtime/state.json`. When migrating from an older installation, the original state is saved in `runtime/state.before-native.json`. The first native rollback target is an independent copy of the installed baseline if there was no previous native release. The supervisor passes the old release identity to the first worker for inbox continuity.

## Updates

The scheduled task runs the same supervisor command without `--install`. A local update copies the working tree’s native build inputs into a temporary directory. A GitHub update validates the official origin, checks that release inputs are clean, fetches main, and rejects non-fast-forward history against local HEAD and the previous tracking ref. It reads Git objects without replacing checkout files. Both paths fingerprint the selected source paths and bytes in sorted order, including manifests, lockfile and tests. They publish the worker, supervisor and SHA-256 manifest. The fixed launcher forwards to the verified supervisor from the current release at the next service start if the binary changed.

Run `build.cmd` at the repository root to force a fresh release verification. The verifier uses a temporary profile and keeps one tested pair in `native/target/nightwire-ready`. The local `status.json` records building, testing, failed or ready. Only a successful workspace run can mark a new candidate ready. Tests run with four threads and continue across failing targets. The opt-in desktop scheduler test stays ignored. A failure records test names when available. An interrupted build may leave an in-progress status.

When updating, the supervisor checks the requested source fingerprint, copies the ready pair to private staging and verifies both hashes before publishing. A match skips Cargo. A missing, stale or damaged cache triggers a fresh build and test cycle. Startup probation and rollback still apply. The cache is local to this trusted checkout and should never be downloaded or committed.

For a standalone rehearsal pass `--stage local` or `--stage remote` instead of `--install`, using a disposable config path. This stages a release without changing the active release pointer or connecting to Discord. A remote rehearsal updates the tracking ref. The log is `runtime/supervisor-native.log` beside that config.

## Recovery

The worker signals ready and waits for three seconds of probation before accepting work. A candidate that fails startup returns to the previous release. Startup has a 90-second deadline. Offline exits retry with backoff while repeated crashes can activate the previous release. When the supervisor advertises `listen-supported`, the idle worker writes an update request to `prepare.json` and stays connected to acknowledge messages during preparation. The supervisor stops this listener before launching the replacement, including on preparation failure. Restart, rollback and legacy updates still use `request.json` with exit code 75. The supervisor accepts no paths or commands from the request.

The runtime stop marker signals cooperative shutdown. The supervisor waits up to 15 seconds before closing the job. `--worker EXE` is for disposable standalone tests only and omits update support.

Run the supervisor tests from the checkout with `cargo test --manifest-path native/Cargo.toml --locked --release -p nightwire-supervisor`. They cover profile locking, activation, rollback, migration, corrupted releases, Git snapshots, a miniature Cargo deployment and lifecycle recovery with a stub worker.
