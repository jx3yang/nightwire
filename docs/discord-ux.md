# Discord UX review

Start with what the owner sees on a phone. For each action, check what arrived, what the agent received, and how the owner can recover without another paid turn. Use a temporary database, mock Discord and scripted agents for the checks below.

## Rust regression checks

Use `cargo test --manifest-path native/Cargo.toml --workspace --locked --release`. The last Python reference is commit `d139999`. Compare Discord posts, edits, components and mentions whenever a handler changes. Matching slash command names alone misses changes to the conversation.

| Flow | What to verify | Automated checks |
| --- | --- | --- |
| Turn lifecycle | One editable status message, active Stop button, activity, elapsed time, final state and retired controls | `python_turn_card`, `discord_turn_transcript` |
| Approval and notifications | Approval prompt, decision receipt, silent updates, one completion mention by default and silent replay | `discord_turn_transcript`, `notification_modes_match_legacy_profiles` |
| Questions and queue | A long choice uses numbered buttons, the inbox shows pending work, stale Stop cannot affect a new turn | `decision_rows_fit_discord`, `inbox_shows_decisions_and_pending_replies`, `stop_card_is_scoped_to_current_message_and_queue` |
| Long replies and recovery | Code fences reopen, ordinary links stay together, updates never become replay answers | `markdown_across_messages`, `replay_ignores_updates_and_cards` |

The transcript fixture captures Discord API calls in memory. It cannot check how a specific Discord client lays out a message, delivers a push notification or handles a missing server permission.

## Historical findings and Python test references

| Situation | What went wrong | Expected experience | Tests |
| --- | --- | --- | --- |
| Discord disconnects after the agent finishes | The turn looked failed and replay could select an older answer | `/status` and the inbox point to `/resend`. The latest unconfirmed answer survives restart. No agent rerun or second ping. | `test_recovery`, `test_manager`, `test_discord_bot` |
| A formula or large Markdown attachment times out | The reply could lose its remaining text | Read the text fallback through the final sentence. If the upload actually arrived, a timeout can leave a duplicate. | `test_presentation` |
| A file link appears inside a tutorial | A nested fence or double backticks could trigger a real upload | Code examples stay inert. A real link with a quoted title delivers the intended file. | `test_exports` |
| A mixed upload arrives during work | A pasted text file or mixed group could move the conversation into the queue | Ordinary files can steer solo Codex. Files remain readable after acknowledgement. A rejected steer preserves its bytes for the queue. | `test_steering` |
| A sound sample arrives | A regular Ogg upload required voice transcription | File uploads remain files. Discord voice notes use the configured local transcriber. | `test_steering` |
| Stop after a folder moves or a batch is staged | Cancellation could fail or erase unsent files | Stop cancels work and clears queued replies. Staged files survive. A rejected group reports how many files remain. | `test_backlog`, `test_recovery` |
| All 25 recent sessions are linked or unavailable | Autocomplete appeared empty | Older eligible sessions fill the available choices. | `test_sessions` |
| Replay a formatted answer with generated media | Tables, math and message breaks could prevent image matching. Long equations lost their tails. | Match the complete latest Codex answer in raw or Discord-formatted form. Preserve the formula in new PNGs. | `test_equations`, `test_discord_bot` |
| A report link crosses the message boundary | The link could split in the middle | Prefer a newline or word boundary and keep a normal Markdown link together when it fits. | `test_presentation` |

## Cases that still need judgment

- The Rust worker saves the latest answer before delivery. If delivery fails, check `/status` or `/board inbox:True` and use `/resend` before another completed turn replaces it. A hard crash before the save can still lose the answer.
- A timeout after partial delivery leaves uncertainty about which messages Discord accepted. A resend repeats the entire answer. Check for missing sections before retrying. Automatic reruns could repeat expensive or destructive work.
- A pre-update formula truncated to its attachment description cannot be fully recovered from Discord. Generated images must still exist locally and match the latest saved Codex turn. Never attach the newest file merely because it is recent.
- Discord thread names and CLI session titles can differ. Searching a custom Discord name in the local session browser may miss the conversation. A useful next step is a separate search of linked threads that opens the existing conversation.
- Raw HTML, nested Markdown, long unbroken URLs and alternate fence styles deserve a visual pass on mobile and desktop. A mocked Discord send cannot verify client layout.

## Reusable preview pass

For changes to output formatting, try a narrow table, a wide table with emoji and links, inline and display math, a branching Mermaid diagram, a code sample containing a link, and one real local image link. Mix them into a long answer with a recognizable final sentence. Check the order, phone readability, attachments and mention count. Compare the original with `/resend` in an authorized test thread when live verification is requested. For input changes, compare idle, busy, awaiting a decision and recovering after restart. Check the agent call count and the queue after each transition.
