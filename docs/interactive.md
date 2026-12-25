# Live agent interaction

Use a thread reply to steer a solo Codex turn. An acceptance receipt confirms the app-server acknowledged the instruction. It cannot establish how the model used that instruction. Use `/queue` to inspect pending work and `/queue flush:True` to attempt live delivery where supported. Use `/redirect` for a replacement turn and `/stop` to cancel and clear queued work.

In ask mode the owner decides whether to allow each writable turn. Approval applies to the turn shown. Changing the default does not override explicitly configured threads. See [permissions and limits](limits.md).
