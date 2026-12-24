# Following a turn from Discord

[Agentcord](https://github.com/radu2lupu/agentcord) edits live updates in place, offers a task board and hides tool output by default. [Discode](https://github.com/siisee11/discode) forwards agent events with hooks and uses project channels. Nightwire uses one changing status message per turn in the conversation thread. Progress edits are limited to one every two seconds. The CLI adapters expose activity labels and, when Codex emits a checklist, completed step counts. Final answers arrive as normal messages. Raw command output, intermediate reasoning and token-by-token drafts stay off the status card.

Nightwire mentions the configured owner once at the start of a final answer, including a Markdown preview. Progress updates and `/resend` never ping. Only the owner can be mentioned on that first message. Other users, roles and everyone are excluded. Existing threads with the old default now get completion mentions. The previous setting stored the same value for the default and an explicit opt-out. Use `/tune notify:False` to mute a thread or `/tune notify:True` to include failure and decision alerts. Ordinary triple-backtick code blocks reopen across [Discord message limits](https://docs.discord.com/developers/resources/message). If the bot can **Attach Files**, responses over 50,000 characters get a preview and a Markdown file. Otherwise the answer comes in multiple messages.

## Mermaid diagrams

Nightwire renders fenced `mermaid` blocks locally as PNGs with mmdr. The Nightwire theme uses a navy background, cyan arrows and rounded boxes. Flowchart branches labeled Yes and No appear in green and red. Mermaid blocks with their own YAML front matter keep their supplied configuration. Plain code fences starting with a directed `flowchart`, `graph` or `sequenceDiagram` also work. The PNG includes the diagram source for `/resend`. If the renderer cannot handle the syntax or Discord cannot accept the attachment, the code stays in the reply. The Markdown attachment threshold still applies.

## Equations

In normal replies, Nightwire renders display math between `\[ … \]` or `$$ … $$` as a PNG beneath the preceding text. It uses Matplotlib MathText locally. There is no external formula service or TeX installation. Enable **Attach Files** for image delivery. If the upload fails or a formula exceeds the renderer's limits, the reply falls back to text.

Inline expressions such as `$x_i^2$` or `\(\alpha \leq \beta\)` become copyable text like xᵢ² or α ≤ β. Unsupported notation stays visible as code. Use backticks or a fenced code block to show literal LaTeX. The 50,000-character Markdown attachment threshold still applies to the original reply.

## Replaying an answer

If an agent finishes but Discord delivery raises an error, check `/status` and use `/resend` before starting new work. The latest undelivered answer in that thread survives a restart in the local sessions database. Successful resend, a newer completed turn, `/reset` or closing the thread clears it. A timeout can leave a partial or duplicate message on Discord. Review any held follow-ups with `/queue` before using `/queue resume:True`.

Use `/resend` in a task thread after an update to try the current formatter and file delivery without spending model tokens. When there is no undelivered answer, Nightwire reads its latest identifiable answer from Discord history, skips upload buttons and progress cards, and posts the result in the same thread. It needs **Read Message History**. The command leaves the agent session and queue alone.

Replay uses the text Discord retained, so earlier formatting changes may remain. Linked media comes from the current workspace files, which may have changed since the original answer.

## Opening HTML on your computer

For a trusted report such as `[Report](out/report.html)`, click **Open original**. This owner-only button opens the actual file on the desktop running Nightwire, even if you click from another device. On native Windows, Nightwire opens the file with the default HTML application. On WSL, Nightwire asks Windows to open the file with its default HTML application. Windows interop must be available. Nightwire adds no browser restrictions to the original, so local media, ratings and exports behave as they do when opening that file manually. Normal browser rules for local files still apply.

Use **Quick preview** for a sandboxed view in your browser on the same computer. Use `/resend` to refresh both controls if the file changed, the button expired after an hour, or Nightwire restarted.

Nightwire starts an HTTP listener on `127.0.0.1` only when needed. Each random link grants local access to the linked HTML and supported static assets (stylesheets, scripts, fonts, images, audio, video and WebVTT captions) in its directory and visible subdirectories. Keep previews in a dedicated output directory. Closing the task thread with `/close` revokes access. The link works without Discord’s **Attach Files** permission.

Use relative media paths like `audio/clip.wav` or `demo.mp4` for playback and seeking. Keep the files beside the report or in visible subdirectories. Absolute `file://` URLs and paths to parent directories will not work.

For **Quick preview**, self-contained HTML works best. The browser sandbox allows scripts but blocks remote resources, API requests, forms and access to browser storage. Ask for a standalone report with inline data if a chart relies on a remote library or backend.

## Receiving files on your phone

Ask the agent to save its output in the thread’s working directory and include a Markdown link such as `[Listen](out/demo.mp3)` or `[View](out/plot.png)`. Nightwire posts linked audio, videos and images automatically, regardless of age. It groups attachments in link order, splitting them across messages as needed. PDFs, Office documents and CSVs are included automatically when modified since the turn started. It uses file timestamps, so edits by other processes in the same workspace count too. Playback depends on your Discord client and file format.

Older documents and all other file types get an owner-only **Attach file** button. Check the displayed path before tapping. The button lasts one hour or until Nightwire restarts. If a file changes, ask for a fresh link. Uploads go to the thread and Discord stores a copy.

On Windows, use a relative link like `[Report](out/my%20report.pdf)` or an absolute path with a drive letter. UNC links must stay in the authorized workspace. Nightwire excludes junctions, alternate data streams, device names and WSL shares.

Enable **Attach Files** for the bot. If a file exceeds the server limit, ask for a compressed version. Any file type under the default projects folder can be linked, including hidden files, extensionless files and files in sibling projects. Relative links start at the thread’s working directory. Absolute paths and `~/Projects/…` links also work. Outside that tree, only the original workspace’s visible media, supported documents, text, Markdown and ZIP files are eligible. Symlinks, hard links, empty files, external URLs and code samples are excluded. Progress updates and prompts never trigger uploads.

## Sending files

Send up to **10 files per Discord message** in a task thread. Captions are optional. Use an ordinary message for a single group. To combine multiple messages into one request, use these literal captions and messages in the same thread.

1. Attach up to 10 files and type just `!add`. Wait for the staged count.
2. Repeat with more groups. You can stage up to 100 files and 40 MiB total.
3. Send `!send Compare all the reports` without attachments. Replace the instruction with your own. Use `!clearfiles` instead to discard the batch.

Staging uses no agent turns. It survives a restart. Ordinary messages do not consume staged files. Staged data stays in the local Nightwire database until submitted or cleared. `/stop` and `/redirect` preserve unsent staged files. Resetting or closing a thread clears them. After submission the usual queue and delivery rules apply.

Nightwire accepts Unicode, punctuation, dotfiles, extensionless names and duplicate names. Path separators, control characters and empty files are rejected. Small UTF-8 text files go inline as untrusted JSON up to 64 KiB combined. Larger files and binary data get private, numbered temporary paths for the turn. Agents need suitable tools and access to those paths to interpret files such as PDFs and spreadsheets. Nightwire does not extract uploaded archives. Avoid uploading secrets.

## Optional voice notes

Install [faster-whisper](https://github.com/SYSTRAN/faster-whisper) into the bot environment with `.venv/bin/python -m pip install faster-whisper`. Supply a local converted Whisper model directory containing `tokenizer.json`. Add the following setting above `[projects]` and restart the bot.

```toml
voice_model = "/absolute/path/to/faster-whisper-small"
```

Record a Discord voice message in an Ogg container, up to 2 MiB and two minutes long. Decoding and transcription run locally on CPU. The transcript is sent directly to the selected coding agent as your instruction. Discord receives the recording. Recognition can make mistakes, so use text for precise filenames and consequential actions. Omit the setting to disable voice input.

## Model settings

[Claude Code](https://code.claude.com/docs/en/cli-reference) and [Codex](https://developers.openai.com/codex/config-reference/) have model-specific effort options. The CLI may reject a value even when it is valid for another model. Clear overrides to return to the CLI's inherited settings.

## Screenshots

Send PNG or JPEG images up to 4 MiB each with or without a caption. Ordinary mixed attachments and voice transcripts support live steering on solo Codex turns. A staged `!send` batch with non-image files queues when busy. Regular Ogg or Opus uploads are treated as files. Model image limits still apply. Nightwire checks file signatures and uses a private temporary directory during the turn. Codex receives a local image path and Claude receives base64 image content. The temporary copy is removed when the turn exits normally or is cancelled. Discord, CLI history and providers may retain the image. Use a vision-capable model and remove sensitive content first.
