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
| Follow-up receipts | Reply silently to the correct Discord message, then edit only that receipt when the matching Codex turn entry appears | `followups_edit_only_their_own_silent_reply` and the app-server transcript in `native/agent/src/tests.rs` |
| Stale or failed edits | Replace a deleted card, retry a failed final edit, reject stale Stop buttons | `deleted_card_replaced_and_only_current_stop_clears_queue`, `transient_final_edit_does_not_leave_working_card` |
| Interrupted output | Recover the newest saved answer with a silent slash command, preserve text after failed media | `failed_delivery_recovers_latest_answer_through_slash_resend`, `rich_answer_upload_failure_preserves_tail_and_one_ping` |
| Decisions | Deny, stop before approval, ignore non-owner clicks, map numbered buttons to original values once | `deny_and_stop_before_approval_never_dispatch`, `question_buttons_select_original_label_once`, `discord_turn_transcript` |
| Thread entry and browser | Show the task before starting work, distinguish Open and Resume, paginate five sessions at a time | `new_thread_introduces_the_task_before_work_starts`, `session_picker_pages_fit_and_have_unique_controls` |

The supervisor runs these workspace tests before activating an update. The transcript fixture scripts the agent and captures Discord API calls in memory, including calls from spawned tasks. It cannot check how a specific Discord client lays out a message, delivers a push notification or handles a missing server permission.

## Source comparison for future migrations

Inventory the old send, edit, callback and component sites before checking the replacement. Include messages sent without slash commands. Start with `git grep -nE 'label=|\.send\(|\.edit\(|edit_original_response|notice\(' d139999 -- 'nightwire/*.py'`. For each flow check the first visible message, later edits, ownership, mentions, terminal state and fallback after failure.

| Python source | Rust owner | Comparison notes |
| --- | --- | --- |
| steering.py, controls.py | agent/src/lib.rs, worker/src/card.rs, workflow.rs | Match thread, turn and client message ID. Acceptance and recording can arrive in either order. Never infer action from tools or generated text. |
| presentation.py, native_output.py, exports.py | worker/src/discord.rs, output.rs, output/files.rs | Check formatting, media, original and Explorer buttons. Rust sends individual uploads where Python could batch files. |
| discord_bot.py, session_browser.py | worker/src/main.rs, commands.rs | Check new and existing conversations, picker navigation, status, permissions and recovery. The non-Codex indexes may lack timestamps or titles. |
| clockwork.py, maintenance.py | worker/src/schedule.rs, maintenance.rs, supervisor/src/releases.rs | `scheduled_notices_are_silent_and_not_duplicated` checks the hourly usage and health report, digest, keepalive and scheduled turn. `update_posts_drain_and_rollback_notices_in_a_disposable_profile` checks the update request and success, skipped and rollback notices with synthetic supervisor files. |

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
