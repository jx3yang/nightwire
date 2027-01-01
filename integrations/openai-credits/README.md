# OpenAI API credits

Optional Windows integration for Chrome and Edge. The **OpenAI API credits** reading comes from the English [credit grants](https://platform.openai.com/settings/organization/billing/credit-grants) page of the organization selected in that tab. It is separate from ChatGPT or Codex limits. No OpenAI key is required.

1. From the Nightwire checkout, run `build.cmd` and wait for READY. Run `.\integrations\openai-credits\setup.ps1 -Browser Edge` or choose `Chrome`. This registers the certified Nightwire executable as a [native messaging host](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging) for the current Windows user and selected browser.
2. Visit `edge://extensions` or `chrome://extensions`, enable developer mode and select **Load unpacked**. Choose the `extension` directory printed by the script.
3. Sign in on the OpenAI platform. Click the extension icon to open the credit grants page for your intended organization. Keep one copy open in a background tab. The tab refreshes about once an hour while hidden. Browser suspension, a closed tab or signing out can delay updates. Refresh manually to sample immediately.

The badge **OK** indicates that Nightwire saved a reading. **?** means the page did not present a single recognizable, labeled USD balance. **!** means the native host is missing or failed. The parser ignores budgets, unlabeled ratios and ambiguous amounts. Home marks readings older than two hours stale and drops them after 24 hours. A browser reading takes priority over manual credits in automated Discord usage reports. It does not predict the renewal date.

Only integer cents and the host timestamp are saved to `%LOCALAPPDATA%\Nightwire\mesh\openai-credits.json`. That summary is available to paired clients and, if enabled, Discord usage reports. The extension does not request cookie, browsing history or account credential access. OpenAI receives page loads from your browser as usual.

To disconnect, remove the extension and run the setup command again with `-Remove`. Delete the snapshot to clear the last value immediately. If the checkout moves, rerun setup. Run `node integrations/openai-credits/check.cjs` for the offline extension checks.
