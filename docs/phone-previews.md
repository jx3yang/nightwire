# Open Nightwire previews on your phone

Nightwire serves an HTML page and its local media from your Windows PC over Tailscale. The phone can request part of a video as you seek. The PC must stay awake and connected while you watch.

## Pair once

1. From the Nightwire checkout, build the Windows release if needed.

   ```powershell
   .\build.cmd
   ```

2. Run [setup-phone.cmd](../setup-phone.cmd) on the PC. It uses WinGet if Tailscale is missing. Approve the Windows installer prompt and sign in to Tailscale.
3. Install [Tailscale on your phone](https://tailscale.com/download), sign in with the same account and connect. Continue the launcher when prompted. Look for **Phone paired**.
4. If the running Nightwire worker predates phone previews, run `/update` in Discord and wait for the online notice. Pairing alone requires no restart.

### Choose between multiple phones or tablets

Nightwire pairs one Android or iOS device. If several match, use PowerShell from the checkout to list only your own mobile devices. Keep the output local.

```powershell
$status = & 'C:\Program Files\Tailscale\tailscale.exe' status --json | ConvertFrom-Json
$status.Peer.PSObject.Properties.Value |
    Where-Object { $_.UserID -eq $status.Self.UserID -and $_.OS -in 'android', 'iOS' } |
    Select-Object HostName, OS, Online, ID
```

Replace the placeholder with the chosen device's stable ID.

```powershell
$env:NIGHTWIRE_PHONE_ID = '<device ID>'
try { .\native\target\release\nightwire.exe phone }
finally { Remove-Item Env:\NIGHTWIRE_PHONE_ID }
```

## Check it from Discord

1. Run `/health` and tap **Open dashboard on phone**. Seeing the report confirms the phone can reach the worker.
2. In a thread whose last answer links an HTML studio, run `/resend`. This rebuilds the file controls without another agent turn.
3. Tap **Open on phone**, play a clip and drag the playback position forward. **Quick preview** opens on the PC. **Open original** launches the original file on the PC.

Links expire after an hour or when the worker exits, whichever comes first. Repeat `/health` or `/resend` for a fresh link.

## Prepare a studio

Keep the page and its assets together in a dedicated folder. For example, save this as `studio/index.html` and put the recording at `studio/media/demo.mp4`.

```html
<!doctype html>
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Demo recording</title>
<video controls playsinline preload="metadata" style="width:100%" src="media/demo.mp4"></video>
```

Ask the agent to include a Markdown link to `studio/index.html` in its reply. Use relative asset paths. Windows drive paths, `file://` URLs, parent directories and remote dependencies won't load in the sandbox. The preview supports local scripts, styles, fonts, images, audio and video. For a studio that needs filesystem access or persistent browser storage, use **Open original** on the PC.

## Open a running local app

Keep the server running on Windows. Ask the agent to include the URL in an update or final answer, for example `http://localhost:5173/review`. Tap **Open on phone · localhost:5173** and follow the private link. This works with explicit HTTP ports on `localhost` or `127.0.0.1`. The server can stay bound to loopback.

For a standalone HTML file containing `fetch("http://localhost:8000/api/videos")`, choose **Phone + API :8000** on the file card. The regular **Open on phone** link is still the static preview. Nightwire rewrites matching HTTP and WebSocket URLs in its copy of the HTML. It leaves the original file untouched. Supported local assets such as MP4 files load from the HTML directory. Other paths go to the selected server.

**Only enable this for trusted pages and servers.** The paired browser can send requests, including writes, to every route on that port for up to one hour. The port is fixed for that link. Avoid reusing it for another service while the link is live. Stop sharing by revoking pairing below. Opening the button does not start a backend.

For a full web app, use relative URLs such as `/api/videos` and serve the UI and API on the same origin. Nightwire forwards paths, queries, request bodies, ranges, and WebSocket upgrades. It does not rewrite bundled JavaScript or runtime-generated addresses. Additional backend ports need routing through the app's own development server. HTTPS-only features and cookie-based logins may fail. The preview uses HTTP inside Tailscale, requires a browser cookie, and strips cookies in both directions at the backend boundary.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Only **Quick preview** appears | Check that both devices are connected under the same account. Run the pairing launcher again, then request a fresh link. |
| The phone link times out | Wake the PC. Check Tailscale connectivity, then check whether Windows Firewall and the tailnet policy allow the phone to reach the TCP port in the new link. The port changes between links. |
| The dashboard works but a video is missing | Check the relative path and filename, then confirm the phone browser supports the video's codec. A successful dashboard test only verifies that dashboard connection. |
| An old link stopped working | Request a fresh link after a restart, update, pairing change or expiry. |
| Local server unavailable | Check the port on Windows and confirm the backend is still running. |
| HTML opens but API requests fail | Choose the API button for the correct port. If the URL lives in a separate script, serve the app through a local server and use relative requests. |

## Access and revocation

Each mobile link uses a random token and a listener bound to the PC's Tailscale IPv4 address. Nightwire checks the phone's source address and the saved pairing. The URL uses HTTP inside the Tailscale connection. Keep links private. Pairing only controls Nightwire previews and leaves other tailnet services and policies unchanged.

**The studio directory is the sharing boundary.** Supported assets beneath it can be requested even if the HTML never mentions them. Keep unrelated files elsewhere. A dashboard link serves only the dashboard HTML, which includes up to 24 hours of metrics.

To disable phone previews, run this from the checkout.

```powershell
.\native\target\release\nightwire.exe phone-off
```

This removes the pairing and rejects new phone requests. A stream already in progress may finish. Desktop previews continue to work.
