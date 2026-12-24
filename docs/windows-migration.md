# Moving Nightwire from WSL2 to native Windows

**Target:** Discord, the supervisor, Codex and ordinary development work run under the Windows user's account with WSL stopped. Existing Discord threads keep their identities. WSL is an optional execution environment for Linux-only work.

**Current status:** Host preparation only. The worker and launcher still require POSIX facilities. Installing the dependencies does not make `./start` work in PowerShell. Keep the WSL installation running during preparation.

## 1. Check the Windows account

Run the checks from PowerShell under the account that will own Nightwire. Use native Git for Windows, Python 3.11+ with venv and pip, Codex CLI and GitHub CLI. The native Codex executable avoids a Node runtime dependency. Install project-specific compilers, Node, CUDA or audio tools separately where needed.

On a fresh host, install only the missing tools. Inspect the selected packages before accepting installer prompts.

```powershell
winget install --source winget --exact --id Python.Python.3.13
winget install --source winget --exact --id Git.Git
winget install --source winget --exact --id GitHub.cli
winget install --source winget --exact --id OpenAI.Codex
```

Open a new PowerShell window to pick up PATH changes. From a checkout, including a read-only WSL path during preparation, create an isolated test environment.

```powershell
$envDir = Join-Path $env:LOCALAPPDATA 'Nightwire\preflight'
$python = Join-Path $envDir 'Scripts\python.exe'
if (!(Test-Path $python)) { python -m venv $envDir }
$deps = & $python -I -c 'import sys,tomllib; print(*tomllib.load(open(sys.argv[1],sys.argv[2]))[sys.argv[3]][sys.argv[4]],sep=chr(10))' (Get-Item pyproject.toml).FullName rb project dependencies
if (!$deps) { throw 'Cannot read Nightwire dependencies' }
& $python -I -m pip install --only-binary=:all: @deps
& $python -I -m pip check
& $python -I -B (Get-Item scripts\windows_preflight.py).FullName
```

The [probe](../scripts/windows_preflight.py) verifies a disposable Git repository, installed package constraints, SQLite, Discord imports, math and actual diagram rendering, CLI discovery and a Codex app-server handshake using an empty temporary home. Login status is reported separately. It never connects the bot or requests a model turn. Repeat from a **Windows-local** checkout before cutover so inspection itself does not wake WSL.

If interactive startup reports “no complete local package”, check `Get-Command codex -All` and the adjacent `codex-package.json`. Some Windows builds require launching the executable under the exact name in `entrypoint`. A renamed copy or hard link can pass the stdio handshake and still fail interactive startup. Use the original executable directly or a command launcher that forwards to it. Recheck the launcher after WinGet upgrades.

If needed, sign in interactively with `codex login` and `gh auth login --hostname github.com --web`. Check `gh api user --jq .login` before pushing. Verify author and committer in each repository. Never copy a Linux keyring, Git credential helper, CLI auth directory or tokens into a checkout.

## 2. Port and test the controller before moving real data

| Area | Required work | Verification |
| --- | --- | --- |
| Launch and updates | Add native launch and service controls. Use a per-user scheduled task at logon for the first version. Put state and releases under `%LOCALAPPDATA%\Nightwire`. Replace `fcntl` locks and hard-coded venv paths in the supervisor, release builder and session discovery. | Start twice and confirm only one worker. Close the terminal, reboot and log in. Stage an update, fail a trial and roll back. Test sign-out separately if unattended operation across logoff is needed. |
| Child processes | Replace POSIX pipes, signal handlers, process groups and the guard process with Windows-compatible cancellation and [Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects). Preserve the Windows environment needed by Git, Codex and PowerShell. | Run two fake agents with grandchildren. Stop one and verify the other survives. Kill the worker and check for orphaned children. |
| File and account access | Replace UID/mode and no-follow file operations with Windows ACL and handle checks. Handle drive letters, UNC paths, junctions, case, UTF-8 and spaces in links. Preserve per-thread access choices. | Test private logs and token storage, normal attachments, swapped links, HTML, Mermaid, read-only turns and user-approved writes. |
| Activity and sleep | Use native Windows power requests only during work. Remove WSL-specific GPU and PowerShell setup from native turns. | Check idle sleep, reconnect after sleep, overnight work, GPU discovery and that an idle Windows worker never starts WSL. |
| Agents | Prioritize Windows Codex app-server, steering, decisions and session discovery. Koji currently depends on Bash and Linux process semantics. Port it separately or leave those threads explicitly WSL-backed. | Use scripted CLI tests first. Verify one disposable conversation per supported runtime before importing existing sessions. |

