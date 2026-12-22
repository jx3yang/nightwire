---
name: nightwire-setup
description: Install Nightwire, connect Discord to a local Codex or Claude Code login, configure agent permissions, and verify a first conversation. Use for onboarding or intentional setup changes.
---

# Set up Nightwire

Work at the checkout root. Use [README](../../../README.md) for the installation checklist and Linux service unit. Preserve an existing installation, especially thread mappings and explicit access choices.

## Establish what is already present

1. Check Python 3.11+, Git, venv support and the requested CLI in the account that will run Nightwire. Codex alone is enough. Check `codex login status` locally when appropriate. CLI login and the Discord bot token are separate.
2. Check whether `~/.config/nightwire/config.toml` exists without displaying its contents. For a configured instance, use `/health` or check the service before launching anything. Running two copies can duplicate work.
3. If dependencies are missing, use the venv commands in [AGENTS.md](../../../AGENTS.md). For configuration without a live connection, use `.venv/bin/nightwire setup` in the owner's terminal on a fresh install. The wizard refuses to overwrite an existing config.

## Connect the owner's server

- Check Guild Install with `bot` and `applications.commands`, Message Content Intent, and an empty Interactions Endpoint URL. Use a private text channel hidden from `@everyone`. Give the bot View Channel, Send Messages, Read Message History, Create Public Threads and Send Messages in Threads. Administrator access is unnecessary.
- Have the owner enter server, channel and user IDs locally and enter the token at the hidden prompt. Never ask for the token in chat or include it in command arguments. A saved token belongs at `~/.config/nightwire/token` with mode 0600. The service can instead receive `DISCORD_TOKEN` through its environment.
- For a first live start, `./start` handles missing dependencies and setup, then tests and launches a snapshot. It connects to Discord and syncs commands. Use it when live startup is in scope. For a persistent Linux install follow the service section in the README.

## Match scope to intent

New chats start in `~/Projects`. Resumes retain the saved folder. Ignore legacy project lists. New installations default to automatic writes and full user access, including Windows on WSL. Keep credentials private. Use `/ask write:False prompt:Reply with OK` for a read-only check. Use `/permissions` in a thread or `/permissions scope:codex-default` for the shared defaults. See [interactive permissions](../../../docs/interactive.md).

## Verify

Run `.venv/bin/nightwire doctor` for local checks. It can print local paths. Summarize results privately. It cannot prove Discord connectivity or CLI authentication. For config-only changes on a supervised bot use `/restart` when authorized. Verify `/health`, a read-only `/ask` in the parent, then a normal reply in the resulting thread. Report which checks were actually performed and any remaining owner-only steps.
