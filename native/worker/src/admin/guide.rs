const TOPICS: &[(&str, &str, &str, &str, &str)] = &[
    (
        r#"status"#,
        r#"Session status and context"#,
        r#"status context usage tune"#,
        r#"notify pings statusline model effort tokens window limits quota autoresume pace weekly hourly billing api credits renewal"#,
        r#"In a **task thread**, use `/status` for the closest thing to a terminal status line. It shows the agent, permissions, activity, configured model and effort, plus a compact context meter.

`/context` shows the last recorded model when available, token counts, context used and free, and session totals. A session total includes repeated context and can exceed the window. Estimates can lag during a turn or after compaction. In the **private parent**, use `/context page:2` to browse five linked threads per page.

Final answers mention you once by default. Use `/tune notify:False` to mute this thread or `/tune notify:True` to enable mentions.

In an idle thread, choose the model first in `/tune`. Claude suggests models and efforts from its local catalog. Codex suggests efforts from its local model list, including `persistent` when supported. Try `/tune model:gpt-6.3-astra effort:persistent`. Use `effort:default` or `model:default` to clear an override. Switching models clears an incompatible effort.

`/usage` shows live Codex limits and the latest Claude Code quota snapshot, with reset times and weekly pacing. Claude reads the shared status line snapshot. Check its age. `/usage hourly:True` posts usage and system health in the private parent. Use `hourly:False` to turn them off.

In a solo Claude or Codex thread, send !autoresume on to continue after a confirmed five-hour reset. Use !autoresume for status or !autoresume off to cancel. Normal permissions apply. A continuation consumes quota.

For API credits, check [Credit grants](https://platform.openai.com/settings/organization/billing/credit-grants) and enter the **remaining** USD amount and renewal date with `/usage api_balance:42.50 renews:2027-01-15` (example). The hourly report shows the timestamped snapshot or an estimate if a local Costs credential is configured. Refresh after renewal. `/usage clear_api:True` removes it. Never paste keys here."#,
    ),
    (
        r#"start"#,
        r#"Start or resume"#,
        r#"ask sessions resume swarm"#,
        r#"folder new chat name compare review history"#,
        r#"Start in the **private parent channel**.
`/ask prompt:Explain the Nightwire repo name:Walkthrough` creates a named Codex thread in `C:\Projects`. Reply in the thread to continue.
`/sessions query:training` searches titles, folders and session IDs. Select a result to resume.
`/resume session:<UUID>` uses a full local session ID. Finish any active terminal turn and exit that client first. Existing links can take you back to the same thread.
`/swarm lead:codex strategy:review prompt:Check Nightwire tests` asks a second agent to review the lead. Use `compare` for two independent read-only answers."#,
    ),
    (
        r#"queue"#,
        r#"Steer, queue or stop"#,
        r#"queue redirect stop diff"#,
        r#"follow-up cancel progress steering pending"#,
        r#"In a **task thread**, send text or up to 10 files together to steer a live solo Codex or Claude turn. During a decision, your reply waits and joins the turn once you answer with the buttons and approve any required edits. Text cannot grant approval.
**Sent to Claude** means written to stdin. **Acknowledged** means Claude echoed the matching message ID. Neither proves action.
**Codex accepted** confirms receipt. **Recorded in this turn** means Codex reported a matching turn entry. Check the answer or edits to verify what the agent did.
If the agent cannot take a text follow-up mid-turn and confirms it was never accepted, Nightwire runs it after a successful turn. This includes Koji follow-ups. A clean update preserves that order.
`/queue prompt:Run the full suite` requests a separate turn. `/queue` lists pending replies. `/queue page:2` shows more. `/queue drop:7` removes the seventh pending reply.
`/queue drop_all:True` clears every pending reply in this thread. Current work continues.
`/queue flush:True` sends all waiting replies into the active solo Codex or Claude turn in order. Decisions still need an answer. If idle, it combines all waiting replies into one turn. Use `/queue resume:True` to keep separate turns.
`/diff` shows a short Git status. Check this and the queue before using `/queue resume:True` after an interruption.
**Both stop and redirect clear queued replies.** `/stop` cancels current work. `/redirect prompt:Inspect the logs` also starts a replacement. Existing edits, unsent `!add` files and future schedules remain."#,
    ),
    (
        r#"access"#,
        r#"Permissions and GPU"#,
        r#"permissions gpu"#,
        r#"write read network windows cuda access approve"#,
        r#"Use `/permissions` in a thread or `/permissions scope:codex-default` for the shared defaults. New chats and resumed sessions use automatic writes and full user access unless you chose a restriction. This can include files outside C:\Projects, networking and native Windows commands.
`/permissions mode:read` disables edits. `mode:ask` requests approval. `mode:write` enables automatic writes. Use `full_host:False` for sandboxed access. Windows runs natively.
`/gpu` checks the native Windows CUDA driver. If it fails, compare with `nvidia-smi`."#,
    ),
    (
        r#"handoff"#,
        r#"Switch, reset or close"#,
        r#"handback switch reset close"#,
        r#"terminal archive release"#,
        r#"Use these in the **task thread**.
`/handback` releases an idle session and gives you the terminal resume command.
`/switch agent:codex brief:Continue the test plan` changes the lead. Only the brief goes to the new agent. Session links, model, effort and schedule are cleared.
`/reset` starts fresh on the next reply and clears the schedule. Discord history remains.
`/close` ends the session, clears queued and scheduled work and tries to archive the thread. Local CLI history remains.
All four commands discard unsent staged files and any undelivered answer. Use `/resend` first to recover it."#,
    ),
    (
        r#"overview"#,
        r#"Board and schedules"#,
        r#"board digest schedule unschedule keepalive"#,
        r#"notifications inbox daily jobs visibility archive pin reminders"#,
        r#"From either location, `/board` lists tasks. `/board inbox:True` filters for decisions, failures and held work.
In a task thread, `/keepalive` checks silent daily reminders. They start enabled and only post after 23h 50m of inactivity. Use `/keepalive enabled:False` to disable or `enabled:True` to restore.
`/digest` summarizes the last 24 hours. `/digest hour:13` posts daily at 13:00 UTC in the parent. Use `hour:-1` to disable.
In an idle **read-only thread**, `/schedule minutes:60 repeat:daily runs:7 prompt:Check test results` starts in one hour. A new schedule replaces the existing one. `/unschedule` cancels future runs."#,
    ),
    (
        r#"service"#,
        r#"Health, recovery and updates"#,
        r#"health recover awake restart update rollback ship avatar help"#,
        r#"sleep maintenance crash logs deploy bot"#,
        r#"From either location, `/health` shows the release, uptime, queue, memory, CPU, Windows GPU and latency in a text dashboard. Use `/health hours:24` for a longer latency and memory peak window. `/recover` checks thread history for missed replies. Expired slash commands must be resubmitted.
`/awake test:True` checks sleep prevention. `/awake enabled:True` requests it while agents work.
`/restart` waits for active work to finish. `/update` uses GitHub main. `/update source:local` includes uncommitted changes. Check `/health` for independent runners. They keep working during updates. Pending startup approvals need an answer first. Keep posting messages in existing threads during maintenance. Wait for the online notice for slash commands and buttons. `/rollback` restores the previous release. These operations require the supervisor.
`/ship prompt:Fix the failing test` requests an edit and deployment from an idle writable Nightwire checkout thread.
`/avatar` previews the icon. `apply:True` changes it everywhere.
`/help topic:status` explains model, effort, context and account usage."#,
    ),
    (
        r#"koji"#,
        r#"Koji API sessions"#,
        r#""#,
        r#"koji-code cook agent swarm bash"#,
        r#"Use `/ask agent:koji prompt:Check my tests`. Koji and its workers share Codex write and network defaults. Check `/permissions scope:codex-default` or use `write:False` for read-only inspection. Koji and delegation use **paid OpenAI API credits**.

Koji uses Git Bash on Windows and `codex sandbox` for restricted turns. Ask mode prompts once per writable turn. Saved Koji sessions with `--ask` still require individual approvals. Try `!agent Find the bug`, `!zerg Review the repo` or `!cook Optimize the parser` as plain messages. Follow-ups queue.

Use `/sessions agent:koji`, `/resume session:<32-character ID>`, `/context` and `/handback`. Exit the terminal Koji client before resuming. With a compatible Koji build, workspace chat settings apply unless overridden by /tune. Drafts update the working card. Check /health for API and shell timings."#,
    ),
    (
        r#"audio"#,
        r#"Audio and attachments"#,
        r#"resend"#,
        r#"mermaid diagram chart latex math table formatting voice wav ffmpeg files image screenshot html browser preview uploads batch !add !send !clearfiles"#,
        r#"Use `/resend` in a task thread to replay the last answer with current formatting and linked files. This costs no model tokens. If Discord delivery failed, Nightwire retries the saved answer first. Check `/queue` for held work.
Fenced Mermaid diagrams and display math become images. Tables adapt to fit Discord. If an upload fails, Nightwire tries text instead.
Click **Open original** for trusted HTML on the desktop running Nightwire, including ratings and exports. **Quick preview** is sandboxed. Pair with `setup-phone.cmd` for **Open on phone** over Tailscale and the dashboard in `/health`. Use `/resend` to refresh the controls.
To receive a file on your phone, ask the agent to save it in this workspace and include a Markdown link like `[Listen](out/demo.mp3)`. Linked media and new documents arrive together as attachments. Tap **Attach file** for older documents and other file types anywhere under `C:\Projects`. The bot needs **Attach Files**.
In a **task thread**, send up to 10 files at once. For more, caption each group `!add`, then send `!send Review all files` without attachments. Nightwire keeps original image sizes. Discord and model limits still apply. `!clearfiles` discards staged files. Larger text and binary files get temporary paths.
Ordinary Ogg and Opus uploads arrive as files. Discord voice notes require a configured local Whisper model. Set voice_model to an absolute ggml .bin file and install whisper-cli and FFmpeg on PATH. Voice notes are transcribed locally.
If a Codex tool reports `[omitted 1 audio items ...]` for a short WAV, try writing FFmpeg output to a temporary WAV file first. Wait for FFmpeg to finish before reading it. Streaming WAV headers may lack final lengths."#,
    ),
];
