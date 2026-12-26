---
name: nightwire-setup
description: Install or migrate Nightwire on Windows and connect Discord to local agent CLIs.
---

# Set up Nightwire

Follow [the root guide](../../../README.md). Check Git, stable Rust MSVC, the Windows SDK and the user's agent CLI login. For Koji check Git Bash and run the native release executable’s `doctor` command. Never request a token in chat or copy one to the checkout.

Check for an existing private profile under `%LOCALAPPDATA%\Nightwire`. Use the native `status` and `doctor` commands. Preserve existing credentials and thread bindings. A legacy Windows installation uses the one-time `migrate` action after turns finish. A fresh installation uses `install`, which registers the dedicated bot's guild commands and logon task.

Confirm the owner-only private channel and the user's intended host permissions. When activation is authorized, verify `/health`, then a disposable thread, steering and graceful shutdown. Never start a second gateway for the same account.
