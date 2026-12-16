# Moving a conversation between your terminal and Discord

Finish the current turn and exit the terminal agent before resuming its saved conversation in Discord. Choose the original agent and project. Pick the saved session by last file update time (UTC) and trailing UUID characters. When you want to return, let the Discord turn finish, hand the session back and run the supplied command from that project directory. Your terminal's normal CLI configuration applies there.

The picker checks local files under `~/.codex/sessions` and `~/.claude/projects`. It matches the recorded working directory exactly and verifies that the session UUID matches the filename. Suggestions contain no prompt excerpts, project paths or transcript titles. A resumed agent can still refer to earlier private context in its answers. Only import conversations suitable for everyone with channel access.

This resumes saved history. There is no keystroke forwarding or process takeover. A saved transcript alone cannot reliably identify a running CLI. Avoid concurrent clients, including background agents. Custom storage directories, expired records, archived sessions, malformed logs and unrecognized formats may be absent. Discovery reads bounded transcript headers and depends on local formats that may change across CLI releases.

## Design references

- [discord-claude-code-bot](https://github.com/fredchu/discord-claude-code-bot) documents a local Claude session picker and a handback command.
- [Agentcord](https://github.com/radu2lupu/agentcord) pairs Discord channels with tmux sessions for terminal access. Nightwire uses CLI session IDs so this workflow doesn't require tmux.
- The [Claude Code session guide](https://code.claude.com/docs/en/sessions) and [Codex CLI features](https://developers.openai.com/codex/cli/features/) document provider-specific resume behavior.
