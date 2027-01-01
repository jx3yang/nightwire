# Discord UX review

Start with what the owner sees on a phone. For each action, check what arrived, what the agent received, and how the owner can recover without another paid turn. Use a temporary database, mock Discord and scripted agents for the checks below.

## Rust regression checks

Codex turn cards show model and reasoning effort below permissions. Check Working, Complete, Stopped and Failed. The first card fills missing thread settings from the active Codex profile or user config. Unavailable values read as unknown. Later edits use settings reported by Codex, with explicit `/tune effort` taking precedence.

Use `cargo test --manifest-path native/Cargo.toml --workspace --locked --release`. The last Python reference is commit `d139999`. Compare Discord posts, edits, components and mentions whenever a handler changes. Matching slash command names alone misses changes to the conversation.

| Flow | What to verify | Automated checks |
| --- | --- | --- |
| Turn lifecycle | One editable status message, active Stop button, activity, elapsed time, final state and retired controls | `python_turn_card`, `discord_turn_transcript` |
| Approval and notifications | Approval prompt, decision receipt, silent updates, one completion mention by default and silent replay | `discord_turn_transcript`, `notification_modes_match_legacy_profiles` |
| Questions and queue | A long choice uses numbered buttons, the inbox shows pending work, stale Stop cannot affect a new turn | `decision_rows_fit_discord`, `inbox_shows_decisions_and_pending_replies`, `stop_card_is_scoped_to_current_message_and_queue` |
| Asynchronous Codex prompts | Deliver the question and options as an update while the agent continues. Keep normal steering available and the final response separate. | `async_prompts_and_notices_cannot_overwrite_the_final_answer`, `resume_steer_question_and_final_message` |
| Long replies and recovery | Code fences reopen, ordinary links stay together, updates never become replay answers | `markdown_across_messages`, `replay_ignores_updates_and_cards` |
| Follow-up receipts | Reply silently to the correct Discord message, then edit only that receipt when the matching Codex turn entry appears | `followups_edit_only_their_own_silent_reply` and the app-server transcript in `native/agent/src/tests.rs` |
| Stale or failed edits | Replace a deleted card, retry a failed final edit, reject stale Stop buttons | `deleted_card_replaced_and_only_current_stop_clears_queue`, `transient_final_edit_does_not_leave_working_card` |
| Session context | Count recent usage separately from lifetime totals. Keep the card compact, mark estimates, and wait for a new reading after compaction | `codex_uses_distinct_raw_and_effective_limits_and_session_override`, `claude_input_includes_cache_once_and_excludes_output_and_other_agents`, `context_skips_partial_lines_and_respects_compaction` |
| Fresh context | Preserve the chat and settings, refuse active or pending input, suppress stale retries even after a new provider session starts | `clear_is_shared_across_clients_and_only_resets_an_idle_provider`, `clear_keeps_the_chat_settings_and_history_and_next_send_has_no_provider_id` |
| Interrupted output | Recover the newest saved answer with a silent slash command, preserve text after failed media | `failed_delivery_recovers_latest_answer_through_slash_resend`, `rich_answer_upload_failure_preserves_tail_and_one_ping` |
| Decisions | Deny, stop before approval, ignore non-owner clicks, map numbered buttons to original values once | `deny_and_stop_before_approval_never_dispatch`, `question_buttons_select_original_label_once`, `discord_turn_transcript` |
| Thread entry and browser | Show the task before starting work, distinguish Open and Resume, paginate five sessions at a time | `new_thread_introduces_the_task_before_work_starts`, `session_picker_pages_fit_and_have_unique_controls` |

The supervisor runs these workspace tests before activating an update. The transcript fixture scripts the agent and captures Discord API calls in memory, including calls from spawned tasks. It cannot check how a specific Discord client lays out a message, delivers a push notification or handles a missing server permission.

## Response time checks

### Final delivery

The clock starts when the worker receives the final answer from the agent. The worker saves the answer and posts it to Discord. The working card finishes in parallel. Its edit, earlier progress messages, model work, manual `/resend` and later button clicks are outside the delivery measurements.

| Dashboard stage | Measurement per answer |
| --- | --- |
| First Discord post | Elapsed time through the first accepted message or upload. Discord acceptance cannot establish when the user's client displayed it. A later failure does not erase this sample. |
| Formatting and rendering | Cumulative section parsing, link and table formatting, message splitting and diagram or equation rendering, including waits for a rendering worker. |
| Discord checks and posts | Cumulative permission check waits and ordinary message POST calls, including rate-limit waits. |
| Attachment uploads | Cumulative multipart attempts, including failed attempts followed by fallback controls. File reads are separate from transfer time. |
| Total without / with uploads | Elapsed time through completion of the send path, split by whether a multipart transfer was attempted. A reply with only file buttons may have no uploads. |
| All completed deliveries | The existing final delivery series, including saving, local file preparation, formatting, API calls and uploads. |

