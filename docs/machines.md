# Use Nightwire on two Windows computers

The Windows client connects directly to the computer selected in the machine menu. Start a task on the desktop, switch to the laptop and start another. Both continue independently when you close the client. Each computer needs the relevant CLI, local sign-in, files and hardware. Your model subscription is still shared if you use the same account.

```text
Nightwire Client
    +-- This PC   ---- loopback ---------- standalone host OR Discord service
    +-- Laptop    ---- Tailscale HTTPS --- standalone host OR Discord service
```

Each host has one endpoint. The standalone host can start Codex, Claude or Koji sessions and resume its saved sessions in the same directory. The Discord service exposes existing linked threads with their current permissions, approval flow and Discord delivery. Run only one Discord gateway per bot. A second computer can run standalone without any Discord credentials.

![Windows chat client with a sample Codex conversation](desktop.png)

*The screenshot uses synthetic sessions and example measurements.*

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

### Continue linked chats without restarting Discord

Use `mesh serve --linked` on the Discord machine. This adds the owner’s existing threads alongside new desktop sessions. It reads the local Nightwire configuration and verifies the Discord channel using the existing bot credentials. The Discord service keeps running and owns its gateway.

Sending in an idle linked chat resumes its original provider session with the saved working directory and permissions. Desktop turns run on the standalone host. Explicit approval settings still apply. If the thread needs approval, has pending work or is busy elsewhere, Nightwire keeps the draft in the open window. Stop only controls a turn on this host. A service with transcript sync enabled may mirror external messages to Discord.

The **Transcript** source reads local Codex and Claude conversation records, including messages sent from the terminal. **Discord** shows the thread and desktop turns. If a local transcript is missing, Nightwire uses Discord automatically. This includes Koji. Older messages load in pages as you scroll up. The first Discord page covers up to 100 raw messages. Status posts and unrelated authors are filtered out. Attachments appear as filenames.

Claude records some mid-turn follow-ups in its input queue before writing the text to the transcript. While you have that chat open, Nightwire can show your recent Discord message with a **Discord** timestamp. This temporary preview matches the posting time to a pending input. It doesn’t confirm that Claude acted on the message. Once the transcript catches up, the recorded prompt takes its place. If the preview is unavailable, the recorded prompt still appears. Nightwire never resubmits a message during sync.

### Using the desktop client

| Action | Control |
| --- | --- |
| Start a conversation | **New session** or Ctrl+N |
| Send or insert a line break | Enter or Shift+Enter |
| Delete the previous word | Ctrl+Backspace |
| Find a session | Ctrl+K, type a name, press Enter |
| Rename or move a session | Click the chat title, press F2, or right-click the session |
| Create a folder | Folder-plus beside **Sessions** |
| Move a whole branch | Drag the lead onto a folder heading |
| Cycle through visible sessions | Ctrl+Tab or Ctrl+Shift+Tab |
| Read a subagent | Click the count beside the lead, then the branch |
| Reply from a nested subagent | **Reply through** or Alt+Left returns to the lead |
| Search loaded messages | Ctrl+F |
| Move through the transcript | Scroll, or Page Up and Page Down with an empty editor |
| Jump to the latest message | Down arrow in the chat or Ctrl+End with an empty editor |
| Show the original Markdown | Code icon in the header |
| Hide or show the sidebar | Ctrl+B |
| Settings and shortcuts | Gear beside the machine selector, F1 or Ctrl+, |
| Reopen with the latest tested desktop build | Ctrl+Shift+R |
| Refresh | F5 |

Click a folder to collapse it. Use the folder’s **…** menu to rename or remove it. Removing a folder returns its sessions to **Ungrouped**. Changing a desktop name leaves the Discord thread, agent session, working directory and permissions intact. **Use original name** clears a nickname. Search also matches original names and folders.

Nightwire saves labels and folders on the PC running the client, separately for each host address. Windows protects them for the current user.

Snap the window beside your work to give the conversation the full width. In a narrow window, Ctrl+B switches between the session list and the chat. On a wider screen, drag the divider to resize the sidebar.

You can start typing your next message as soon as you send. If delivery fails, Nightwire restores the original above anything you’ve typed since. Switching chats preserves unfinished drafts and their model and effort selections in memory. The sidebar marks chats with unsent text. Closing the window discards drafts after confirmation.

The client renders Markdown, tables, code and LaTeX locally. Use the message actions to quote a message or copy the source. Web links open on click. A linked absolute Windows path on **This PC** reveals the file in Explorer. For another machine the link copies the target. The client never automatically fetches images from messages.

The default **Black glass** theme pairs charcoal panels with muted blue-gray accents. Choose **Midnight blue** in settings for a deeper navy tint. Nightwire saves your choice in `%LOCALAPPDATA%\Nightwire\desktop-theme.txt`. If Reality Marble is installed, the client reads its glass finish and opacity. The color choice belongs to Nightwire.

### Read the activity timeline

Open **Transcript** in a linked Codex or Claude chat. Click a command or tool group to see individual actions, local times and reported outcomes. When available, each action shows its duration and a failed command’s exit code. **Requested** means the client has seen a call and has yet to match a result. The line above the editor shows reported progress. **Last tool** refers to a recorded action and can remain visible while the agent works on something else.

![Nightwire showing a folded group, three commands with timings, a context summary marker and an active turn](desktop-activity.png)

*Example data from the client’s rendering tests.*

**Older context was summarized** marks a provider compaction. Hover the marker for the full local date and time. Earlier messages remain available by scrolling. Activity rows use short descriptions and filenames. Raw shell arguments, tool output, private reasoning and summary contents stay out of these rows. Discord history and Koji retain their ordinary message view.

### Update the client while agents work

Open the gear and choose **Build and restart** to build and test the local checkout. Close settings to keep chatting during the build. If you or an agent already ran `.\build.cmd` and got **READY**, press **Ctrl+Shift+R** or choose **Restart to update**. **Restart client** reopens the current version when it’s already up to date.

Only the window changes. The selected machine and conversation, drafts, unsent model and effort choices and sidebar layout carry over. A send or stop already in flight finishes its receipt first. Finish any name edit before switching. If the build, verification or launch fails, the existing window stays available. The client never resends a prompt during restart.

An older paired host may have fewer activity details. On **This PC**, Nightwire can fill in details for a linked conversation after the host authorizes the transcript and the local messages match. For new host features on a remote machine, update its host separately. The desktop buttons leave the Discord service and standalone host alone.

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
- Pairing records use current-user [Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata). The host key is shared by its paired clients. Any holder who can reach the endpoint has the same access. A compromised Windows account can read local data. Standalone SQLite stores session names, desktop prompt and answer history, settings, state and request IDs under `%LOCALAPPDATA%\Nightwire\mesh` in plaintext. Agent CLIs keep their own history.
- `nightwire.exe forget Laptop` removes the local pairing only. To revoke access, take the endpoint offline, run `nightwire.exe mesh rotate`, restart the endpoint, and forget and re-pair trusted clients. To remove just the example Serve route, use `tailscale serve --https=8443 off`.
- Standalone supports one turn per session at a time. Use Discord for approvals and queue management on linked threads. Desktop session history begins with the last saved turn when upgrading from a latest-answer-only version. The optional Discord service endpoint needs an updated build for transcript paging and subagent trees.
- Switching computers selects a different host. It does not transfer files or provider sessions. Close the client any time. Keep the host running until its work finishes.
