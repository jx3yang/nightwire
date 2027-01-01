// Restrict parsing to an unambiguous, labeled USD balance. Never infer a
// balance from budget, spend, usage percentages or the size of a grant.
function remainingCents(text) {
  const label = /^(?:total )?(?:credit balance|remaining (?:balance|credits?|credit grants?)|credits? remaining|available credits?|credits? available|amount remaining|remaining)\s*:?\s*$/i;
  const dollars = /^\$\s*((?:\d{1,3}(?:,\d{3})+|\d+))(?:\.(\d{1,2}))?(?:\s*USD)?$/i;
  const lines = text.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
  const candidates = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const at = line.indexOf("$");
    let value;
    if (label.test(line)) value = lines[i + 1];
    else if (at > 0 && label.test(line.slice(0, at))) value = line.slice(at);
    else if (/^\$.*\s+(?:remaining|available)$/i.test(line)) value = line.replace(/\s+(remaining|available)$/i, "");
    else continue;
    if (!value || !dollars.test(value)) return null;
    const [, whole, frac = ""] = dollars.exec(value);
    candidates.push(Number(whole.replaceAll(",", "")) * 100 + Number(frac.padEnd(2, "0")));
  }
  return candidates.length === 1 && candidates[0] <= 100000000 ? candidates[0] : null;
}
