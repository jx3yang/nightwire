# Nightwire backlog

This tracks the terminal-parity audit at `0ed658d`. Priorities are proposals. Check off a task when the behavior is tested and documented. See [current limits](limits.md) for the operating details and [Discord scenarios](discord-ux.md) for acceptance tests.

## P0 · Terminal parity and interrupted work

- [ ] Compare the Windows service environment with a native terminal. Preserve useful SDK, CUDA, package manager and user PATH entries without leaking bot credentials or adding unsafe executable search paths.
- [ ] Forward supported native approval and elevation requests to the owner. Codex currently forces approval policy `never`. Verify allow, deny, cancellation and unsupported requests.
- [ ] Honor CLI settings for apps, hooks and plugins where compatible with the selected permissions. Explain conflicts before starting work.
- [ ] Replace the 128-character model-name filter and fixed effort list with CLI discovery and validation.
- [ ] Handle CLI protocol records over 8 MiB without losing the turn. Test a large image event.
- [ ] Support native Windows Koji sessions. Verify session continuity and file delivery without a Linux dependency.
- [ ] Separate stopping the current turn from clearing queued messages. Preserve pending replies by default or expose both actions explicitly.
- [ ] Recover a stalled Discord connection during active work without killing a healthy agent. Test laptop sleep, lost Wi-Fi, missed messages, duplicate delivery and final-answer retrieval.
- [ ] Detect a frozen supervisor independently of exit status. Test the watchdog's 5, 15 and 60 second retries, five-minute reset, exhausted retries and deliberate stops. Evaluate longer backoff for persistent outages.

## P1 · Incoming files and voice

- [x] Remove the 4 MiB image and 40 MiB aggregate limits on ordinary and staged thread uploads. Preserve original bytes through queueing.
- [ ] Replace the 100-file staging cap with disk-backed storage and bounded memory use. Support multiple Discord messages of ten files each.
- [ ] Replace the fixed 20-second download deadline with progress-aware retries. Identify failed files and let the owner proceed with the successful subset or retry missing files.
- [ ] Support vision formats beyond PNG and JPEG when the agent accepts them. Keep originals available even when a preview is needed.
- [ ] Allow empty files. Preserve names as labels and continue rejecting traversal and malformed image data.
- [ ] Review the 64 KiB inline text budget. Keep every larger file accessible by path and show when text was supplied that way.
- [ ] Lift voice caps of 2 MiB, two minutes and 8,000 transcript characters using incremental decoding. Simplify local model setup and report transcription failures.
- [ ] Check Discord's actual avatar requirements before revising the separate 4 MiB avatar limit.

## P1 · Files sent back to Discord

- [x] Recognize Codex output file citations, preserve the path for `/resend`, offer attachments and select cited files in Windows Explorer.
- [ ] Support ordinary file selection in Explorer for Markdown links and plain paths. Test spaces, Unicode, punctuation, missing paths and duplicate mentions. Avoid treating code examples as requests.
- [ ] Make automatic delivery configurable beyond media and newly written documents. Review empty files, hidden paths, extensions, non-project folders and Explorer roots.
- [ ] Evaluate links, junctions and hard links with resolved-target checks. Keep access checks on every click and test target replacement.
- [ ] Keep Attach file and Explorer buttons usable across restarts and beyond the one-hour view lifetime. Preserve owner and thread checks.
- [ ] Adapt outgoing batches to server upload and request limits. Keep ten files per Discord message and explain oversized files individually.
- [ ] Improve HTML reports with relative assets. Offer the original on the host and explain the limits of localhost previews, sandboxing and external resources.

## P1 · Steering, sessions and permissions

- [ ] Extend live steering beyond solo Codex where supported. Handle staged mixed files, pending decisions and recovered messages. Preserve order and never automatically replay uncertain input.
- [ ] Improve receipt handling beyond the two-second end-of-turn acknowledgement window. Distinguish acceptance, recording and actual use.
- [ ] Support free-form and multi-select structured questions. Paginate beyond 25 choices. Avoid exposing secrets in Discord.
- [ ] Offer recovery choices after failed turns hold the queue. Support message corrections without silently launching duplicate turns.
- [ ] Apply permission changes to future turns when busy, queued or scheduled. Show affected work before widening permissions. Reconcile legacy ask-mode sessions with saved defaults.
- [ ] Allow relocation on resume when a working folder moves. Keep existing session identity and detect competing writers.
- [ ] Extend the five-minute session browser lifetime, improve five-item pages and provide search beyond 25 autocomplete results.
- [ ] Automate handoff briefs when switching agents. Make reviewer, architect and comparison access explicit. Remove the 24,000-character review truncation.

## P2 · Presentation and diagnostics

- [ ] Adapt two-second card refreshes to activity. Retry or combine progress and commentary when the five-second delivery budget expires.
- [ ] Offer expandable activity beyond 500 characters and optional redacted command output. Preserve public commentary and avoid logging private data.
- [ ] Review the ten-second Mermaid deadline and LaTeX limits of 1,200 characters and 100 opening braces. Keep readable source on failure.
- [ ] Turn `/diff` into a paginated diff with repo selection. It currently shows up to 1,700 bytes of Git status with an eight-second deadline.
- [ ] Improve context estimates beyond the last 2 MiB of session history. Retry slow 15-second usage and GPU probes.
- [ ] Review 2,048-character log truncation and 5 MiB rotation with four backups. Preserve useful crash context without credentials.

## P2 · Scheduling, recovery and deployment

- [ ] Support multiple schedules per thread, inherited permissions, flexible intervals, cron and indefinite runs. Revisit the one-minute to one-year delay range and finite daily or weekly repeats.
- [ ] Define catch-up and busy-thread policies. Currently only one missed occurrence runs. Avoid duplicate execution after crashes.
- [ ] Make sleep prevention during decisions configurable. Keep the 90-second crash release and per-thread visibility reminder opt-out.
- [ ] Adapt four concurrent history reads, 100-message pages and 30-second fetch deadlines to rate limits. Test outages during pagination and the two-probe reconnect rule.
- [ ] Replace rigid worker startup and acceptance deadlines (90 and 30 seconds), Git deadlines (30–60 seconds) and installation/test deadlines (120 seconds) with progress-aware handling.
- [ ] Review rollback and stopping after five worker failures. Explain the active release, retry state and last known healthy release in status.
- [ ] Queue compatible maintenance requests and explain when failed turns cancel updates. Keep graceful draining, explicit forced restarts, tested snapshots and rollback.

## Preserve and verify

- No global turn deadline, fixed simultaneous-thread cap or fixed reply queue length. One writer per session and one active turn per thread. New chats start in the default Projects folder.
- Full host, writes and networking remain available by default. Honor explicit restrictions and keep credentials outside repositories.
- Keep private-channel routing, human-owner authentication, duplicate suppression, controlled notifications and thread ownership checks. Deletion releases sessions. Archiving preserves them.
- Keep 50,000-character inline answer splitting, session history and per-thread reminders. Preserve the distinction between committing source and activating a release.
- Account for external limits such as Discord message, file, naming, button and API constraints, model context, provider quotas and OS permissions. Document the actual source of each limit before adding any new one.
