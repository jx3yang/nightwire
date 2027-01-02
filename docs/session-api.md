# Developing Nightwire from a live chat

## Voice dictation

A paired client sends `{"op":"dictate"}` to warm the Windows Speech engine. Add `"pcm"` containing standard base64 of 16 kHz mono signed 16-bit little-endian samples for a transcription (up to 16 seconds). Each request stands alone. A successful reply includes `"ready":true` and a `text` string. The phone replaces the current preview as the segment grows, then appends the next segment. No chat or agent turn is created. Use only the authenticated encrypted connection for remote audio. Audio is held in memory and discarded.

## Remote links

On an explicit click, send `{"op":"open_link","id":"<session>","path":"<original Markdown destination>"}` through the paired Session API. The host checks up to eight recent transcript pages for a matching agent link. An unavailable target returns no URL. Keep the returned URL private. It grants access for up to an hour, including from other devices on the same Tailscale account that have the link. The listener ends if the API restarts. Reopen the original chat link to request a fresh preview. Remote previews use a temporary Tailscale Serve TCP forwarder with PROXY protocol v1 to a loopback listener. The host must have a signed-in Tailscale CLI with Serve enabled. A preview of a localhost app also requires that app to be running.

The browser retrieves the file directly over the tailnet, with byte ranges for media. Static HTML can load supported assets beneath its directory. A linked HTTP localhost URL with an explicit port opens through a reverse proxy. HTML referencing a single detected loopback service can also use that proxy. Only open trusted apps. The proxy can forward requests that change local state. Never put the pairing key in browser requests.

## Mermaid previews

Windows and Android request a PNG for each visible Mermaid block from the selected host.
The authenticated `/v1/pictures` endpoint accepts
`{"op":"picture","id":"<session>","mermaid":"flowchart LR\nPhone --> PC"}`.
The response contains base64 PNG bytes in `data`. The host uses the Discord renderer locally.
The original transcript stays intact, including when a diagram cannot render.
Use the source control on the diagram to inspect the original code.

Update the Session API on each host and reload the clients. Existing messages work without
asking an agent to regenerate the answer. Inputs are limited to 16 KiB and 256 lines per diagram.

## Switch Discord off or on

On a unified PC, update the Session API once to a build that supports this switch.
From the checkout, run `.\desktop.cmd DiscordOff`. Use `.\desktop.cmd Status` to
check the setting and `.\desktop.cmd DiscordOn` to reconnect.

The supervisor keeps the API, scheduler and running turns alive. The API stops the
Discord gateway and pauses mirroring, Discord history recovery, scheduled Discord
jobs and channel reports. The setting survives sign-in. Quota resumption stays
available. No pairing changes or new sign-ins are required.

Linked conversations keep their IDs and local owner bindings. Windows and Android
use provider history and local records. Discord-only messages and attachments may
be unavailable. Use a local title for a chat that needs a stable name. Explicit
Discord approval settings still require Discord. Keep the existing configuration
and bot credentials for this reversible switch. Reconnecting can resume history
recovery and scheduled work, so check for pending Discord messages first.

## One supervisor for Discord and the Session API

On a linked PC the **desktop supervisor** can own all of Nightwire. It keeps each running turn in its own Windows job. The window, Discord gateway, scheduler and Session API can change independently. Closing the window leaves the other processes running.

~~~text
Windows / mobile / custom        Discord gateway       Scheduler
            |                           |                 |
            +---------------------------+-----------------+
                                        |
                                Session API
                          chat state and routing
                            /           |         \
                      Codex job    Claude job    Koji job
~~~

The gateway forwards events and the scheduler submits due work over an authenticated private loopback endpoint. The API handles thread decisions, delivery, Discord REST requests and schedule claims. A single gateway and scheduler hold separate locks. Replacing the API briefly pauses routing. The runners keep their own agent connections and the new API reads their saved state.

### Switch once

