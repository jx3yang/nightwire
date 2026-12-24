# Moving a conversation between your terminal and Discord

## Browse saved conversations

Run `/sessions` in the private parent channel. Codex is the default. The list shows the five most recently updated matches per page, including sessions outside the default projects folder. Select **Next** or **Previous** to navigate. Run the command again to refresh or after five minutes of inactivity.

- `/sessions query:login` searches folder names, saved titles and session IDs.
- `/sessions agent:claude` browses Claude Code history.

Only you see the browser. It sends Discord the session ID, folder name, timestamp, existing thread link and saved Codex title when available. Missing titles display as Untitled. No transcript excerpts are used. Exit the original terminal agent before choosing **Resume**. **Open** returns the link to an existing Discord thread. Connecting a session does not start a model turn until you reply.

## Change access without moving the conversation

Inside an existing task thread, run `/permissions` to check access. Choose `/permissions mode:write` to enable editing or `/permissions mode:read` to disable it. The change persists across restarts. The Discord thread, agent session, history, model and notification preferences stay in place. The current mode appears in the command reply and on subsequent task cards. Older messages and thread titles may show the original mode.

The original folder must exist and stay outside Nightwire’s private state. A new connection inherits the shared write mode. Use `write:False` to connect read-only. A linked thread retains its existing access unless you explicitly change it.

Wait for running turns and queued replies to finish or clear them with `/stop`. Remove a schedule with `/unschedule` before enabling writes. Compare mode and the reviewer and architect personas remain read-only.

## Resume by ID

Finish the turn and exit the terminal agent. In the private parent channel, select `/resume` and paste the full session ID into the **session** field. For example, with a fictional ID:

```text
/resume session:0199a213-81c0-7800-8aa1-bbab2a035a53
```

Nightwire reads the provider and original working directory from local session metadata. An ID can be older than the dropdown suggestions. If already connected, the command links to the existing thread. Otherwise, open the new thread and reply normally. Use `/handback` when idle to get a terminal command for the original folder.

Use `/resume session:<UUID> write:True` to enable automatic Codex edits within host grants, or `write:False` to select read-only access. An explicit choice updates an existing linked thread in place. Omitting the option preserves its current mode.

The optional **agent** filter defaults to Codex for suggestions. Type part of the session ID to narrow suggestions across folders. Pasting the full ID searches all supported agents unless you specify one.

The original folder needs no registration. Use `/reset` to start fresh there or `/switch` to change agent with a brief.

The picker checks local files under `~/.codex/sessions` and `~/.claude/projects`. It matches the recorded working directory exactly and verifies that the session UUID matches the filename. The /resume autocomplete suggestions omit titles and full paths. A resumed agent can still refer to earlier private context in its answers. Only import conversations suitable for everyone with channel access.

If Nightwire reports **Open in Codex**, finish the terminal turn and type `/exit` in that Codex session. Even a read-only task writes to the conversation history. If a Discord thread already exists, resend the failed message there. When Nightwire says replies were saved, use `/queue resume:True` instead. Otherwise retry `/resume`. Nightwire checks for a live Codex writer lock when supported. A leftover lock file alone does not block a session.

This resumes saved history. There is no keystroke forwarding or process takeover. A saved transcript alone cannot reliably identify a running CLI. Avoid concurrent clients, including background agents. Custom storage directories, expired records, archived sessions, malformed logs and unrecognized formats may be absent. Discovery reads bounded transcript headers and depends on local formats that may change across CLI releases.

## Design references

- [discord-claude-code-bot](https://github.com/fredchu/discord-claude-code-bot) documents a local Claude session picker and a handback command.
- [Agentcord](https://github.com/radu2lupu/agentcord) pairs Discord channels with tmux sessions for terminal access. Nightwire uses CLI session IDs so this workflow doesn't require tmux.
- The [Claude Code session guide](https://code.claude.com/docs/en/sessions) and [Codex CLI features](https://developers.openai.com/codex/cli/features/) document provider-specific resume behavior.
