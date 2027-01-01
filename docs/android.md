# Nightwire on Android

The phone is a native Kotlin client for the Session API on your Windows PC. Closing the app leaves the PC's agent runners alone. A second PC can be added under **Settings → Machines**. Switching computers selects a different library and workspace.

<p align="center">
  <img src="android/library.png" alt="Folders with lead agents, subagents and unread dots" width="29%">
  <img src="android/chat.png" alt="A running session with tool history, a table, a formula and a live follow-up composer" width="34%">
  <img src="android/home.png" alt="Usage countdowns and PC memory on Home" width="32%">
</p>

*Android framework renders of the session drawer, conversation and Home views. The conversations and measurements are examples.*

## First installation

1. Update the Windows host from the checkout using **Settings → Update all** on **This PC**. A Discord owner can update the backend with `/update source:local`. Leave the desktop supervisor running.
2. In a private PowerShell on the PC that will sign updates, build the first release.

~~~powershell
.\android.cmd Publish
~~~

3. Copy `android\build\Nightwire.apk` to your own phone, for example over USB or private file transfer. Open it and confirm installation. Android may ask you to allow that particular app to install an APK. The first copy establishes the signing identity. Use a trusted copy from your own build.
4. Connect the phone and PC to the same tailnet. On the PC inspect `tailscale serve status`. Use the HTTPS endpoint that serves `127.0.0.1:8420`. If none exists and 8443 is free, publish that endpoint with private [Tailscale Serve](https://tailscale.com/docs/reference/tailscale-cli/serve).

~~~powershell
tailscale serve status
tailscale serve --bg --https=8443 http://127.0.0.1:8420
~~~

5. In Nightwire on the phone, enter a PC name and the **HTTPS origin** printed by Serve, such as `https://studio.example.ts.net:8443`. Check the hostname against your own PC. Obtain the pairing key locally in a private interactive terminal.

~~~powershell
& .\native\target\nightwire-ready\nightwire.exe mesh key
~~~

6. Enter the key in the masked field. Nightwire verifies the connection before saving it. Treat the key as control of the machine, including its full-host permissions. Keep it out of chats, screenshots, QR services and URLs. Restrict tailnet access to your own devices. Never use a public proxy or Funnel for this endpoint.

Nightwire uses Android's TLS verification and refuses redirects. Pairings and unsent drafts are encrypted locally with a key in [Android Keystore](https://developer.android.com/privacy-and-security/keystore). Forgetting a PC removes its local pairing and drafts. To revoke access from a lost device, rotate the host key and re-pair your trusted clients as described in [Machines](machines.md#connect-a-remote-client).

## Develop from your phone

Open **Settings → Build and install** on the signing PC's connection. The button appears after the first local publish on a supported, supervised full-access host. You can continue chatting while a separate Windows process tests, shrinks and signs the current checkout, including uncommitted Android changes. The request never restarts the Session API or interrupts other sessions. Return to the app for installation. A failed or superseded job leaves the existing client in place.

If you close the app during a build, reopen it on the same PC's connection. Nightwire checks the saved request and offers the completed release for installation. It waits for your draft to finish saving before handing the update to Android.

If you built the release separately, tap the update banner or choose **Check for updates**. While open, the app checks for a newer release about once a minute. The phone verifies the size, SHA-256, package, increasing version and signing certificate before handing the APK to Android. [Android's installer](https://developer.android.com/reference/android/content/pm/PackageInstaller.SessionParams#setRequireUserAction(int)) can require a permission switch or an installation confirmation. The app does not run a permanent background service or require a push account.

On Windows, use these commands from the checkout.

| Command | Result |
| --- | --- |
| `.\android.cmd Test` | Compile Kotlin and run the JVM and Android framework tests |
| `.\android.cmd` | Run tests, sign and verify a local APK in `android\build` |
| `.\android.cmd Publish -Notes "Updated session list"` | Run the full build and publish to this PC's private update feed |

The first run downloads a pinned command-line toolchain into `.tools\nightwire-android` beside the checkout and caches test dependencies. Production uses framework Views and the Kotlin standard library. AndroidX test libraries, Robolectric and Maven stay on the PC. The APK targets Android 16 with Android 9 as the minimum.

During framework tests, Robolectric can print `Invalid ID 0x00000000.` even when starting a bare Android Activity. Look for the JUnit `OK` line and the final `Verified` line. A publish also prints the published version. A failing test stops publication.

Keep using the same Windows account and signing PC. The signing identity is in `%LOCALAPPDATA%\Nightwire\android-signing`, outside the repo. Windows protects the signing password for the current account. Another PC's independently generated key cannot replace your installed APK. To distribute the same signed release from another PC, copy the published content-addressed APK and then its `current.json` to the second PC's `%LOCALAPPDATA%\Nightwire\mesh\android`. Never copy signing secrets to the feed.

## Using the app

- Open **Home** to check quota countdowns, pace and host resource usage. Open the session drawer to switch between **Folders** and **Latest**. On wide screens, the library stays beside the conversation.
- Tap the plus on a folder to start there. In **Folders**, long-press and drag a session or folder to reorder it. The row menu also offers rename and move actions. In **Latest**, select **Show in Folders** to change its place. Expand a lead to inspect subagents. Only leads have unread indicators. Viewing the latest messages clears the indicator across paired clients.
- Select an agent, model and effort from the composer. Send text or pictures, paste an image or share into a draft. Shared items always wait for you to press Send. Hardware keyboards use Enter to send and Shift+Enter for a newline.
- Send a follow-up while a supported turn is working to steer that exact turn. A receipt confirms delivery, without claiming the model acted on it. If delivery is uncertain, check the conversation first. Retrying the unchanged draft reuses its original request ID.
- Tap the context meter for token and compaction details. Expand tool groups, search loaded history, quote messages or open raw Markdown. Use the conversation menu to switch a linked chat between provider and Discord history.
- To continue a saved Claude or Codex chat after its five-hour allowance returns, open **⋯ → Five-hour auto-resume**. Turn it off in the same menu to cancel a pending continuation. The PC handles the reset even when the phone app is closed.
- A Windows path belongs to the remote PC. Tapping it copies the path. Clickable HTTPS links, including private preview links reachable over your tailnet, open in the phone browser. For math the app renders common formulas locally and keeps unsupported notation readable as source.
