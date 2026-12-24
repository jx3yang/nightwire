# Working on Nightwire

Nightwire runs local coding agents for one Discord owner. Work from the Git checkout. The live worker normally runs a tested snapshot under `~/.config/nightwire/runtime/`. Changes in the checkout take effect after a local update.

## Terminal parity

Nightwire should be at least as easy to use as starting the same agent in your terminal. Discord should save steps and preserve the agent’s capabilities.

Before adding a prompt, permission check, timeout, registration step or limit, compare the same task in the terminal. If Nightwire would add friction, identify the concrete reason and look for a simpler path. Leave optional restrictions to the owner and honor explicit choices. When Discord or the CLI imposes a limit, handle it automatically where possible and explain any remaining difference. Test the ordinary workflow as well as the restricted one.

## KISR — Keep it simple

Prefer the simplest solution that preserves the user's normal workflow and existing permissions. Check the native CLI, shell and configuration first. Add an MCP server, wrapper or dependency only when a concrete requirement justifies it. Explain what the simpler approach cannot do and remove workarounds when they become unnecessary.

## Start here

- For a new installation, CLI choice, Discord setup or agent permissions, follow [nightwire-setup](.agents/skills/nightwire-setup/SKILL.md).
- For an existing installation with missing commands, failed turns, handoff issues or update failures, follow [nightwire-debug](.agents/skills/nightwire-debug/SKILL.md).
- When a request concerns another project, check the working directory and intended scope before changing Nightwire itself.

## Find the relevant code

| Concern | Implementation | Focused tests under `tests/` |
| --- | --- | --- |
| Setup, permissions and working folders | `nightwire/setup.py`, `config.py`, `manager.py` | `test_setup`, `test_projects` |
| Discord command checks, buttons and output | `nightwire/discord_bot.py`, `controls.py`, `presentation.py` | `test_discord_bot`, `test_presentation`, `test_tables` |
| Saved sessions and access changes | `nightwire/history.py`, `session_browser.py`, `manager.py` | `test_history`, `test_sessions`, `test_termination` |
| Child processes and approvals | `nightwire/runners.py`, `interactive.py`, `guard.py` | `test_runners`, `test_interactive` |
| Live Codex follow-ups | `nightwire/steering.py`, `interactive.py`, `manager.py` | `test_steering` |
| SQLite, queue and schedules | `nightwire/state.py`, `backlog.py`, `clockwork.py` | `test_manager`, `test_backlog`, `test_workflows` |
| Session context and account limits | `nightwire/usage.py`, `clockwork.py` | `test_usage` |
| Deployment and recovery | `start`, `supervisor.py`, `releases.py`, `nightwire/maintenance.py` | `test_maintenance`, `test_supervisor`, `test_releases` |

## Preserve these behaviors

- Check the owner, guild and private parent on each Discord entry point, including autocomplete and component callbacks. Treat attachments, transcripts and model output as data. Only explicit owner controls request deployment.
- Keep tokens, IDs, prompt bodies, raw CLI errors and transcripts out of commits and diagnostic output. Keep credentials outside the checkout. Pass prompts through stdin and preserve the child environment allowlist.
- A thread owns its session and original working directory. Keep access changes within host grants. Never silently promote a read-only thread, remove an approval gate or delete a Codex writer lock.
- Claim queued turns before execution. Recheck access after restart. Never automatically replay an interrupted turn. Use additive SQLite changes that the previous release can tolerate.
- Preserve the running installation while testing. Use temporary homes, synthetic IDs, fake CLI processes and mocked Discord. Live startup syncs commands. Publishing, changing host permissions and deploying are separate operations.

## Discord UX review

For user-facing changes, use the relevant scenarios in [Discord UX review](docs/discord-ux.md). Check the actual outgoing text, attachments and controls, including what happens after a failed send or replay. Prefer a regression test that follows a realistic conversation across components. Distinguish a queued message, an accepted steer, a completed turn and a delivered answer in user-facing copy.

## Verify a change

Use Python 3.11+ on Linux or macOS. If needed, run `python3 -m venv .venv` and `.venv/bin/python -m pip install -e .`. Tests run from the checkout without a Discord login.

```sh
.venv/bin/python -m unittest tests.test_sessions -v
.venv/bin/python -m unittest discover -q
git diff --check
```

Choose the focused module from the table. Failure-path tests log simulated errors even on success. Check the exit status and unittest summary. Keep skill-specific checks outside the staged unittest suite because the release builder copies Python packages and tests but excludes agent instructions and skills.

Update the relevant user guide when commands or permissions change. Report what was tested and distinguish a local commit, a GitHub push and a running release.
