---
name: nightwire-debug
description: Diagnose an existing Nightwire Windows installation, session, command or update failure.
---

# Debug Nightwire

Check the checkout and the installed release separately. From the repository root run `.\native\target\release\nightwire.exe status` and `.\native\target\release\nightwire.exe doctor`. The former checks the supervisor lock. The latter reads the profile and Discord REST configuration without starting a gateway.

Use `/health` to check both runtime labels. Inspect the profile's `logs/native-worker.log` and `runtime/supervisor-native.log` for the incident window. Report symptoms and timing without identifiers or secrets. Use `/status`, `/board`, `/queue` and `/recover` to distinguish active work, saved follow-ups, lost delivery and missing messages. Preserve the original thread. Never remove writer locks.

Use [maintenance](../../../docs/maintenance.md) for staged test failures and rollback. Reproduce failures with synthetic fixtures and Cargo tests before changing production. Do not launch a second bot, alter the live database, re-register commands or deploy during diagnosis.
