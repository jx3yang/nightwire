# What the other bridges offer

This comparison draws on the projects’ public documentation. It describes their advertised workflows. We did not install or audit their implementations.

| Project | Useful workflow | Nightwire implementation | Remaining difference |
|---|---|---|---|
| [Agentcord](https://github.com/radu2lupu/agentcord) | Concurrent projects, status streaming, personas, model selection and terminal access | One thread per task, edited progress cards, /board, /tune, saved-session handoff | No live tmux access, project MCP administration or custom system prompts |
| [Discord Coding Agent](https://github.com/xsobhi/discord-coding-agent) | Agent switching, approval buttons, queued turns, voice notes, schedules and guests | /switch with an explicit brief, optional interactive agents, /queue, /redirect, offline transcription, finite schedules | Single owner. No guest execution, automatic cross-provider history sharing, agent-directed Discord posting or session-wide permission grants |
| [Discord Claude Code Bot](https://github.com/fredchu/discord-claude-code-bot) | Pick a saved local session, return to terminal, upload files and switch models | /resume and /handback for both providers, text, source files and screenshots, /tune | No PDF or arbitrary binary attachments. No transcript titles in the picker |
| [Discode](https://github.com/siisee11/discode) | Project routing, daemon, terminal bridging, multiple messengers and agents | Configured project aliases, Discord threads and a systemd user service | No Slack, Gemini, OpenCode, hooks for arbitrary live terminals or keystroke relay |

## Additions for a solo developer

- Compare two independent answers with separate saved context, or send the lead's result to a fresh read-only reviewer. A reviewer failure preserves the lead's result.
- Run independent threads concurrently without a fixed thread limit, including writers in the same directory. Use /diff for a Git status check without spending model tokens.
- See pending questions, errors and interrupted work across projects with /board inbox:True. A daily digest summarizes outcomes without publishing transcripts.
- Set notifications per thread. Stop, drop or redirect work from a phone. A stale button cannot stop the next turn.
- Use UTC schedules with an explicit run count. Busy threads wait. Missed intervals coalesce into a single run.

Nightwire targets a single trusted owner. Live terminal mirroring and access for additional users would require different controls for session ownership and disclosure.