Use this path when both the old Windows Discord task and a linked desktop supervisor are running on this PC. Keep your existing pairing and Discord configuration. Only work owned by the old Discord supervisor must finish first. Desktop turns can keep running.

~~~powershell
.\build.cmd
.\scripts\promote-desktop.ps1
.\scripts\promote-desktop.ps1 -Apply
.\desktop.cmd Status
~~~

The first script invocation checks READY, the account and private channel, and rehearses a disabled startup task. The second replaces the API, stops the idle Discord service, waits for both components to check in and replaces the old task’s action in place. Look for **Unified Session API online**. The previous task XML is saved under `%LOCALAPPDATA%\Nightwire\mesh\discord-startup.xml`. The pinned desktop supervisor starts at subsequent Windows sign-ins. Leave the active supervisor running while turns are in progress.

### Update from the window

On **This PC**, open the gear and choose **Update all** for the local checkout. **Update component** lets you select the Session API, Discord gateway, scheduler or future agent runners. The updater reuses the READY binaries when the source and hashes match. A new build runs the release tests before activation. Press **Ctrl+Shift+R** to reload just the window.

Discord’s `/update source:local` runs the same backend update as `.\scripts\update-components.ps1 All`. An open window can reload separately. `.\desktop.cmd Update` switches the API. The launcher already in memory during migration may only support local updates and rollback. The new launcher adds restart and GitHub updates on next sign-in.

Linked threads keep their permissions, queue, approvals, model settings and delivery. Steering a linked Codex or Claude turn works from either client. An explicit request for approval still requires Discord. For desktop-only and imported sessions the API reads the owner’s saved defaults at the start of each turn. Check **Settings → Desktop default** or `.\desktop.cmd Status` on the unified host. A running turn keeps its original policy through an update. Keep the host pairing key private.

### Older service-owned installation

`.\desktop.cmd Unify` is the older migration in the opposite direction. It retires a standalone desktop host and places the API inside the Discord service. It requires idle desktop turns. Skip that command on a desktop-owned installation. The standalone instructions below apply to machines without the new sign-in task.

## Standalone mode

The desktop supervisor owns one Windows Job for the session API and another for each running turn. Closing the client drops its connection. Replacing the API closes only the API job. Each runner keeps its provider process and stdin/stdout until the turn ends.

~~~text
 Windows client      Other paired clients
       └─────────┬────────────┘
                 ↓
         Session API v2 ──────── node.sqlite
                 ↑               ↑         ↑
         desktop supervisor      │         │
                 ├─────── runner v1        │
                 │         └─ Codex        │
                 └───────────────── runner v2
                                     └─ Claude
~~~

## Start once per Windows sign-in

Run `.\build.cmd` from the checkout. For a new host, run `.\native\target\nightwire-ready\nightwire.exe mesh init` once. Keep your existing pairing if already set up. Stop an old foreground `mesh serve` host only after its own turns finish. Its in-memory provider pipes cannot transfer to a supervisor.

~~~powershell
.\desktop.cmd Start -Mode linked -Workspace C:\Projects
.\desktop.cmd Status
~~~

Choose `linked` to include existing Discord threads with their saved permissions and apply the owner’s host defaults to desktop chats. Once the desktop supervisor owns Discord, the launcher selects `linked` automatically. On a standalone machine without Discord, omitting `-Mode` gives new turns full host access. Use `-Mode workspace` to scope them. Each paired client can start turns with the host’s permissions.

In standalone linked mode, a desktop turn uses this API and a Discord turn belongs to the Discord service. The service's own `mesh enable` endpoint and the standalone API cannot share port 8420. Terminal-owned processes keep their own input.

If a handoff reports **No linked desktop listener**, check `.\desktop.cmd Status`. When the desktop host is offline, run the **Start** command above with your usual mode and workspace. An existing pairing still works. If the supervisor is online, use **Update** for a newer READY build. If port 8420 is occupied without a supervisor, check which host is running before making changes. Leave the Discord service running.

