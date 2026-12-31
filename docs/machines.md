# Use Nightwire on two Windows computers

The Windows client connects directly to the computer selected in the machine menu. Start a task on the desktop, switch to the laptop and start another. Both continue independently when you close the client. Each computer needs the relevant CLI, local sign-in, files and hardware. Your model subscription is still shared if you use the same account.

```text
Win32 client
    +-- This PC   ---- loopback ---------- standalone host OR Discord service
    +-- Laptop    ---- Tailscale HTTPS --- standalone host OR Discord service
```

Each host has one endpoint. The standalone host can start Codex, Claude or Koji sessions and resume its saved sessions in the same directory. The Discord service exposes existing linked threads with their current permissions, approval flow and Discord delivery. Run only one Discord gateway per bot. A second computer can run standalone without any Discord credentials.

## Try it locally

Build with `.\build.cmd` in the Nightwire checkout on each PC. Wait for READY. The client is a separate Windows executable in the release directory. The supervisor continues to manage only its service binaries.

Run these commands once on each host in a private PowerShell window. Pick the working directory for standalone sessions before starting the host.

~~~powershell
$bin = 'C:\Projects\nightwire\native\target\release'
& "$bin\nightwire.exe" mesh init
Set-Location C:\Projects
& "$bin\nightwire.exe" mesh serve
~~~

Leave that terminal running. In another PowerShell window, run `C:\Projects\nightwire\native\target\release\nightwire-client.exe`. Select **This PC**, then **New session** (Ctrl+N). Choose the agent, model and effort in the composer. Press Enter to send or Shift+Enter to insert a line break. Your machine supplies the catalog. Existing sessions keep their agent. Model and effort selections are saved when you send and apply to the next turn. Steering a running turn doesn't switch its model.

Restart the standalone host from the same directory to continue its saved sessions. Wait for work to finish before closing it. After an interruption, check local changes before sending another instruction.

Standalone uses workspace write mode by default, subject to the provider's actual enforcement. To explicitly allow full host operations, use `mesh serve --full-host`. Treat every paired machine as trusted to run commands as the host user.

### Preview Discord chats without restarting the service

Run `mesh serve --linked` in place of `mesh serve` on the Discord machine. Paired clients can view the owner's linked threads alongside standalone sessions. Selecting a linked thread reads the latest 100 Discord messages, showing your messages and Nightwire replies in chronological order. The client refreshes the open thread every 12 seconds. Attachments appear as filenames. Archived thread names may appear after the first read.

This mode uses the local Nightwire configuration and bot credentials for read-only Discord requests. It leaves the service running, starts no second gateway and saves no copy of the conversation. Linked chats have no composer or stop controls. Use **New session** for a writable standalone conversation. To send into existing Discord sessions, use the service endpoint below.

### Existing Discord host

Instead of starting `mesh serve`, run `mesh init` once and then `mesh enable` using the new executable. Activate the updated service with `/update source:local` in Discord. The marker takes effect on the next service start. Use `mesh disable` and restart the service to remove the listener. These commands do not install a service on a new machine.

## Connect a remote client

1. Sign in to the same private Tailscale network on both machines. Limit access to the intended devices and port in your tailnet policy. On the host inspect `tailscale serve status` first. Use an unused HTTPS port to preserve existing routes.
2. On the host publish the loopback endpoint using [private Tailscale Serve](https://tailscale.com/docs/reference/tailscale-cli/serve). Never use Funnel, public port forwarding or a LAN HTTP proxy.

~~~powershell
tailscale serve --bg --https=8443 http://127.0.0.1:8420
~~~

3. Run `& "$bin\nightwire.exe" mesh key` in a private interactive host console. Transfer the key privately. Avoid shell arguments, shared clipboard history, chat and logs.
4. On the client use the actual HTTPS origin printed by Serve. Verify the hostname on the host before entering the key at the hidden prompt.

~~~powershell
$bin = 'C:\Projects\nightwire\native\target\release'
& "$bin\nightwire.exe" pair Laptop https://laptop.example.ts.net:8443
& "$bin\nightwire-client.exe"
~~~

Repeat for each remote host. No host initialization is needed on a client-only computer. Reopen the client after pairing. A network failure can leave delivery uncertain. Check the session before retrying. The open client retains the request ID for an unchanged draft.

## Access and recovery

- Remote requests require HTTPS to a ts.net machine. The server listens only on 127.0.0.1:8420. Local HTTP stays on that host. A random 256-bit bearer key is required even locally. Verify the device before pairing. A valid certificate alone does not establish that you selected your own device.
- Pairing records use current-user [Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata). The host key is shared by its paired clients. Any holder who can reach the endpoint has the same access. A compromised Windows account can read local data. Standalone SQLite stores session names, latest prompts, answers, state and request IDs under `%LOCALAPPDATA%\Nightwire\mesh` in plaintext. Agent CLIs keep their own history.
- `nightwire.exe forget Laptop` removes the local pairing only. To revoke access, take the endpoint offline, run `nightwire.exe mesh rotate`, restart the endpoint, and forget and re-pair trusted clients. To remove just the example Serve route, use `tailscale serve --https=8443 off`.
- The client displays the latest answer and session status. Standalone supports one turn per session at a time. Use Discord for approvals and queue management on linked threads. Interactive choices, cross-host transfers, automatic scheduling across hosts, full history and mobile notifications are outside this preview.
