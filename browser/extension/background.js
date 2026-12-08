"use strict";

if (typeof importScripts === "function") {
  importScripts("common.js");
}

function downloadUrl(item) {
  if (!item || item.incognito || item.state !== "in_progress" || item.danger !== "safe") {
    return null;
  }
  if (/^(text\/html|application\/xhtml\+xml)(;|$)/i.test(item.mime ?? "")) {
    return null;
  }
  try {
    const url = new URL(item.finalUrl || item.url);
    if (["http:", "https:"].includes(url.protocol) && !url.username && !url.password) {
      return url.href;
    }
  } catch {
    // The browser keeps downloads that have no direct URL.
  }
  return null;
}

async function capture(item) {
  const url = downloadUrl(item);
  if (!url || item.paused) {
    return;
  }
  const { enabled = true } = await driftBrowser.storage.local.get("enabled");
  if (!enabled) {
    return;
  }

  let paused = false;
  let queued = false;
  try {
    const size = Number.isSafeInteger(item.totalBytes) && item.totalBytes > 0 ? item.totalBytes : null;
    const check = await sendToDrift({ action: "check", url, size });
    if (check?.ok !== true) {
      return;
    }

    const [current] = await driftBrowser.downloads.search({ id: item.id });
    if (downloadUrl(current) !== url || current.paused) {
      return;
    }
    await driftBrowser.downloads.pause(item.id);
    paused = true;

    const [held] = await driftBrowser.downloads.search({ id: item.id });
    if (downloadUrl(held) !== url || !held.paused) {
      return;
    }
    const result = await sendToDrift({ action: "capture", url });
    queued = result?.ok === true;
    if (queued) {
      await driftBrowser.downloads.cancel(item.id);
    }
  } finally {
    if (paused && !queued) {
      await driftBrowser.downloads.resume(item.id).catch(() => {});
    }
  }
}

driftBrowser.downloads.onCreated.addListener((item) => capture(item).catch(() => {}));