## Change code while a turn runs

Run **one** of these in the checkout, including from an agent that is currently working on this host.

| Command | Effect |
| --- | --- |
| `.\desktop.cmd Build` | Run the full release build and tests, then request a local API replacement on success |
| `.\desktop.cmd Update` | Activate the current READY build without retesting |
| `.\desktop.cmd Rollback` | Return to the previous API from this supervisor lifetime |
| `.\desktop.cmd Status` | Inspect the supervisor and selected release |

Press **Ctrl+Shift+R** for the latest tested window. The regular client restart and Discord `/update source:local` each have a separate scope.

The supervisor checks the checkout fingerprint and binary hashes before draining. The outgoing API stops accepting writes, then the supervisor picks up its final launch claims. Each launch is bound to the API incarnation that accepted it. The new API binds the same port and reopens the existing database. If it fails startup checks the previous API returns. During the switch reads can fail briefly. Reconnect, check receipts and retry uncertain sends with their original request IDs. An unavailable linked Discord connection can delay startup.

The supervisor itself stays pinned. Changes to its executable or an incompatible runner protocol require an idle supervisor restart. Stopping the supervisor, signing out or restarting Windows ends its process tree. The next supervised startup marks lost turns interrupted and pending follow-ups unconfirmed. It never replays them. Keep migrations additive so older runners can finish. Runtime state and private per-turn folders live in `%LOCALAPPDATA%\Nightwire\mesh\runtime`. The real provider transcript remains on the owning computer.

## Writing another client