First post and total are elapsed times. Adding their percentiles to stage medians would count some work twice. For slow replies, compare first post with total and check which upload group was slow. Interrupted sends and failed upload attempts have separate counters. Earlier versions recorded only total time, so the historical sample counts can differ.

### Codex warmup measurements

Use `/health hours:24` for the largest retained window. Compare **Resume warm** against **Resume cold**, and **New warm** against **New cold**. Rows show p50, p95 and count, measured from solo Codex launch (before warmup checkout) to a validated `turn/start` response. A cold fallback includes time spent waiting on the candidate. Failed starts without an acknowledgement have no latency sample. Discord intake, working-card creation and model generation are outside this interval. A difference between medians estimates the opportunity for savings. Fast sends and different workloads can bias this comparison.

The worker saves numeric samples asynchronously in the existing SQLite `metrics` table for 24 hours. No message, path, session ID or PID is stored with these metrics. Compare time to the first nonempty Codex text delta separately using the same four groups with a `_delta` suffix. Durations are seconds.

```sql
SELECT name, count(*) AS n, round(avg(value)*1000,1) AS mean_ms
FROM metrics
WHERE stamp >= unixepoch()-86400
  AND (name GLOB 'warm_*' OR name GLOB 'cold_*'
       OR name IN ('pre_init','pre_used'))
GROUP BY name;
```

`pre_init` measures speculative initialization, and `pre_used` measures remaining checkout wait for a usable candidate. Warmup counters describe events in the window. A start and its outcome can fall in different windows. Expired and replaced slots indicate speculative work that may have gone unused.

**Idle Codex avg** reports paired `pre_rss` and `pre_private` snapshots in MiB for the prepared server and visible descendants at readiness. Samples are skipped if the server leaves the slot during measurement. This is neither a peak nor a time-weighted average. The same processes may already appear in **Children**. Compare **Worker** plus **Launcher** with the historical Python service, then add idle Codex separately to estimate the cost while waiting. RSS can include shared pages.

Run `cargo test --manifest-path native/Cargo.toml -p nightwire --release --locked discord_rest_budget_per_turn -- --nocapture` to count requests in two consecutive, short, single-message turns. The fixture dispatches a gateway message and waits for the working card, agent answer and final edit. It excludes periodic history scans, startup, retries, HTTP rate limits and media uploads.

| Turn | Channel reads on intake | Reads before agent launch | Reads at completion | Writes | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| Rust baseline `d351428` | 2 | 2 | 4 | 3 | 11 |
| First turn with empty cache | 2 | 0 | 0 | 3 | 5 |
| Next turn with valid cache | 0 | 0 | 0 | 3 | 3 |

Channel validation runs both reads concurrently. Successful checks expire after 15 seconds. Gateway channel changes, reconnects and access errors invalidate them earlier. A missed permission event can therefore leave the previous result in use until expiry. A long turn may need fresh checks at completion.

Nightwire starts the same checks in the background when the owner types in a bound thread, during a slash acknowledgement and on the first nonempty Codex text delta of each message. No partial Codex text is displayed. A typing event alone never starts a turn. If a client omits typing events, a message arrives immediately or a check expires, the normal intake path still verifies access. Abandoned drafts can incur extra reads.

Run `cargo test --manifest-path native/Cargo.toml -p nightwire --release --locked typing_and_text_delta -- --nocapture` for a paired check with 200 ms simulated channel reads and instant message writes. The test clears the cache before the answer to represent a long turn. Compare the cold case with the case where both hints arrive early enough for checks to finish. The printed times cover message handling through submission and final answer through idle. They exclude the preceding typing and generation time.

In `/health`, **Channel check** is the verification portion of **Message intake**. **First Codex delta** measures time from agent launch to the first observed nonempty Codex text fragment. **First agent text** still measures the first deliverable text event. These measurements overlap. Compare similar thread workloads and separate attachments from short text when investigating slow turns.

`blocked_progress_cannot_block_answer_or_overwrite_completion` holds a progress edit open while the agent emits 100 more updates and a final answer. The answer must arrive before the edit is released. The completed card must be the last edit. Only routine activity labels are coalesced.

For live comparisons, use matched workloads and compare `/health` intake, dispatch and delivery percentiles. Delivery now ends when the answer and associated files finish sending. A parallel status edit may still be settling. Request counts alone do not predict elapsed time.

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
