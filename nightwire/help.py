"""Private Discord help. Each section fits in one ephemeral reply."""

from .paths import PROJECTS

# Each command name also opens its section. Keywords support discovery in autocomplete.
GUIDES = {
    "status": (
        "Session status and context",
        "status context usage tune",
        "notify pings statusline model effort tokens window limits quota pace weekly hourly billing api credits renewal",
        """In a **task thread**, use `/status` for the closest thing to a terminal status line. It shows the agent, workspace, permissions, activity, queue, configured model and effort, plus a compact context meter.

`/context` shows the last recorded model when available, token counts, context used and free, and session totals. A session total includes repeated context and can exceed the window. Estimates can lag during a turn or after compaction. In the **private parent**, use `/context page:2` to browse five linked threads per page.

Final answers mention you once by default. Use `/tune notify:False` to mute this thread or `/tune notify:True` to include failures and decisions.

`/tune effort:xhigh` changes effort for an idle Codex thread if the model supports it. Use `/tune effort:default` to clear the override. “Default” means the CLI chooses. The exact effort may be unavailable. Use `/tune model:default` to clear a model override.

`/usage` shows Codex limits, reset times and weekly pace against a 14.3% daily target. `/usage hourly:True` posts usage and system health in the private parent. Use `hourly:False` to turn them off.

For API credits, check [Credit grants](https://platform.openai.com/settings/organization/billing/credit-grants) and enter the **remaining** USD amount and renewal date with `/usage api_balance:42.50 renews:2027-01-15` (example). The hourly report shows the timestamped snapshot or an estimate if a local Costs credential is configured. Refresh after renewal. `/usage clear_api:True` removes it. Never paste keys here.""",
    ),
    "start": (
        "Start or resume",
        "ask sessions resume swarm",
        "folder new chat name compare review history",
        f"""Start in the **private parent channel**.
`/ask prompt:Explain the Nightwire repo name:Walkthrough` creates a named Codex thread in `{PROJECTS}`. Reply in the thread to continue.
`/sessions query:training` searches titles, folders and session IDs. Select a result to resume.
`/resume session:<UUID>` uses a full local session ID. Finish any active terminal turn and exit that client first. Existing links can take you back to the same thread.
`/swarm lead:codex strategy:review prompt:Check Nightwire tests` asks a second agent to review the lead. Use `compare` for two independent read-only answers.""",
    ),
    "queue": (
        "Steer, queue or stop",
        "queue redirect stop diff",
        "follow-up cancel progress steering pending",
        """In a **task thread**, send text or up to 10 files together to steer a live solo Codex turn. During a decision, your reply waits and joins the turn once you answer with the buttons and approve any required edits. Text cannot grant approval. Staged batches containing non-image files queue separately.
**Codex accepted** confirms receipt. **Recorded in this turn** requires a matching message event. Check the answer or edits to see whether Codex followed the instruction.
`/queue prompt:Run the full suite` requests a separate turn. `/queue` lists pending replies. `/queue page:2` shows more. `/queue drop:7` removes the seventh pending reply.
`/queue flush:True` sends all waiting replies, including separate turns, into the active solo Codex turn in order. Decisions still need an answer. If idle, it resumes the queue.
`/diff` shows a short Git status. Check this and the queue before using `/queue resume:True` after an interruption.
**Both stop and redirect clear queued replies.** `/stop` cancels current work. `/redirect prompt:Inspect the logs` also starts a replacement. Existing edits, unsent `!add` files and future schedules remain.""",
    ),
    "access": (
        "Permissions and GPU",
        "permissions gpu",
        "write read network windows cuda access approve",
        f"""Use `/permissions` in a thread or `/permissions scope:codex-default` for the shared defaults. New chats and resumed sessions use automatic writes and full user access unless you chose a restriction. This can include files outside {PROJECTS}, networking and native Windows commands on WSL.
`/permissions mode:read` disables edits. `mode:ask` requests approval. `mode:write` enables automatic writes. Use `full_host:False` for sandboxed access. On WSL, Windows PowerShell is a separate grant for Codex and Koji. Use `windows:False` to disable it too.
`/gpu` checks the native Windows CUDA driver or a disposable Codex shell on WSL. If it fails, compare with `nvidia-smi`.""",
    ),
    "handoff": (
        "Switch, reset or close",
        "handback switch reset close",
        "terminal archive release",
        """Use these in the **task thread**.
`/handback` releases an idle session and gives you the terminal resume command.
`/switch agent:codex brief:Continue the test plan` changes the lead. Only the brief goes to the new agent. Session links, model, effort and schedule are cleared.
`/reset` starts fresh on the next reply and clears the schedule. Discord history remains.
`/close` ends the session, clears queued and scheduled work and tries to archive the thread. Local CLI history remains.
All four commands discard unsent staged files and any undelivered answer. Use `/resend` first to recover it.""",
    ),
    "overview": (
        "Board and schedules",
        "board digest schedule unschedule keepalive",
        "notifications inbox daily jobs visibility archive pin reminders",
        """From either location, `/board` lists tasks. `/board inbox:True` filters for decisions, failures and held work.
In a task thread, `/keepalive` checks silent daily reminders. They start enabled and only post after 23h 50m of inactivity. Use `/keepalive enabled:False` to disable or `enabled:True` to restore.
`/digest` summarizes the last 24 hours. `/digest hour:13` posts daily at 13:00 UTC in the parent. Use `hour:-1` to disable.
In an idle **read-only thread**, `/schedule minutes:60 repeat:daily runs:7 prompt:Check test results` starts in one hour. A new schedule replaces the existing one. `/unschedule` cancels future runs.""",
    ),
    "service": (
        "Health, recovery and updates",
        "health recover awake restart update rollback ship avatar help",
        "sleep maintenance crash logs deploy bot",
        """From either location, `/health` shows the release, uptime, queue, disconnects, recovery, memory, CPU, Windows GPU and latency in a text dashboard. Use `/health hours:24` for a longer latency and memory peak window. `/recover` checks thread history for missed replies. Expired slash commands must be resubmitted.
`/awake test:True` checks sleep prevention. `/awake enabled:True` requests it while agents work.
`/restart` reloads the running release after active work finishes. `/update` tests GitHub main. `/update source:local` tests the checkout, including uncommitted changes. `/rollback` restores the previous release. These operations require the supervisor.
`/ship prompt:Fix the failing test` requests an edit and deployment from an idle writable Nightwire checkout thread.
`/avatar` previews the icon. `apply:True` changes it everywhere.
`/help topic:status` explains model, effort, context and account usage.""",
    ),
    "koji": (
        "Koji API sessions",
        "",
        "koji-code cook agent swarm bash",
        """Use `/ask agent:koji prompt:Check my tests`. Koji and its workers share Codex write and network defaults. Check `/permissions scope:codex-default` or use `write:False` for read-only inspection. Koji and delegation use **paid OpenAI API credits**.

Koji uses Git Bash on Windows and native Bash elsewhere by default and `codex sandbox` for restricted turns. Ask mode prompts once per writable turn. Saved Koji sessions with `--ask` still require individual approvals. Try `!agent Find the bug`, `!zerg Review the repo` or `!cook Optimize the parser` as plain messages. Follow-ups queue.

Use `/sessions agent:koji`, `/resume session:<32-character ID>`, `/context` and `/handback`. Exit the terminal Koji client before resuming.""",
    ),
    "audio": (
        "Audio and attachments",
        "resend",
        "mermaid diagram chart latex math table formatting voice wav ffmpeg files image screenshot html browser preview uploads batch !add !send !clearfiles",
        f"""Use `/resend` in a task thread to replay the last answer with current formatting and linked files. This costs no model tokens. If Discord delivery failed, Nightwire retries the saved answer first. Check `/queue` for held work.
Fenced Mermaid diagrams and display math become images. Tables adapt to fit Discord. If an upload fails, Nightwire tries text instead.
Click **Open original** for trusted HTML on the desktop running Nightwire, including ratings and exports. **Quick preview** is sandboxed. Use `/resend` to refresh the controls.
To receive a file on your phone, ask the agent to save it in this workspace and include a Markdown link like `[Listen](out/demo.mp3)`. Linked media and new documents arrive together as attachments. Tap **Attach file** for older documents and other file types anywhere under `{PROJECTS}`. The bot needs **Attach Files**.
In a **task thread**, send up to 10 files at once. For more, caption each group `!add`, then send `!send Review all files` without attachments. Stage up to 100 files. Nightwire keeps original image sizes. Discord and model limits still apply. `!clearfiles` discards staged files. Larger text and binary files get temporary paths.
Ordinary Ogg and Opus uploads arrive as files. Discord voice notes require a configured local Whisper model. Nightwire transcribes OGG or Opus notes up to 2 MiB and two minutes, then sends text to the agent.
If a Codex tool reports `[omitted 1 audio items ...]` for a short WAV, try writing FFmpeg output to a temporary WAV file first. Wait for FFmpeg to finish before reading it. Streaming WAV headers may lack final lengths.""",
    ),
}


def matches(query):
    query = query.strip().lower().lstrip("/")
    return [
        key
        for key, (title, commands, keywords, _) in GUIDES.items()
        if query in f"{key} {title.lower()} {commands} {keywords}"
    ]


def guide(topic=""):
    query = topic.strip().lower().lstrip("/")
    if query:
        keys = matches(query)
        for key in keys:
            title, commands, keywords, body = GUIDES[key]
            if len(keys) == 1 or query == key or query in (commands + " " + keywords).split():
                return f"**{title}**\n{body}\n\n`/help` · All topics"
    lines = [
        "**Nightwire · Quick guide**",
        "In a thread, `/status` shows model, effort, activity and context. "
        "Use `/context` for token counts and `/usage` for account limits.",
        "Type `/help topic:status` for details, or search by command or keyword.",
    ]
    if query:
        lines.append(
            "Choose a more specific topic." if keys else "No matching topic. Try one below."
        )
    for key, (title, commands, _, _) in GUIDES.items():
        if query and keys and key not in keys:
            continue
        links = " · ".join("/" + name for name in commands.split())
        lines.append(
            f"**{title}** · `{key}`\n{links or 'Voice notes, screenshots and WAV troubleshooting'}"
        )
    return "\n\n".join(lines)