Pair with the selected machine as in [Connect a remote client](machines.md#connect-a-remote-client). Send JSON by POST to `/v1` with `Content-Type: application/json` and the pairing key as a Bearer header. Keep the key in the native client or a trusted game backend. Browser origins are rejected. Use Tailscale HTTPS on another device. Treat each pairing as full control of that host. Never pass a pairing key in a URL. A Rust client can use `nightwire_mesh::request` with a machine from `nightwire_mesh::config::machines()`.

[Phone pairing](android.md#first-installation) uses a separate, one-time credential. The local desktop registers a ticket digest with the Session API. The phone scans the ticket and origin, creates its own random key, and sends its key fingerprint to `POST /v1/pair` with the ticket as the bearer. The response only confirms registration. Tickets cannot submit session requests. The API accepts only one enrollment per ticket, keeps pending invites in memory for up to two minutes, and binds saved phone authorizations to the current host key. The private gateway and scheduler listener never accepts phones.

| Request | Result |
| --- | --- |
| `{"op":"list"}` | Host-local sessions, parent links, provider catalog, health, independent runner flag, release, library, revision and cursor |
| `{"op":"home"}` | Available when `list.home` is 1. Returns `codex`, `claude` and `system` for the selected desktop host |
| `{"op":"read","id":"…","source":"provider","timeline":true}` | Messages, state, progress, follow-ups, question and current steering token when available. Pass the returned `before` value to fetch older history |
| `{"op":"clear","id":"…","request_id":"…"}` | Clear an idle lead's provider continuation. Re-read the chat after `cleared` or `duplicate`. `busy` leaves it unchanged |
| `{"op":"send","id":"new:codex","prompt":"…","request_id":"…"}` | Starts a new session. Use a saved ID to resume an idle session. Optional model and effort apply to the next turn |
| `{"op":"steer","id":"…","steer":"…","prompt":"…","request_id":"…"}` | Directs input to the exact turn returned by read. Never convert a stale steer into a new send |
| `{"op":"answer","id":"…","steer":"…","question":"…","prompt":"…","request_id":"…"}` | Answers one Codex question using its current key |
| `{"op":"stop","id":"…","target_turn":"…","request_id":"…"}` | Requests stop using the current steering token |
| `{"op":"seen","id":"…","version":7}` | Acknowledge the newest displayed page using its `unread_version`. A stale revision cannot clear a newer reply |
| `{"op":"autoresume","id":"…","enabled":true}` | Set five-hour continuation on an eligible saved lead. Send false to disable and cancel any pending continuation |
| `{"op":"organize","revision":3,"library":{…}}` | Replace the shared layout only if the revision matches. On conflict reload the returned layout |
| `{"op":"events","after":42,"wait_ms":15000}` | Changes after the cursor, up to 128 per response. Wait is optional |

Use a fresh 32-digit hexadecimal request ID per input. Retry the same input with the same ID. A duplicate returns the saved session ID. A steering acknowledgement means the input is pending. Read the follow-up receipt to distinguish provider acceptance from transcript recording. Neither proves the model acted on the message. Use the same lead session ID across clients. Child sessions are read-only. Koji accepts text corrections during a turn on steering-capable bridges. A `steered` frame confirms a saved checkpoint. Live images require a new turn.

`list` and `backend` expose `desktop_access` for the selected host. The possible values are `full`, `workspace-online`, `workspace`, `read` and `ask`. Omit the label when an older host leaves the field out. This reports the default for the next desktop turn. A client cannot override it in `send`. Linked threads can have their own policy.

Use `activity_ms` (Unix milliseconds) for Latest. Include descendant activity in the lead's sort order. Only leads have `unread`, `version` and a pending `unread_version` on read. Ignore those fields on older hosts for any row with a `parent` or a `child:` ID. The branch count is the total number of descendants. Only unread leads light up a folder.

Refresh the list on `inbox` and `seen` events. Send `seen` only when a lead's newest page is actually in view. Reading history alone has no side effects. The read position is shared by all clients of this host.

On Home, provider `windows` contain `label`, `remaining` (percent), `minutes` and optional `reset`. Both `reset` and sample `at` are Unix **seconds**. Hide expired readings. Codex can return `loading: true` during an account refresh. Retry after two seconds, then poll about every 15 seconds while visible. The first CPU sample needs a second observation. Resource keys ending in `_cpu` are percentages and `_rss` values are MiB. `rust` includes `runner`, so don't add them together. See [Home](machines.md#home) for the scope of each reading.

The layout contains four maps and an optional `folder_order` array. Include each custom folder and the empty string for Default exactly once when sending that array. `folders` maps each named folder to false, `members` maps lead IDs to folder names, `titles` maps IDs to custom titles and `order` maps each folder to an ordered array of lead IDs. Strip the `linked:` prefix only for layout keys. Missing membership means Default. Its order key is the empty string. Render child rows under their parent. Keep the full layout when editing, including sessions outside the current view.

Subscribe with an authenticated WebSocket upgrade to `/v1/events?after=42` for an ongoing feed, or repeat the events request used by Windows. Start at the list cursor, advance to each returned cursor and reconnect with the last one after an update. Frames carry invalidations, never prompts or tool payloads. On `reset:true`, refetch list and the open conversation. Refresh list for library, started and finished events, and read the visible chat when its ID changes. Periodically refresh for terminal and Discord changes outside the journal. This API is per machine. It does not copy workspaces or sessions between PCs.

When `list.autoresume` is 1, a supported lead's latest page includes `autoresume.enabled` and an optional `autoresume.due` in Unix seconds. A missing due time means there is no continuation pending. The setting is shared across clients. Hide the control if the page has no setting. See [Continue after a five-hour limit](../README.md#continue-after-a-five-hour-limit) for recovery requirements.

### Replying to questions

A provider timeline can include `questions` on a Codex message. Each entry contains a `title` and an array of string `options`. The original `text` remains readable for clients that do not render buttons. These are asynchronous suggestions. They can appear in scrollback after a turn ends. Put a selected option in the draft, let the user edit it and submit through the standard `steer` or `send` path. Do not turn ordinary Markdown lists into controls.

The top-level `question` represents a pending field on an active turn. Use `answer` with its current question key and steering token. A suggestion in history never authorizes a tool or supplies that field.

### Starting in a folder

When `list.session_folders` is 1, a new `send` or `send_images` can include `"folder":"Games"`. Use an existing library folder name. Omit it for Default. This is a sidebar grouping and never selects an OS path. The host commits the session, membership, request receipt and runner claim together. A retry cannot move the session back after a later edit. If the host returns `folder unavailable`, refresh the library and let the user choose again with their draft intact.

### Reading and clearing context

The newest page can include a `context` object with `agent`, `model`, `used`, `window` (usable tokens), `total_window`, `percent`, `compact_at` (tokens) and `compact_source`. The source is `reported`, `configured`, `estimated`, `disabled`, `replay` (Koji trims by size) or `unknown`. Treat missing and null counts as unavailable. Mark estimates and never substitute cumulative session totals. Ignore usage on older pages.

Send `clear` as its own operation with a fresh request ID. It does not send a model prompt or interrupt a turn. Keep the public chat ID, discard the old steering token and re-read the newest page. A `cleared` event tells other clients to refresh. When `context.cleared` is true, the next ordinary send starts the fresh conversation. A `kind: "clear"` timeline row marks the boundary. Pass each `before` cursor back unchanged, including when it refers to previous provider history. A linked chat needs the shared host or the Discord command.

## Android builds and updates

The [Android client](android.md) uses the same authenticated endpoint as Windows. These operations transfer releases from the paired computer. None accepts a command line, checkout path, URL, signing material or caller-chosen build version.

| Request | Behavior |
| --- | --- |
| `{"op":"android_update"}` | Returns the current `version_code`, `version_name`, `sha256`, `size` and optional release notes, or `unavailable` |
| `{"op":"android_apk","sha256":"…","offset":0}` | Reads at most 512 KiB of that exact published APK. Check the returned digest and offset, decode `data` from Base64 and advance by bytes received |
| `{"op":"android_build","request_id":"…"}` | Starts one build of the signing PC's current checkout. The ID is 32 lowercase hex characters. A duplicate returns the existing job |
| `{"op":"android_build_status","request_id":"…"}` | Looks up the same job after a reconnect or lost response. Never starts a new job |

Show the build action only for `list.android_build == 1`. It requires a supervised desktop host with full access and an existing published release and signing identity. A PC permits one active build at a time. Poll for `queued` or `building`. When `ready`, match the returned version code and digest to the feed before downloading. For `busy`, `interrupted`, `unknown`, `unavailable` or `failed`, leave the installed version in place. A refreshed feed can supersede an earlier build. Never install that replacement under the original approval.

Verify size, SHA-256, package ID, signing certificate and an increasing version on the device. Ask the Android package installer to update the current app only after saving the draft. The Windows supervisor and ongoing sessions need no restart for a phone update.

## Agent messages

Ask a supervised agent on this PC to coordinate with a named chat. The [nightwire-message skill](../.agents/skills/nightwire-message/SKILL.md) guides both sessions through routine questions, decisions and verification on that issue across turns. A useful reply goes directly to the original sender. A one-way handoff ends after delivery. The agents should bring you decisions they cannot resolve or actions that need new permission. An incoming message never grants approval.

Use `nightwire.exe agent list` in the agent's shell and pipe the message to `nightwire.exe agent send <destination-id> <request-id>`. A separate terminal has no sending session. For a reply, match the original sender's public ID against the roster. This works after a rename. Use a fresh 32-digit hexadecimal request ID for each new message and keep it for retries.

The native helper identifies its ancestor runner and handles pairing locally. It calls the authenticated `POST /v1` endpoint with these operations.

| Operation | Fields | Result |
| --- | --- | --- |
| `agent_list` | `runner` | `self` and a list of lead chats with `id`, `name`, `agent` and `state` |
| `agent_message` | `runner`, destination `id`, `message`, `request_id` | Submission status, request ID and any `discord_unconfirmed` mirror failures |

The server resolves the sender from the live runner. Never put the runner identifier or pairing key in a prompt. This is attribution within a trusted Windows account. Processes with full account access share that trust. Sessions on other PCs, self-addressed messages and direct delivery to child chats are unsupported.

An idle recipient starts a normal turn (`accepted`) and may consume quota. A working Codex, Claude or Koji chat receives a follow-up for that exact turn (`steering`). A stale follow-up never starts a new turn. A receipt can confirm recording without proving the agent acted. Replies require a separate send.

Both chats receive a history item with the same `mid`, agent role, `sender`, `recipient` and `delivery`. The label uses the provider, a custom or linked name when available, and a short ID. Failed submissions appear only on the sending side. In unified mode Nightwire also mirrors the exchange to each linked Discord thread. Do not retry a submitted message to repair a missing Discord post.

## Steering from another client

Address each conversation by machine and lead session ID. Fetch it with `read` and keep the token from the turn the user saw. A stale turn response should leave the draft available for review. Looking up a new turn at submission time could send an instruction to the wrong turn.

~~~rust
use nightwire_mesh::{config::Machine, request};
use serde_json::{Value, json};

async fn steer_chat(machine: &Machine, lead: &str, turn: &str, text: &str,
                    request_id: &str) -> anyhow::Result<Value> {
    request(&machine.url, &machine.secret, json!({
        "op": "steer", "id": lead, "steer": turn,
        "prompt": text, "request_id": request_id
    })).await
}
~~~

Generate the request ID once, before calling the helper. Keep the pairing key, provider files and process control inside trusted native code. A client only needs the session state, visible chat and submission receipts.

On the latest provider page (`source: "provider"`, `timeline: true`), use `followups[].key` to match each receipt to the original request. If a receipt includes a `draft`, show it once with its delivery state. Claude can write the actual transcript later. While `transcript` is `pending`, keep the draft even when the same text already appears in the chat. Remove that draft when `transcript` becomes `visible` on the current page or `earlier` after it scrolls out of the latest page. Never resubmit a draft during refresh or reconnect.

## Reproduce the handoff test

After READY, run `powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File .\scripts\test-desktop-handoff.ps1`. It checks the PowerShell launcher with a simulated Explorer, then runs the real supervisor with a disposable profile, fake Codex and Claude executables and an ephemeral loopback port. It verifies the advertised full host default against the sandbox sent to Codex and the flags passed to Claude. Repeat with `-Mode workspace` to exercise the scoped path. Two release directories use the same certified binaries. The test checks process identity, delivery, folder state, questions, event replay, rollback and API crash recovery without an agent account.

## Qwen Code with local Basalt

Install Node.js 22 on the Windows host and run
`npm.cmd install --global --prefix "$env:APPDATA\npm" @qwen-code/qwen-code@0.36.1`.
Start Basalt with the text model `qwen4` at `http://127.0.0.1:18212/v1`.
In the desktop or Android session picker choose **Qwen Code** for a new chat
(Session API ID `new:qwen`). Existing Koji chats stay with Koji.

The worker passes prompts through stdin and resumes Qwen Code's own recorded
session by UUID. Inference uses a placeholder key and a fixed local endpoint.
Keep Qwen Code's user settings in sync with Basalt. For a 32K server merge
these fields into `%USERPROFILE%\.qwen\settings.json`.

~~~json
{
  "env": {"BASALT_LOCAL_KEY": "local"},
  "modelProviders": {"openai": [{
    "id": "qwen4", "baseUrl": "http://127.0.0.1:18212/v1",
    "envKey": "BASALT_LOCAL_KEY",
    "generationConfig": {"contextWindowSize": 32768, "maxTokens": 4096}
  }]}
}
~~~

Safe mode disables custom extensions and hooks. Read-only uses plan mode,
workspace access uses auto-edit, and full host uses yolo. These are CLI
permissions. Tools can still use the network. Send text and wait for the
answer before following up. Stop cancels the process. There is no live
steering or Discord thread import for this provider.
