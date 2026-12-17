---
name: nightwire-debug
description: Diagnose Nightwire Discord errors, absent slash commands, failed Codex or Claude turns, stuck queues, permission changes, session handoffs and supervisor rollbacks. Use for an existing Nightwire installation.
---

# Debug Nightwire

Identify the failing step from the symptom and approximate time. Preserve existing threads and pending work. Run the following from the checkout for a local snapshot with no Discord connection.

```sh
python3 -I -B .agents/skills/nightwire-debug/scripts/check.py
```

The helper reports local observations. Its PATH and environment may differ from the service. Compare with `/health`, `/status`, `/permissions` and the relevant thread's `/queue`. A recorded release can exist while the worker is offline. Summarize only relevant results. Keep raw logs, tokens, IDs, prompts and screenshots private.

For a crash or reconnect, compare the last relevant UTC events in `~/.config/nightwire/logs/worker.log` and `supervisor.log` (or the logs directory beside a custom config). Check `.1` if rotation split the incident. Match the release, process exit, and retry timeline. Summarize findings without copying private logs.

## Branch on the symptom

| Symptom | Evidence and next step |
| --- | --- |
| Startup fails or slash commands are missing | Check the foreground terminal or local `journalctl --user -u nightwire -n 80` for the first failing stage. Check the user's service PATH, configured server, Guild Install, command scope and Message Content Intent. Compare the active release with the checkout. |
| HTTP 403, owner-only response or failed thread creation | Distinguish bot access from Nightwire's owner check. Verify server, channel and owner IDs locally. Check default-role visibility, per-channel overrides and bot thread permissions against the [setup checklist](../../../README.md). Use the private parent for new tasks and its task threads for controls. |
| Session connects but the first turn fails | Check `/sessions` and the CLI login under the service account. A live Codex writer blocks even read-only replies. Finish the terminal turn and use `/exit` in that client. A stale lock file alone proves nothing. Resend a failed message in the existing thread only after checking whether work ran or was saved. See [handoff](../../../docs/handoff.md). |
| Unexpected read-only mode | Check the original folder, alias, host grants and persona. Compare, reviewer and architect restrict edits. Use `/permissions mode:write` in the existing idle thread if authorized. Resolve schedules and queued work first. A general grant applies only to sessions rooted exactly at `~/Projects`. |
| Approval or queue appears stuck | Check `/board inbox:True`. Pending decisions wait for an explicit answer until the turn ends. Check [timeouts and limits](../../../docs/limits.md) to distinguish an operation failure from a stopped turn. Text replies can queue another turn. Inspect `/queue` before retrying. If held, check prior edits and permissions before using `/queue resume:True`. `/stop` discards pending replies. |
| New code is missing or a deployment failed | Follow [maintenance](../../../docs/maintenance.md). `/restart` reloads the active snapshot. `/update source:local` tests local code including uncommitted inputs. `/update` fetches GitHub. Rollback changes code only. Confirm the result with `/health`. |

Use [AGENTS.md](../../../AGENTS.md) to choose a focused test. For a reproducible code defect, capture it in a disposable fixture, fix the failing layer and rerun the regression. Avoid deleting locks, modifying live SQLite rows, resetting sessions or triggering deployments as diagnostic probes. Report the evidence, the smallest recovery action and how to verify it. Call out any remaining uncertainty.