Keep the Discord owner checks and a single gateway connection. Test the new controller with fake Discord or a separate authorized test bot. The Windows and Linux locks cannot prevent two independent installations from connecting with the same token.

## 3. Establish one source tree per repository

Target `C:\Projects` on Windows and `/mnt/c/Projects` from WSL. Check access to the destination and free space for an untouched backup plus staging. Restrict access to the intended account. Use one native Git installation for writes to each shared index. Coordinate edits by different agents to the same files. [Cross-filesystem performance and case handling](https://learn.microsoft.com/en-us/windows/wsl/filesystems) vary by workload.

1. Inventory each checkout, including nested repositories, ignored assets, untracked files, dirty indexes, detached heads, refs, stashes, worktrees, Git LFS, submodules and local-only history. Check Windows-invalid names, case collisions, long paths, symlinks, executable bits and line endings. Include shared workspace instructions outside Git.
2. Pilot a small clean repository in staging. Preserve all local refs and objects using an offline backup and a verified Git transfer. Fetching from GitHub alone can lose local commits. Recreate [linked worktrees](https://git-scm.com/docs/git-worktree) from their parent with the original branch or detached commit. Preserve per-worktree indexes and local edits. Verify symlink behavior before accepting a checkout.
3. Transfer staged and unstaged binary-safe changes separately and copy untracked files without overwriting destination changes. Back up ignored datasets, checkpoints, local databases and secrets separately. Use app-aware database backups. Rebuild [virtual environments](https://docs.python.org/3/library/venv.html), dependency directories and native binaries per OS outside the shared tree.
4. At final handoff, drain all writers and take a fresh snapshot. Compare heads, refs, index and working changes, hashes of important assets, submodule commits and smoke tests. Keep the old tree frozen for rollback. Never run two-way synchronization over live Git metadata.

## 4. Rehearse thread and session continuity

- With the original worker offline for the final snapshot, use SQLite's backup API for the sessions database. Run `PRAGMA integrity_check` on the copy. Back up config and credentials separately with private permissions. Record the current release and actual startup mechanism.
- In a disposable copy, map each canonical Linux workspace root to its Windows root, including descendants. Reject ambiguous paths and report missing folders. Update structured paths only. Preserve Discord IDs, owners, existing permissions, agent selection, queue order, receipts, cursors, schedules, staged uploads, failed deliveries and notification choices. Reconcile counts before and after. Disable scheduling and recovery during rehearsal.
- A Discord thread binding does not transfer the agent's local history. Check native session ID collisions and CLI compatibility using an isolated profile and a disposable conversation. Verify cwd, context, prior facts and a follow-up before importing a copy of a real session. Keep Windows login and existing native sessions intact. Never rewrite arbitrary transcript strings.
- If a session cannot resume natively, leave its mapping intact. Offer an explicit WSL continuation or a new Windows session with an approved handoff brief in the same Discord thread. Show which happened. Never silently start new context or wake WSL on a background scan.

## 5. Cut over once, with rollback available

1. Schedule a quiet window. Drain active turns and inspect held replies, staged files, pending deliveries and schedules. Stop the actual Linux supervisor and disable its automatic relaunch. Save a final backup and reconcile changes since rehearsal.
2. Enable one Windows supervisor. Check the private channel, `/health`, `/status`, `/sessions`, an existing thread, a test write, steering, stop, file delivery and `/resend`. Verify no duplicated jobs, pings or missed commands.
3. Once unrelated Linux work is safe to stop, test from Windows with WSL stopped. [WSL shutdown](https://learn.microsoft.com/en-us/windows/wsl/basic-commands#shutdown) terminates **all** running distributions. Check `wsl.exe --list --running` before and after a native turn, a reconnect and a scheduled reporting interval. Compare idle and active Windows memory to the baseline. Test WSL opt-in separately.
4. If checks fail, drain and stop Windows first. Preserve any Windows-only commits, edits, new session IDs, conversation changes, receipts and queue progress. Reconcile them against the cutover snapshot before reactivating Linux. Keep recovery and schedules paused until already-consumed work is accounted for. Verify a single bot and the original thread mappings. Retain backups until the owner accepts the migration.
