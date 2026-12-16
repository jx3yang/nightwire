# Restart and update Nightwire from Discord

## Enable the supervisor

Wait for active work on the old version to finish. Stop the old foreground bot with Ctrl+C once, then run the following in the checkout.

```sh
cd ~/Projects/nightwire
./start
```

For a systemd installation, replace the installed unit with the current nightwire.service and reload it as described in the [README](../README.md). Run only one instance. In the private channel, check that `/health` says **supervised**. A direct `nightwire run` starts a standalone bot without restart controls.

## Choose what should happen

| Command | Effect |
| --- | --- |
| `/restart` | Finish active turns and reload configuration on the current release. |
| `/restart force:True` | Interrupt active turns, including during a pending restart. Existing edits remain. |
| `/update source:local` | Stage and test the current checkout, including uncommitted and nonignored untracked Python files in nightwire and tests. |
| `/update` | Fetch main from jx3yang/nightwire on GitHub. Require clean release inputs and fast-forward history. Leave the working tree and local branch untouched. |
| `/rollback` | Switch to the previous healthy release if one exists. |
| `/ship prompt:Show the current release in /help` | Request the edit in a writable Nightwire thread and deploy the local checkout after a successful turn. |

Only the configured owner can issue these commands in the private channel or its threads. Plain messages and model output never request deployment. For review before deployment, request the edit in a normal message, inspect `/diff`, then run `/update source:local`. Check the checkout before local deployment, especially if a GitHub release has advanced beyond the local branch.

## Let Nightwire edit itself

Add the Nightwire alias to both settings in `~/.config/nightwire/config.toml` above `[projects]`. Merge with any existing lists. Keep the configuration and token outside the checkout.

```toml
writable = ["nightwire"]
interactive = ["nightwire"]
```

Use `/restart`, wait for the online notice, then open `/ask project:nightwire prompt:Explain how /help works`. Use `/ship` in that thread. Review the approval request. A completed turn triggers deployment even if the answer says no files changed. An agent error, cancellation, failed answer delivery or another active turn failing during the drain cancels the update. Stop the edit with `/stop` before completion to cancel.

**Only deploy trusted code.** The launcher uses a private copy of supervisor.py and releases.py. It builds a separate environment and runs tests with a temporary home and filtered environment. Code and tests still run as your OS user and can access that user’s files. A release includes Python application and test modules, the two launcher modules and pyproject.toml. Updating the running launcher itself requires a local stop and `./start --refresh-launcher --refresh` from a trusted checkout.

## During a restart

Nightwire waits for active turns, saves pending replies, then disconnects for the build and reconnect. Answer any outstanding approvals while it waits. Wait for the **back online** notice before sending new messages. Discord messages sent while offline may be missed. Nightwire reports the outcome to the requesting thread or the private parent if the thread disappeared.

A replacement must connect, sync commands, check SQLite and verify channel permissions before activation. Failed builds keep the current version. Failed trial startup restores it. Repeated early crashes can trigger an automatic rollback. The supervisor limits retries. A network outage or invalid credentials can keep every version offline.

Check `/board inbox:True` for interrupted work. Inspect the files before continuing. Nightwire removes each prompt from the queue before execution so a crash cannot automatically repeat edits. For held follow-ups, review `/queue`, then choose `/queue resume:True` or `/stop`. Changed permissions or missing directories can prevent resumption.

## Local recovery

If Discord stays offline, check the terminal or `journalctl --user -u nightwire -n 100`. Stop the service before running another copy. Run `.venv/bin/nightwire doctor` and check tokens, permissions and the CLI installation. A plain `./start` reuses the active release. Use `./start --refresh` to rebuild from a repaired checkout.

Releases and supervisor state live under `~/.config/nightwire/runtime`. Rollback changes application code only. It preserves project edits, local Git history, configuration and the shared sessions database. Keep schema changes backward compatible and back up private state before migrations.
