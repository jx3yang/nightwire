(() => {
  const url = "https://platform.openai.com/settings/organization/billing/credit-grants";
  if (location.href !== url) return;
  // Give the signed-in page time to load. Never refresh an active page.
  const started = Date.now();
  let last = null;
  const sample = () => {
    if (location.href !== url) return;
    const cents = remainingCents((document.querySelector("main") || document.body).innerText);
    if (cents !== null && cents === last) {
      chrome.runtime.sendMessage({cents}).catch(() => {});
      return;
    }
    last = cents;
    if (Date.now() - started < 60000) setTimeout(sample, 2000);
    else chrome.runtime.sendMessage({cents: null}).catch(() => {});
  };
  setTimeout(sample, 2500);
  const refresh = () => {
    if (location.href !== url) return;
    if (document.hidden) location.reload();
    else document.addEventListener("visibilitychange", refresh, {once: true});
  };
  setTimeout(refresh, 3600000);
})();
