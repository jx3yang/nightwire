# Updating a prepared Windows installation from Discord

If the native worker was prepared on this machine, use `/update` in the private channel or a linked thread. The current worker drains active turns. Wait for the **Nightwire is back online · Rust** message before sending more work. Use `/health` to check the running version. Keep the original installation, scheduled task, profile and credentials in place.

The existing Windows supervisor still fetches GitHub main, stages and tests the candidate, then starts the replacement under probation. The first update can take several minutes while the bot is unavailable. If a candidate fails its startup checks, the supervisor can return to the previous working release. `/rollback` requests the previous release. Rollback changes the running code and leaves session data intact.

## How the compatibility launcher works

The installed Python launcher only snapshots Python modules and a few root files. It omits Rust source and binaries. The staged entry point checks for the prepared native cache, verifies the selected source tree and executable against the hashes in `nightwire/native_build.py`, and copies the verified worker into the release directory. It forwards the original config path, control directory, notice, and worker exit status. A restart or rollback reuses the verified copy in that release.

## Windows task transfer

After the candidate connects and passes probation, it checks the existing per-user Nightwire task against the known Python launcher and source. Only a successful local or GitHub update under that launcher initiates a transfer. The worker verifies a separate supervisor hash, places the executable under the private runtime launcher directory and updates the same task action. The existing account, limited run level and logon trigger are preserved. Task Scheduler allows parallel startup during the transfer and retries supervisor failure up to three times at one-minute intervals.

The standby Rust supervisor must acknowledge a fresh challenge while the existing supervisor owns the profile lock. Only then does the old worker exit. The new supervisor acquires the lock before starting a gateway. If Windows rejects the switch or acknowledgement fails, the installer attempts to restore the old task action and the Rust worker stays under Python supervision. Check both labels in `/health`. The native supervisor verifies each release with a short-lived Python process and starts verified workers directly. A rollback can still run an older Python worker. It does not undo the task migration.

Worker and supervisor events are written to `logs/native-worker.log` and `runtime/supervisor-native.log` under the profile. Use `windows.ps1 status` to inspect the scheduled task. The existing start, stop and restart commands still apply.

## Preparing a new native source revision

From the Windows checkout, after finalizing the Rust source, use PowerShell with the local Python virtual environment and stable MSVC Rust toolchain.

~~~powershell
.\.venv\Scripts\python.exe native\prepare.py
~~~

This builds and tests the locked Cargo workspace, creates ignored content-addressed worker and supervisor binaries under `native/target/nightwire-cache`, and writes the Python hash manifest. Commit the manifest with the matching source before using the GitHub update path. `/update source:local` uses the working copy and its local manifest. The GitHub path verifies the fetched commit without checking out or overwriting local files. The existing GitHub update policy requires a clean release scope and a fast-forward history.

GitHub contains source and hashes. It does not host a compiled worker. Preparing on another computer requires a local build and may yield a different executable hash. Use a local update there if necessary. Keep the cache until activation. Clearing Cargo build outputs also clears the cache. Existing native releases remain pinned, but a newly staged installation without a cache uses Python. An existing cache missing the selected artifact, an altered binary or stale Rust inputs fails the native trial.

## Offline checks

~~~powershell
.\.venv\Scripts\python.exe -m unittest tests.test_native_boot
.\.venv\Scripts\python.exe -B native\trial.py --launcher "$env:LOCALAPPDATA\Nightwire\runtime\launcher" --full-tests
~~~

The trial imports the installed launcher read-only, uses a disposable checkout and SQLite placeholder, substitutes a local Git tree for the remote fetch and compiles a synthetic Rust worker. It checks ready/accepted, a restart request, and subsequent launch without the temporary cache. It never connects to Discord or runs Codex. Omit `--full-tests` for a shorter rehearsal restricted to bootstrap tests.
