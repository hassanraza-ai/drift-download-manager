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
  return directUrl(item.finalUrl || item.url);
}

async function capture(item) {
  const url = downloadUrl(item);
  if (!url || item.paused) {
    return;
  }
  const settings = await driftBrowser.storage.local.get(["enabled", "excludedSites", "excludedTypes", "minKiB"]);
  if (settings.enabled === false || !captureAllowed(item, url, settings)) {
    return;
  }

  const size = Number.isSafeInteger(item.totalBytes) && item.totalBytes > 0 ? item.totalBytes : null;
  const check = await sendToDrift({ action: "check", url, size });
  if (check?.ok !== true) {
    return;
  }
  const [current] = await driftBrowser.downloads.search({ id: item.id });
  if (downloadUrl(current) !== url || current.paused) {
    return;
  }
  const reservation = await sendToDrift({ action: "reserve", url });
  if (reservation?.ok !== true || typeof reservation.id !== "string") {
    return;
  }
  let start = false;
  try {
    const [latest] = await driftBrowser.downloads.search({ id: item.id });
    if (downloadUrl(latest) === url && !latest.paused) {
      await driftBrowser.downloads.cancel(item.id);
      start = true;
    }
  } finally {
    await sendToDrift({ action: "finish", id: reservation.id, start });
  }
}

driftBrowser.downloads.onCreated.addListener((item) => capture(item).catch(() => {}));

driftBrowser.runtime.onMessage.addListener((message, sender, respond) => {
  if (message?.type !== "drift-youtube" || typeof message.url !== "string" ||
      sender.frameId !== 0 || sender.tab?.incognito ||
      !/^https:\/\/(?:www|m)\.youtube\.com\//.test(sender.url ?? "") ||
      !/^https:\/\/www\.youtube\.com\/watch\?v=[\w-]{11}$/.test(message.url)) {
    return false;
  }
  sendToDrift({ action: "video", url: message.url }).then(
    (reply) => respond(reply),
    () => respond({ ok: false, error: "Could not reach Drift. Install the current Linux package." }),
  );
  return true;
});

driftBrowser.runtime.onInstalled?.addListener(() => {
  driftBrowser.contextMenus.removeAll(() => {
    driftBrowser.contextMenus.create({
      id: "drift-send", title: "Download with Drift",
      contexts: ["link", "image", "video", "audio", "page"],
      documentUrlPatterns: ["http://*/*", "https://*/*"],
    });
  });
});

driftBrowser.contextMenus?.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId !== "drift-send" || !tab || tab.incognito) return;
  const raw = info.linkUrl || info.srcUrl || info.pageUrl;
  try {
    await queueLinks([raw], false);
    await driftBrowser.action.setBadgeText({ text: "✓", tabId: tab.id });
  } catch {
    await driftBrowser.action.setBadgeText({ text: "!", tabId: tab.id });
  }
});
