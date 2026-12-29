"use strict";

const driftBrowser = globalThis.browser ?? globalThis.chrome;
const driftHost = "io.github.hassanraza_ai.drift";

function sendToDrift(message) {
  return driftBrowser.runtime.sendNativeMessage(driftHost, message);
}

function directUrl(raw) {
  if (typeof raw !== "string" || raw.length > 8192 || /[\r\n]/.test(raw)) return null;
  try {
    const url = new URL(raw);
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return null;
    url.hash = "";
    return url.href;
  } catch {
    return null;
  }
}

function captureAllowed(item, url, settings) {
  const tokens = (value) => String(value ?? "").toLowerCase().split(/[,\s]+/).filter(Boolean);
  const parsed = new URL(url);
  const host = parsed.hostname.toLowerCase().replace(/\.$/, "");
  if (tokens(settings.excludedSites).some(site => {
    const domain = site.replace(/^\*?\./, "").replace(/\.$/, "");
    return host === domain || host.endsWith("." + domain);
  })) return false;
  const path = parsed.pathname.toLowerCase();
  if (tokens(settings.excludedTypes).some(ext => path.endsWith("." + ext.replace(/^\./, "")))) {
    return false;
  }
  const min = Number(settings.minKiB ?? 0);
  return !min || (Number.isSafeInteger(item.totalBytes) && item.totalBytes >= min * 1024);
}

async function queueLinks(urls, later) {
  const safe = [...new Set(urls.map(directUrl).filter(Boolean))];
  if (!safe.length || safe.length > 500) throw Error("Select 1–500 direct links.");
  const message = { action: "batch", urls: safe, later };
  if (new TextEncoder().encode(JSON.stringify(message)).length > 1024 * 1024) {
    throw Error("This selection is too large. Send fewer links.");
  }
  const reply = await sendToDrift(message);
  if (!reply?.ok) throw Error(reply?.error || "Update the Drift desktop app to send links.");
  return safe.length;
}
