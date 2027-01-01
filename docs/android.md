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

5. In the Windows client, select **This PC** and press **F1 → Pair phone**. Nightwire finds the private address automatically. Keep this screen private. Anyone with the code and network access can pair while the code is live.
6. In Nightwire on Android, tap **Scan QR code**. Allow camera access, point at the code on your PC and verify the address matches. Tap **Pair PC**. For a second machine, open **Settings → Machines → Pair another PC**.

Each code works once for up to two minutes. Closing the pairing panel cancels the code. Generating another replaces it. If a code expires, click **New code** and scan again. The scanner processes frames locally and stops when you leave it. The PC's permanent pairing key stays on the PC. The phone generates its own key, verifies access to the session list and saves the pairing in encrypted storage. Scanning the same PC again preserves the original name and drafts.

If **Pair phone** is missing, select **This PC** and restart the Windows client into the verified build with **Ctrl+Shift+R**. If the Session API is older, use **Settings → Update component → Session API**. If Nightwire cannot find the private address, check that exactly one private HTTPS route points to `http://127.0.0.1:8420` at its root, with no override for `/v1`. Keep Funnel off.

### Manual pairing

If the camera is unavailable or the PC is on an older release, tap **Enter address and key instead**. Use the **HTTPS origin** from Serve, such as `https://studio.example.ts.net:8443`. Check the hostname against your PC. Obtain the pairing key in a private interactive terminal.

~~~powershell
& .\native\target\nightwire-ready\nightwire.exe mesh key
~~~

Enter the key in the masked field. Nightwire verifies the connection before saving it. Treat a pairing as control of the machine, including its full-host permissions. Keep keys and codes out of chats, screenshots, QR services and URLs. Restrict tailnet access to your own devices. Never use a public proxy or Funnel for this endpoint.

Nightwire uses Android's TLS verification and refuses redirects. Pairings and unsent drafts are encrypted locally with a key in [Android Keystore](https://developer.android.com/privacy-and-security/keystore). Forgetting a PC removes its local pairing and drafts. On Windows, **Settings → Pair phone → Revoke QR pairings** invalidates all QR-issued phone credentials for future requests. If a lost device ever held the manual key, rotate the host key and re-pair your trusted clients as described in [Machines](machines.md#connect-a-remote-client).

## Opening recent conversations

Android keeps six previews in memory and up to sixteen encrypted previews per
paired PC in private, non-backed-up storage. A preview covers recent text from
the last 32 rows. Disk previews older than 24 hours are ignored and removed
when opened. Forgetting a PC removes its previews.

While the header says **Saved messages**, Nightwire is fetching the current
conversation. The live page supplies decisions, send controls and unread
receipts. Opening an uncached conversation still requires the host.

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

The first run downloads a pinned command-line toolchain into `.tools\nightwire-android` beside the checkout and caches test dependencies. Production uses framework Views, the Kotlin standard library and the QR decoder from [ZXing](https://github.com/zxing/zxing). AndroidX test libraries, Robolectric and Maven stay on the PC. The APK targets Android 16 with Android 9 as the minimum.

During framework tests, Robolectric can print `Invalid ID 0x00000000.` even when starting a bare Android Activity. Look for the JUnit `OK` line and the final `Verified` line. A publish also prints the published version. A failing test stops publication.

Keep using the same Windows account and signing PC. The signing identity is in `%LOCALAPPDATA%\Nightwire\android-signing`, outside the repo. Windows protects the signing password for the current account. Another PC's independently generated key cannot replace your installed APK. To distribute the same signed release from another PC, copy the published content-addressed APK and then its `current.json` to the second PC's `%LOCALAPPDATA%\Nightwire\mesh\android`. Never copy signing secrets to the feed.

## Using the app

- Open **Home** to check quota countdowns, pace and host resource usage. Open the session drawer to switch between **Folders** and **Latest**. On wide screens, the library stays beside the conversation.
- Tap the plus on a folder to start there. In **Folders**, long-press and drag a session or folder to reorder it. The row menu also offers rename and move actions. In **Latest**, select **Show in Folders** to change its place. Expand a lead to inspect subagents. Only leads have unread indicators. Viewing the latest messages clears the indicator across paired clients.
- Choose the model and effort just above the message box. New sessions also let you pick the agent there. If a landscape keyboard leaves very little space, tap the sliders button beside the paperclip.
- Use the message box at the bottom to send text or pictures, paste an image or share into a draft. Shared items wait for you to press Send. Hardware keyboards use Enter to send and Shift+Enter for a newline.
- Send a follow-up while a supported turn is working to steer that exact turn. A receipt confirms delivery, without claiming the model acted on it. If delivery is uncertain, check the conversation first. Retrying the unchanged draft reuses its original request ID.
- Tap the context meter for token and compaction details. Expand tool groups, search loaded history, quote messages or open raw Markdown. Use the conversation menu to switch a linked chat between provider and Discord history.
- To continue a saved Claude or Codex chat after its five-hour allowance returns, open **⋯ → Five-hour auto-resume**. Turn it off in the same menu to cancel a pending continuation. The PC handles the reset even when the phone app is closed.
- Tap the microphone to start and tap again to finish. On speech services that provide partial results, the draft updates as you speak. Review the draft and tap Send. When Android asks, allow Nightwire to use the microphone while using the app. Change this later under **Settings → Apps → Nightwire → Permissions → Microphone**. Keyboard voice typing has separate permissions. Nightwire sends microphone audio over the paired HTTPS connection to the selected PC's [Speech engine](https://github.com/jx3yang/speech). The PC processes it locally without a model API call. With an older host, a missing engine or a network failure, Nightwire switches to Android recognition for the rest of the dictation. It prefers on-device recognition. The default Android speech service may process audio online. Check the draft at a handoff because words still in flight may need repeating. Tap the mic again for a new dictation to retry the PC.
- Type `/` to filter commands. Use `/resend` to display the latest loaded agent reply again without a new model request. Use `/clear` to start fresh while preserving history.
- Tap a linked host file or local web app in a recent agent reply to open it over Tailscale. Both devices must be on the same account. See [remote links](session-api.md#remote-links) for limits. HTTPS links open in the phone browser. For math the app renders common formulas locally and keeps unsupported notation readable as source.
