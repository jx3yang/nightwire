# Native Windows architecture

In [desktop-owned mode](../docs/session-api.md#one-supervisor-for-discord-and-the-session-api), the logon task starts the desktop supervisor. It owns separate jobs for the Session API, gateway, scheduler and each turn. `worker/src/node/primary.rs` serves paired clients and a separate authenticated loopback endpoint for the gateway and scheduler. `worker/src/node/unified.rs` maps linked chats onto one controller. Linked and local runners survive API replacement. The old service-owned configuration remains available for existing installations.

The optional [multi-machine client](../docs/machines.md) lives in `client`. The `mesh` library handles authenticated transport and encrypted pairing records. `worker/src/node.rs` hosts standalone sessions and `worker/src/machine.rs` adapts existing Discord sessions. Each host owns its local SQLite database. In [supervised desktop mode](../docs/session-api.md), `supervisor/src/desktop.rs` reuses the independent runner pool, `worker/src/node/durable.rs` routes turn-bound input and `node/shared.rs` stores shared folders and replay cursors. No central scheduler or shared file system is required.

On older service-owned installations the Windows logon task starts a [supervisor](supervisor/README.md) that owns the profile lock. It verifies the selected release and runs the Discord worker in a Windows Job Object. The worker acknowledges gateway readiness and waits for supervisor acceptance before processing work. Task Scheduler restarts the supervisor on failure.

- `worker/src/main.rs` handles Discord dispatch, per-thread sequencing and active turns.
- `worker/src/service.rs`, `setup.rs`, `schema.sql` and `commands.json` handle setup, the scheduled task, SQLite and guild command registration.
- `agent` speaks Codex app-server JSON over stdio. `worker/src/claude.rs` streams the Claude CLI. `worker/src/koji.rs` launches `koji-code.exe bridge` for a single turn with JSONL on stdin and stdout.
- `worker/src/providers.rs` reads Claude metadata and local Koji DPAPI checkpoints. `history.rs` handles Codex session discovery and writer locks.
- `worker/src/output` handles local rendering, attachments and loopback HTTP previews. `admin` implements settings, optional native voice transcription and account tools.
- `jobs` tracks child processes and terminates descendants on cancellation or abrupt exit.

### Codex startup

An owner typing event in an idle solo Codex thread can start one unused app-server after Discord access verification. A submitted Codex `/ask` can do the same while Nightwire creates the thread. Approval-required turns skip speculative startup. The worker keeps at most one candidate for 30 seconds. It only exchanges `initialize` and `initialized`. No draft, session ID or prompt goes to Codex during warmup.

At dispatch the worker checks the working directory, access mode and user and ancestor `.codex/config.toml` files. A matching launch can finish initializing for up to 500 ms before cold fallback. The actual request supplies the model at thread start or resume and effort at turn start. No prompt is retried. The candidate serves one turn, including steering, and exits as usual. An abandoned draft does not hold a session writer lock.

Use the [root build instructions](../README.md) and [release guide](UPDATES.md). The release profile does not require a virtual environment.

Nightwire requests optional Koji events with `KOJI_NIGHTWIRE_EVENTS=1` on the bridge process. Older builds can ignore it. New builds report settings, temporary streaming drafts, and numeric request and command timings. Health sums reported input tokens and replay bytes trimmed across requests in the selected period. These are cumulative measurements, not the current context size.

### Windows desktop client

`client/src/platform.rs` hosts one winit window. egui lays out the controls, a software renderer caches tiles and Windows presents the pixels through GDI. The event loop waits for input, a network response or a scheduled repaint. It skips rendering when minimized. The client needs neither a browser runtime nor a dedicated GPU context.

`view` draws the session tree, transcript and composer. The sidebar gear opens color settings and keyboard shortcuts. Nightwire keeps its own palette and can use Reality Marble’s glass material. The official Nightwire icon is the robot from Reality Marble’s Agents tab. The welcome screen, title bar, taskbar and Explorer all use `client/src/nightwire.ico`.

Only the selected conversation is paged into the reader. Screen positions are anchored as older pages arrive or text wraps again. `transport.rs` runs network requests on a separate thread. Changing machines can cancel reads while sends retain their original destination and request ID.

The standalone host advertises `discovery: 1`. `transcript/src/discovery` matches existing bindings before adding provider sessions. The index reads Codex metadata, tracks the last complete Claude transcript line and reuses unchanged Koji checkpoint metadata. Native edges take precedence. For indirect launches it pairs Claude shell calls with results, checks process registrations or bounded completed task receipts and rejects conflicting owners and cycles. The host resolves the opaque desktop ID and validates the saved workspace again on first send. Discovery never dispatches a prompt. The older-host compatibility reader is limited to the local standalone endpoint.

`worker/src/node/steering.rs` accepts `steer` and `steer_images` only with the live turn token from the host. The request ID is claimed before dispatch to that turn's command channel. Local receipt IDs are negative and never used as Discord message IDs. The host tracks provider acceptance and recording separately. The client preserves the original token for an uncertain retry. Stop and steering skip catalog discovery.

`client/src/library.rs` keeps local aliases, folder membership and manual session order separate from host records. Each endpoint has its own library. **Default** is the built-in group for unassigned leads. The sidebar only moves leads and follows the provider’s subagent links. The client protects the library and temporary window handoff, including unsent images, with the current Windows user's DPAPI key.

`client/src/pictures` imports clipboard images and file drops in the background. Imports belong to the draft selected at paste time. A separate decoder reads visible images on demand and holds a bounded set of textures for the open conversation. The viewer releases its enlarged texture on close. The transcript reader returns references for Codex uploads, generated images and Claude image blocks. It reads pixels from the corresponding public message or completed image generation. It never promotes arbitrary tool input into a picture.

The host advertises `pictures: 1` on the session list. The authenticated `/v1/pictures` route accepts `send_images`, `steer_images` and `picture` with a 64 MiB JSON envelope. Ordinary requests retain the original limits. The standalone host stores sent originals by content hash under `mesh/pictures`. The Discord service stages images with its existing uploads. Older paired hosts keep unsupported sends as drafts. The local fallback and retention details are in [Send and view images](../docs/machines.md#send-and-view-images).

`transcript` is shared by the host and client. A history request with `timeline: true` includes compact tool records and compaction markers for Codex and Claude. The host can also report the age of the last live action. For an older local host, `transcript/src/compatible.rs` adds activity only to an authorized linked transcript whose message identities, roles and text match the local page. The Discord transcript mirror continues to use the message-only reader.

`transcript/src/context.rs` reads the latest usage from a validated lead or child transcript and caches bounded metadata. `worker/src/context.rs` applies local provider settings and model limits. Desktop reads, Discord cards and `/context` use the same accounting. `worker/src/node/clear.rs` journals the old provider ID and an idempotency key in the store that owns the chat. There is no new agent process until the next send. `worker/src/node/shared.rs` assigns a new session to its requested library folder inside that send transaction.

`client/src/update.rs` handles [client restarts](../docs/machines.md#update-the-client-while-agents-work). A successful local verification publishes a versioned client under `native/target/desktop`. The current client checks its digest and asks Explorer to start the replacement. The replacement acknowledges the handoff after drawing its first frame. Host processes, active agents and the service release pointer stay in place.

The shared transcript reader treats Claude’s local `queued_command` prompts as user messages and skips task notifications and duplicate queue bookkeeping. For outstanding inputs without text, the newest lead page exposes timestamps. The desktop can preview owner-authored Discord messages near those times while waiting for Claude to write the prompt. The optional read runs independently of transcript polling. Previews live only in the open chat and never enter the send queue.

Run these optional checks from the repository root. They draw synthetic conversations into memory using the production renderer. No desktop capture, host connection or agent call is involved. The timing sample covers layout, tessellation and software rasterization. It excludes window presentation and network time.

~~~powershell
$env:NIGHTWIRE_CLIENT_SNAPSHOTS = Join-Path $PWD 'native\target\desktop-previews'
try {
    cargo test --release --locked --manifest-path native/Cargo.toml -p nightwire-client render_synthetic
    $env:NIGHTWIRE_CLIENT_BENCH = '1'
    cargo test --release --locked --manifest-path native/Cargo.toml -p nightwire-client tests::snapshots -- --nocapture --test-threads=1
} finally {
    Remove-Item Env:NIGHTWIRE_CLIENT_SNAPSHOTS, Env:NIGHTWIRE_CLIENT_BENCH -ErrorAction SilentlyContinue
}
~~~
