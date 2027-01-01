# Use Nightwire on two Windows computers

The Windows client connects directly to the computer selected in the machine menu. Start a task on the desktop, switch to the laptop and start another. Both continue independently when you close the client. Each computer needs the relevant CLI, local sign-in, files and hardware. Your model subscription is still shared if you use the same account.

```text
Nightwire Client
    +-- This PC   ---- loopback ---------- standalone host OR Discord service
    +-- Laptop    ---- Tailscale HTTPS --- standalone host OR Discord service
```

On the PC running Discord, [unified mode](session-api.md#one-supervisor-for-discord-and-the-session-api) shares one supervisor, the full Session API and live steering with Discord. The separate standalone mode below also works without a bot.

Each host has one endpoint. The standalone host can start Codex, Claude or Koji sessions and resume its saved sessions in the same directory. The Discord service exposes existing linked threads with their current permissions, approval flow and Discord delivery. Run only one Discord gateway per bot. A second computer can run standalone without any Discord credentials.

![Windows chat client with a sample Codex conversation](desktop.png)

*The screenshot uses synthetic sessions and example measurements.*

## Keep one Windows taskbar icon

Use `native\target\release\nightwire-client.exe` for your Nightwire shortcut.
If a reload opens a second taskbar icon, run `.\scripts\repair-taskbar.ps1`
from this checkout and reload with **Ctrl+Shift+R**. The script tags existing
Nightwire shortcuts for this checkout with the same app ID as the versioned
client. It leaves their targets and your pin order intact.

## Dictate on Windows

In **Settings → Microphone**, choose an input for this PC or follow the Windows
communications default. Use **Test microphone** to check levels and sample words,
then **Finish test**. The sample stays out of your drafts and chats.

Click the microphone to start and click again to finish. During hands-free
dictation, click Send to finish and send the final transcript in one step.
For push-to-talk, hold
the microphone for at least 0.3 seconds or hold **F8**, then release to finish.
**Esc** cancels. The preview changes as you speak. The final words are appended to
your draft. Review them and press Enter to send or steer.

Install [Speech](https://github.com/jx3yang/speech) with its `setup.ps1` on the
computer running the window. Audio stays on that PC even when the chat runs on a
remote machine. Switching chats or leaving the window cancels dictation.

## Try it locally

Build with `.\build.cmd` in the Nightwire checkout on each PC. Wait for READY. The client is a separate Windows executable in the release directory. The [desktop supervisor](session-api.md) can keep turns alive through local API updates. It runs independently of the Discord service.

Run these commands once on each host in a private PowerShell window. Pick the working directory for standalone sessions before starting the host.

~~~powershell
$bin = 'C:\Projects\nightwire\native\target\release'
& "$bin\nightwire.exe" mesh init
.\desktop.cmd Start -Workspace C:\Projects
~~~

The desktop supervisor runs in the background. Run `C:\Projects\nightwire\native\target\release\nightwire-client.exe`. Select **This PC**, then **New session** (Ctrl+N). Choose the agent, model and effort just above the message box. Press Enter to send or Shift+Enter to insert a line break. Your machine supplies the catalog. Existing sessions keep their agent. Model and effort selections are saved when you send and apply to the next turn. Steering a running turn doesn't switch its model.

From the checkout, use `.\desktop.cmd Build` to build, test and replace the API while work continues. Use `.\desktop.cmd Update` for an already certified build. After signing into Windows again, start with the same mode and workspace. The legacy foreground command `nightwire.exe mesh serve` still needs its terminal to stay open. Wait until that host is idle before switching to supervised mode.

**New standalone hosts default to Full host.** A paired client can start agents that run commands as your Windows user without routine approvals. `-Workspace` sets the starting directory. Use `.\desktop.cmd Start -Mode workspace` to limit access, or `nightwire.exe mesh serve --workspace` in a foreground terminal. Updating an existing workspace supervisor keeps its scope.

**New session** and **Settings → Desktop default** show the selected host’s policy. In Full host, Claude Code gets its normal tools, including the shell. Nightwire passes `bypassPermissions` and leaves out the file-only tool list.

### Continue linked chats without restarting Discord

Use `.\desktop.cmd Start -Mode linked` on the Discord machine. This adds the owner’s existing threads alongside new desktop sessions. It reads the local Nightwire configuration and verifies the Discord channel using the existing bot credentials. The Discord service keeps running and owns its gateway.

On a linked or unified host, new, resumed and imported desktop chats use the owner’s saved defaults at the start of each turn. A fresh installation uses Full host. Explicit read-only, approval, workspace and network settings still apply. You can keep the same chat after an update. A turn already in progress keeps its original permissions.

Sending in an idle linked chat resumes its original provider session with the saved working directory and permissions. Desktop turns run on the standalone host. Explicit approval settings still apply. If the thread needs approval, has pending work or is busy elsewhere, Nightwire keeps the draft in the open window. Stop only controls a turn on this host. A service with transcript sync enabled may mirror external messages to Discord.

The **Transcript** source reads local Codex, Claude and Koji conversation records, including messages sent from the terminal. **Discord** shows the thread and desktop turns. If a local transcript is missing, Nightwire uses Discord automatically. Older messages load in pages as you scroll up. The first Discord page covers up to 100 raw messages. Status posts and unrelated authors are filtered out. Attachments appear as filenames.

Claude sometimes queues a follow-up before writing its text to the transcript. For desktop follow-ups Nightwire keeps the message visible across refreshes and chat switches, including when you send identical messages. **Written to Claude** means Nightwire wrote to the CLI. When the corresponding input ID appears in the transcript, that entry replaces the pending bubble. Neither state proves Claude acted on the instruction.

For a message sent in Discord, Nightwire can show a temporary **Discord** preview by matching the posting time to a pending input. Once the transcript catches up, the recorded prompt takes its place. If the preview is unavailable, the recorded prompt still appears. Nightwire never resubmits a message during sync.

### Continue a session from a terminal or editor

Open **Default** or press **Ctrl+K** to find a conversation. The standalone host checks the Windows user's Codex, Claude Code and Koji histories when the list refreshes. Press **F5** to check immediately. Each paired client sees the history on its selected host. Sessions already represented by a desktop or linked chat keep their existing row and folder.

Expand a lead to see its subagents. Nightwire checks provider relationships first. It can also match a launch by Claude to a separate Codex or Claude session using the corresponding tool result, launch time and session metadata. Select a child to inspect it and use **Alt+Left** to return to its lead.

When a PowerShell background job redirects Codex output, Claude's job receipt can lack the session ID. Nightwire checks the receipt, the explicit working directory and the complete literal prompt piped to `codex exec`. Exactly one matching execution must have started within 30 seconds of the launch. Matching titles alone never group chats. Ambiguous sessions stay separate.

Opening a chat reads history without starting an agent. Sending resumes its saved session in its original working directory under the host's existing permissions. If the session says **Open elsewhere**, close its other writer before continuing here. A completed background job may still have a transcript after its temporary folder is gone.

### Steer a running turn

During a Codex or Claude turn started on the desktop host, type a follow-up or paste an image and press **Enter**. The arrow sends to that turn. The separate red square stops it. New model and effort choices apply when a new turn starts.

When Codex asks a question and keeps working, the **Transcript** view shows suggested replies inside the message. Click one to add it to your draft, edit it if needed, then press **Enter** to send. For several questions, choose an answer for each. You can change your choices before sending. After the turn ends, a reply starts another turn in that session.

![Two suggested replies in a Codex message](desktop-suggestions.png)

When Codex pauses for an answer, click **Answer** above the composer. Select an option or type your own answer. The normal composer stays separate. A follow-up sent while Codex is waiting goes to the turn after the question is answered. Tool approvals keep their existing permissions.

![A working Codex turn with a recorded follow-up, linked files and separate Stop and Send controls](desktop-live.png)

The footer distinguishes sending to the host, acceptance by Codex or a write to Claude's input, and a recorded message. A receipt can't tell you whether the model acted on the instruction. If a turn ends before delivery, check the draft or the message marked **Not delivered**. Nightwire never automatically resubmits a late follow-up. Koji accepts the next message when it finishes.

The window and host update separately. A newer window can show local history on **This PC** while an older standalone host finishes its work. Restart that host with the same folder and flags when idle to enable steering and continuing newly discovered sessions. An outside terminal owns its own active turn.

### Home

The desktop client opens on **Home**. Choose **Home** or press **Ctrl+1** to return from a chat. Press Esc to return to the selected chat. Switching to Home keeps drafts and leaves new replies unread. The machine selector changes which computer reports usage.

![Home showing example account limits, weekly targets and process memory](desktop-home.png)

*Illustrative data from the native renderer.*

- **Codex and Claude Code** show the percentage left, a countdown and the reset date and time in your local time zone for each available window. The countdown runs on your device, switches to seconds in the final minute and makes no additional usage requests. The white tick marks how much weekly quota would remain at an even pace when the reading was taken. Remaining usage to the right of the tick means you're under pace.
- **Nightwire** shows CPU as a share of the selected computer's logical processors and memory as working set in MiB. The client row covers Nightwire windows running on that computer. Host includes the desktop API, supervisor and runners. The agent row covers the CLI processes and their tools. A linked host also shows the Discord service when it has a recent sample. Memory can include shared pages.
- **System RAM** is the entire computer. **Desktop GPU** shows the busiest GPU engine and dedicated memory for the desktop client, host and agent processes. A dash means a reading is unavailable or warming up.

Home requests fresh readings about every 15 seconds while visible. F5 refreshes the view. The desktop host shares a five-minute Codex account cache across clients and reads Claude's existing status line snapshot. Neither starts a model turn. Missing or expired windows are omitted. Older hosts and the Discord-only endpoint don't provide Home. Use the [desktop host](session-api.md) for this screen.

### Using the desktop client

| Action | Control |
| --- | --- |
| Start a conversation | **New session** or Ctrl+N |
| View usage on the selected host | **Home** or Ctrl+1 |
| Send or insert a line break | Enter or Shift+Enter |
| Steer a running Codex or Claude turn | Enter or the send arrow |
| Open a linked file or show it in Explorer | Click the link or right-click for both actions |
| Add a screenshot or copied image files | Ctrl+V or Shift+Insert |
| Open a picture, zoom or close it | Click the thumbnail, click the picture, then Esc |
| Delete the previous word | Ctrl+Backspace |
| Find a session | Ctrl+K, type a name, press Enter |
| Rename or move a session | Click the chat title, press F2, or right-click the session |
| Create a folder | Folder-plus beside **Latest** in Folders view |
| Switch between manual and recent order | Choose **Folders** or **Latest** above the session list |
| Reorder folders, including Default | Drag a folder heading above or below another heading |
| Reorder or move a whole branch | Drag the lead to the insertion line or a folder heading |
| Move into a new folder | Drag the lead to **Drop in new folder**, then name it |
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

### Folders, Latest and unread messages

Click **+** on a folder row to open a new composer there, including in **Default**. The header shows the destination. Choose the agent, model and effort normally. Nightwire creates the chat and assigns it to the folder together on the first send. Clicking **+** alone never launches an agent. The regular **New session** button and **Ctrl+N** start in Default.

Folders group chats across clients on the same host. They do not change the agent's working directory or permissions. If someone removes the selected folder before you send, choose another **+** to keep writing with the same draft.

![New session in Experiments with a plus next to each folder](desktop-new-in-folder.png)

**Folders** keeps your custom order. Drag a heading to move a folder. The list temporarily collapses so you can drop it between other folders. **Latest** shows leads sorted by the newest activity anywhere in their branch. Expand a lead to open its subagents. Switching views preserves the current conversation, draft and folder order.

A **blue dot** marks a new reply in a lead session. Focus that chat and scroll to the latest message to clear the dot on every paired client. A folder keeps its dot until all its leads are read. Subagents have no read status. The number beside the lead counts all its subagents. Click it to expand the branch.

Background refreshes, searching history and tool calls alone do not mark chats read. Existing history starts read. Terminal changes appear on the next inventory refresh. Reading a transcript directly in a terminal or in Discord does not send a read receipt.

If Latest looks unsorted and no unread dots appear, check the host with `.\desktop.cmd Status`. A client-only update can display Latest while an old host still omits timestamps. Those sessions keep their original list order. Update the [desktop host](session-api.md) as well as the window.

<details>
<summary>Compare Folders and Latest with the same sample conversations</summary>

![Folders with blue dots for new lead replies and a branch button showing three subagents](desktop-folders.png)

![Latest with a three-subagent branch and blue dots only on leads with new replies](desktop-latest.png)

</details>

**Default** holds every session without a custom folder. Drag a lead above or below another session to place it there, including across folders. Its subagents follow it. Hold near the top or bottom edge of the list to scroll. Drop on a folder heading to move into it, even if it’s collapsed. The **Drop in new folder** target appears above the list during a drag. Cancel the naming dialog to leave the session in place.

Click a folder to collapse it. Use a custom folder’s **…** menu to rename or remove it. Removing a folder returns its sessions to **Default**. **Use original name** clears a nickname. Search also matches original names and folders. Each standalone host stores labels, order and folders for all its paired clients. The first local connection can import this PC’s existing layout into an empty host. Collapse choices stay in the window. Older hosts and the Discord-only endpoint still use this PC’s local library. Organizing a chat leaves the Discord thread, agent session, working directory and permissions intact.

Snap the window beside your work to give the conversation the full width. In a narrow window, Ctrl+B switches between the session list and the chat. On a wider screen, drag the divider to resize the sidebar.

You can start typing your next message as soon as you send. If delivery fails, Nightwire restores the original above anything you’ve typed since. Switching chats preserves unfinished drafts and their model and effort selections in memory. The sidebar marks chats with unsent text. Closing the window discards drafts after confirmation.

The client renders Markdown, tables, code and LaTeX locally. Use the message actions to quote a message or copy the source. Blue underlined file links on **This PC** open in the default app. Right-click for **Open**, **Open in Explorer** or **Copy path**. HTML links keep their query and section when opened in the browser. Scripts, executables and files without an associated app use the Windows app picker. Web links open in the browser. A file on another machine stays on that machine and clicking copies the target.

## Send and view images

Paste a screenshot with **Ctrl+V**, copy one or more pictures in Explorer and paste them, or drag image files into the open chat. Review the thumbnails above your draft. **×** removes one. Press **Enter** to send with or without a caption. The pictures stay with that draft if you change chats. A failed send restores them.

![Example with a chart in the conversation and three draft images](desktop-images.png)

Click a picture to open it. Click again to zoom, then scroll to inspect details. Press **Esc** to return to the chat. The client previews PNG, JPEG, WebP, GIF and BMP. It shows a still frame for animated files and converts clipboard pixels and BMP to PNG. A send fits just under 48 MiB of images before encoding. Split larger selections into separate messages.

On **This PC**, inline previews can come from the session archive or a linked local image. With the session’s working directory available, relative links such as `./renders/test.png` work too. Codex-generated images appear when the completed result is in the archive. An older screenshot can still display after a temporary upload disappears if the provider kept the pixels. For Discord history, the client can retrieve the original attachment from Discord while its link works. Ordinary web links stay click-to-open.

The current host accepts images directly. When an older standalone host is running on **This PC**, Nightwire sends local file paths so the agent can open them. A paired PC needs an image-capable host. Standalone sends keep one copy of each distinct original under `%LOCALAPPDATA%\Nightwire\mesh\pictures` on the owning PC for future viewing. These are ordinary image files. Removing them can break references in older chats.

The default **Black glass** theme pairs charcoal panels with muted blue-gray accents. Choose **Midnight blue** in settings for a deeper navy tint. Nightwire saves your choice in `%LOCALAPPDATA%\Nightwire\desktop-theme.txt`. If Reality Marble is installed, the client reads its glass finish and opacity. The color choice belongs to Nightwire.

### Read the activity timeline

Open **Transcript** in a linked Codex or Claude chat. Click a command or tool group to see individual actions, local times and reported outcomes. When available, each action shows its duration and a failed command’s exit code. **Requested** means the client has seen a call and has yet to match a result. The line above the editor shows reported progress. **Last tool** refers to a recorded action and can remain visible while the agent works on something else.

![Nightwire showing a folded group, three commands with timings, a context summary marker and an active turn](desktop-activity.png)

*Example data from the client’s rendering tests.*

**Older context was summarized** marks a provider compaction. Hover the marker for the full local date and time. Earlier messages remain available by scrolling. Activity rows use short descriptions and filenames. Raw shell arguments, tool output, private reasoning and summary contents stay out of these rows. Discord history and Koji retain their ordinary message view.

### Session context

The bar in the conversation header shows the last reported context usage as a percentage of the usable window. The vertical tick marks the compaction threshold. Hover for details or click the percentage to open **Session context**. Narrow windows keep the percentage and the same controls.

![Sample context details showing the total window, usable window and estimated compaction threshold](desktop-context.png)

The numbers in the screenshot come from a test conversation. With 144,640 tokens in use and 258,400 usable, the chat is 56% full. The provider's raw capacity is 272,000. In this example the estimated threshold is 244,800, so the chat has about 100,160 tokens before compaction. A provider can summarize earlier or later.

- **Codex** uses the latest token count from the session. A session total includes repeated context across requests. The model catalog and local overrides supply window and compaction settings when the session omits them. See [Codex model limits](https://github.com/openai/codex/blob/main/codex-rs/protocol/src/openai_models.rs).
- **Claude Code** counts input plus cache reads and writes. Its automatic compaction window may be smaller than the model's full capacity. See [Claude context fields](https://code.claude.com/docs/en/statusline#context-window-fields) and [auto-compaction settings](https://code.claude.com/docs/en/model-config#default-auto-compact-thresholds).
- **Koji** reports the latest bridge input when available. It trims older tool output by size. A checkpoint with only lifetime totals cannot supply a current percentage.

**≈** marks an estimate. A missing reading, a recent summary or an unknown window can leave the percentage unavailable until the agent reports usage. Checking the meter does not submit a prompt.

To start with empty conversation context, type `/clear` by itself or choose **Clear context** on the lead chat. Finish or stop active work and resolve any pending replies first. The next message starts a fresh provider session in the same chat, using the same folder, working directory, access and model settings. Scroll past **Context cleared** to read earlier messages while the original provider logs remain available. Old messages are not sent to the new session. Saved files, repository instructions, provider memory and account usage remain in place.

### Update the client while agents work

Open the gear and choose **Build and restart** to build and test the local checkout. Close settings to keep chatting during the build. If you or an agent already ran `.\build.cmd` and got **READY**, press **Ctrl+Shift+R** or choose **Restart to update**. **Restart client** reopens the current version when it’s already up to date.

Only the window changes. The selected machine and conversation, drafts, unsent model and effort choices and sidebar layout carry over. A send or stop already in flight finishes its receipt first. Finish any name edit before switching. If the build, verification or launch fails, the existing window stays available. The client never resends a prompt during restart.

An older paired host may have fewer activity details. On **This PC**, Nightwire can fill in details for a linked conversation after the host authorizes the transcript and the local messages match. For new host features on a remote machine, update its host separately. On a [desktop-owned host](session-api.md#one-supervisor-for-discord-and-the-session-api), **Update all** builds the local checkout if needed, updates the backend components and reopens the window if it changed. **Update component** lets you change just the API, gateway, scheduler or future runners. Existing agent turns stay on their current binaries.

### Legacy Discord service with an embedded API

Instead of starting `mesh serve`, run `mesh init` once and then `mesh enable` using the new executable. Activate the updated service with `/update source:local` in Discord. The marker takes effect on the next service start. Use `mesh disable` and restart the service to remove the listener. These commands do not install a service on a new machine.

## Connect a remote client

For an Android phone, use [QR pairing](android.md#first-installation). For a second Windows PC, use these steps.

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
- Pairing records use current-user [Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata). Manually paired clients share the host key. QR-paired phones use individual keys. The PC keeps their fingerprints in `phones.sealed`. **Settings → Pair phone → Revoke QR pairings** invalidates all QR-issued credentials. Rotating the host key revokes both types after the API restarts. A compromised Windows account can read local data. Standalone SQLite stores session names, desktop prompt and answer history, settings, state and request IDs under `%LOCALAPPDATA%\Nightwire\mesh` in plaintext. Agent CLIs keep their own history.
- `nightwire.exe forget Laptop` removes the local pairing only. To revoke access, take the endpoint offline, run `nightwire.exe mesh rotate`, restart the endpoint, and forget and re-pair trusted clients. To remove just the example Serve route, use `tailscale serve --https=8443 off`.
- Standalone supports one turn per session at a time. Use Discord for approvals and queue management on linked threads. Desktop session history begins with the last saved turn when upgrading from a latest-answer-only version. The optional Discord service endpoint needs an updated build for transcript paging and subagent trees.
- Switching computers selects a different host. It does not transfer files or provider sessions. Close the client any time. Keep the host running until its work finishes.
