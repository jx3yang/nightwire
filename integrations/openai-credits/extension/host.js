const url = "https://platform.openai.com/settings/organization/billing/credit-grants";
chrome.action.onClicked.addListener(() => chrome.tabs.create({url}));
chrome.runtime.onMessage.addListener((message, sender) => {
  if (sender.url !== url || sender.frameId !== 0 || sender.id !== chrome.runtime.id) return;
  const cents = message?.cents;
  const badge = text => chrome.action.setBadgeText({text});
  if (!Number.isInteger(cents) || cents < 0 || cents > 100000000) {
    badge("?");
    return;
  }
  chrome.runtime.sendNativeMessage("io.github.jx3yang.nightwire.credits", {cents})
    .then(result => badge(result?.ok === true ? "OK" : "!"))
    .catch(() => badge("!"));
});
