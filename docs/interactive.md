# Answer questions and approve work from Discord

Add `interactive = ["app"]` above `[projects]` in the configuration, substituting your project alias. Restart Nightwire. This switches that project to bidirectional CLI protocols. Keep it read-only until you are ready to grant edits through the separate `writable` setting.

When the agent sends a structured question, pick one of the displayed choices. Each question can have up to 25 choices. When labels are long, Nightwire shows the full text with numbered buttons. Nightwire waits until you answer or the turn ends. Use `/board inbox:True` to find pending questions. Plain text cannot grant approval. In a live solo Codex thread it waits until all questions are answered and any required edits approved. Nightwire then sends eligible replies in order to the active turn or its continuation. Use `/queue prompt:…` for an independent turn. The interactive clients decline unsupported requests, including multi-select, free text and Codex questions marked secret. Never put credentials in Discord.

Codex in `ask` mode requests approval for each writable turn. Use `/permissions mode:write` for automatic writes or `/permissions mode:read` for read-only access. Automatic writes keep the sandbox checks and ordinary questions. See [Codex defaults](../README.md#choose-how-codex-handles-edits) to apply a mode across threads. Claude permissions are unchanged.

| Client | Scope of “Allow once” |
| --- | --- |
| Codex | One entire writable turn, including commands and edits in the workspace sandbox. Declining stops that turn. Nightwire refuses native sandbox escalations. |
| Claude Code | One restricted Edit or Write permission request within the project. The prompt shows the file path and omits contents. Claude's managed policy may allow some operations without a prompt. |

The ordinary read-only setting still allows access to readable data. Use only trusted repositories, CLI configuration, and a dedicated account free of sensitive data. The Codex app-server loads local config, including configured MCP integrations. Disable external tools locally before using this mode. Nightwire disables Codex hooks and plugins via CLI flags. Network access defaults to off. The owner can use `/permissions scope:codex-default network:True` to allow internet access on subsequent writable Codex turns. Use `network:False` to disable it. Nightwire checks the requested network policy and workspace on start and resume before sending the prompt, then applies the same policy to the turn. Read-only Codex turns stay offline. This override leaves the terminal CLI configuration unchanged. Claude runs with restricted tools. Ordinary final replies still work if a model asks questions as text.

When resuming, Nightwire requests `excludeTurns` so the app server keeps the conversation history without sending every prior turn back to Discord’s worker in a single protocol response. This keeps long sessions usable without resetting or truncating them.

## Live Codex replies

Nightwire sends owner text, a PNG or JPEG image, or both to a single active turn with `turn/steer`, the thread ID and the expected turn ID. There is one request awaiting acknowledgement at a time. A rejected request returns to its original place in the queue. If delivery is uncertain, Nightwire warns the owner instead of replaying a possible edit. Follow-ups already accepted into a turn cannot be dropped separately. The usual approval, cancellation and restart rules still apply.

A live reply gets one silent Discord receipt. **Codex accepted** means a successful steering response named the expected turn. **Recorded in this turn** means Codex also emitted a `userMessage` item with the matching thread, turn and client message ID. Nightwire assigns a fresh random `clientUserMessageId` to each request, so identical replies stay distinct. The timestamps show when Nightwire observed each signal. Events may arrive in either order.

If the CLI omits the matching event or ID, the receipt stays at **Turn entry unconfirmed**. This alone is no reason to resend. **Action unverified** means the protocol cannot tell whether the instruction changed the model’s behavior. Later tool activity and turn completion do not establish that link.

Each completed public Codex commentary message appears in the thread as a silent update, including before the first live reply. The working card shows tool activity and plan counts when Codex provides them. Nightwire omits private reasoning, raw commands and tool results. Updates arrive when Codex emits them. A turn with no commentary may show only the working card and final answer.

## Implementation and limits

[discord-coding-agent](https://github.com/xsobhi/discord-coding-agent) maps both engines' questions and approvals to Discord buttons. Nightwire uses the same interaction pattern and keeps Codex permission grants at the sandboxed turn level. The [Codex app-server](https://developers.openai.com/codex/app-server/) client initializes, opens or resumes a thread, checks sandbox and working directory, and handles `item/tool/requestUserInput`. This feature is experimental. Protocol schemas and initialization were checked with Codex 0.177.4. The [Claude CLI](https://code.claude.com/docs/en/cli-reference) client follows the [SDK control protocol](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/query.py) for [permission requests and clarifications](https://code.claude.com/docs/en/agent-sdk/user-input). It needs restricted mode support, available from 2.1.248 onward.

Offline tests use two scripted subprocesses to check the request and response formats. Validate live questions on a scratch project with your installed CLI versions before relying on interactive mode. For a named project, remove it from `interactive`, disable `codex_steering` and restart to return to the standard client.

Codex 0.177.4 also emits questions in completed assistant messages. Nightwire can handle repeated rounds, continuing with your selections in follow-up turns. Each writable follow-up in `ask` mode needs another confirmation. The completed-message flow was exercised against a live read-only Codex session with the selection supplied by a test callback. The blocking RPC flow and Claude protocol were exercised with synthetic subprocesses. Discord button delivery still needs a connected bot.
