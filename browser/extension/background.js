"use strict";

if (typeof importScripts === "function") {
  importScripts("common.js");
}

function downloadUrl(item) {
  if (!item || item.incognito !== false || item.state !== "in_progress" || item.danger !== "safe") {
    return null;
  }
  if (/^(text\/html|application\/xhtml\+xml)(;|$)/i.test(item.mime ?? "")) {
    return null;
  }
  return directUrl(item.finalUrl || item.url);
}

// Persist only the final decision. A retry must never reserve another job or
// cancel a second browser download. Older hosts may supply opaque IDs.
const finalPrefix = "driftFinal.";
const validId = /^[0-9a-f]{32}$/i;
async function acknowledge(id, start) {
  const reply = await sendToDrift({ action: "finish", id, start });
  if (!reply?.ok) return false;
  await driftBrowser.storage.local.remove(finalPrefix + id).catch(() => {});
  return true;
}

async function finishReservation(id, start) {
  if (!validId.test(id)) return sendToDrift({ action: "finish", id, start });
  await driftBrowser.storage.local.set({
    [finalPrefix + id]: { start, time: Date.now() },
  }).catch(() => {});
  if (!await acknowledge(id, start).catch(() => false)) {
    await acknowledge(id, start).catch(() => {});
  }
}

let lastReplay = 0;
async function replayDecisions() {
  const now = Date.now();
  if (now - lastReplay < 60000) return;
  lastReplay = now;
  const entries = await driftBrowser.storage.local.get(null);
  let attempts = 0;
  for (const [key, decision] of Object.entries(entries)) {
    if (!key.startsWith(finalPrefix)) continue;
    const id = key.slice(finalPrefix.length);
    if (!validId.test(id) || typeof decision?.start !== "boolean" ||
        !Number.isSafeInteger(decision.time) || decision.time > now ||
        now - decision.time > 86400000) {
      await driftBrowser.storage.local.remove(key);
    } else if (attempts++ < 20) {
      await acknowledge(id, decision.start).catch(() => {});
    }
  }
}

driftBrowser.runtime.onStartup.addListener(() => replayDecisions().catch(() => {}));

// Keep the URL in the worker. Closing the tab or losing the worker cannot
// authorize a takeover. Don't open a storm of tabs for a batch of files.
let pendingConfirmation;
function askBeforeCapture(url) {
  if (pendingConfirmation) return false;
  const page = driftBrowser.runtime.getURL("confirm.html?request=" + crypto.randomUUID());
  const target = new URL(url);
  return new Promise(resolve => {
    const request = {
      page, label: target.origin + target.pathname, expires: Date.now() + 20000,
      finish(approved) {
        if (pendingConfirmation !== request) return;
        clearTimeout(timer);
        pendingConfirmation = undefined;
        resolve(approved && Date.now() < request.expires);
      },
    };
    const timer = setTimeout(() => request.finish(false), 20000);
    pendingConfirmation = request;
    driftBrowser.tabs.create({url:page}).catch(() => request.finish(false));
  });
}

async function captureMode(item, url) {
  const settings = await driftBrowser.storage.local.get([
    "enabled", "askBeforeCapture", "includedSites", "includedTypes", "excludedSites", "excludedTypes", "minKiB",
  ]);
  if (settings.enabled === false || !captureAllowed(item, url, settings)) return "skip";
  return settings.askBeforeCapture === true ? "ask" : "auto";
}

async function capture(item) {
  const url = downloadUrl(item);
  if (!url || item.paused) {
    return;
  }
  const mode = await captureMode(item, url);
  if (mode === "skip") return;
  const protocol = await requireActions("check", "reserve", "finish");
  if (protocol.automatic_capture !== undefined && protocol.automatic_capture !== true) return;
  if (mode === "ask") {
    if (!await askBeforeCapture(url)) return;
    const [updated] = await driftBrowser.downloads.search({ id: item.id });
    if (downloadUrl(updated) !== url || updated.paused ||
        await captureMode(updated, url) === "skip") return;
    item = updated;
  }

  replayDecisions().catch(() => {});
  const size = Number.isSafeInteger(item.totalBytes) && item.totalBytes > 0 ? item.totalBytes : null;
  const check = await sendToDrift({ action: "check", url, size });
  if (check?.ok !== true) {
    return;
  }
  const [current] = await driftBrowser.downloads.search({ id: item.id });
  if (downloadUrl(current) !== url || current.paused) {
    return;
  }
  const request = { action: "reserve", url };
  if (protocol.caps.includes("reserve_mime") && typeof current.mime === "string") {
    const type = current.mime.split(";", 1)[0].trim().toLowerCase();
    const token = /^[a-z0-9][a-z0-9!#$&^_.+-]{0,126}$/;
    const parts = type.split("/");
    if (parts.length === 2 && parts.every(part => token.test(part))) request.mime = type;
  }
  const reservation = await sendToDrift(request);
  if (reservation?.ok !== true || typeof reservation.id !== "string") {
    return;
  }
  let start = false;
  try {
    const [latest] = await driftBrowser.downloads.search({ id: item.id });
    if (downloadUrl(latest) !== url || latest.paused) return;
    if (protocol.automatic_capture === true) {
      const fresh = await requireActions("check", "reserve", "finish");
      if (fresh.automatic_capture !== true) return;
    }
    const decision = await captureMode(latest, url);
    if (decision === "auto" || (decision === "ask" && mode === "ask")) {
      await driftBrowser.downloads.cancel(item.id);
      // A resolved cancellation can also mean the browser finished first.
      // If history disappeared after cancellation, retain the reserved copy.
      const [after] = await driftBrowser.downloads.search({ id: item.id }).catch(() => []);
      start = after?.state !== "complete";
    }
  } finally {
    await finishReservation(reservation.id, start);
  }
}

driftBrowser.downloads.onCreated.addListener((item) => capture(item).catch(() => {}));

// A review can outlive the toolbar popup. Match it to a single menu click
// without putting the source address or any links into storage or history.
const pendingReviews = new Map();
async function openLinkReview(info, tab) {
  const url = directUrl(tab.url);
  if (!url || url !== directUrl(info.pageUrl) || !Number.isInteger(tab.id)) return;
  const page = driftBrowser.runtime.getURL("popup.html?links=" + crypto.randomUUID());
  if (pendingReviews.size >= 8) pendingReviews.delete(pendingReviews.keys().next().value);
  pendingReviews.set(page, {id:tab.id, url, incognito:false, expires:Date.now() + 15000});
  const expiry = setTimeout(() => pendingReviews.delete(page), 15000);
  try {
    await driftBrowser.tabs.create({url:page, windowId:tab.windowId});
  } catch (error) {
    clearTimeout(expiry);
    pendingReviews.delete(page);
    throw error;
  }
}

driftBrowser.runtime.onMessage.addListener((message, sender, respond) => {
  if (message?.type === "drift-confirm-preview" || message?.type === "drift-confirm-choice") {
    const request = pendingConfirmation;
    if (!request || sender.url !== request.page || sender.id !== driftBrowser.runtime.id ||
        sender.tab?.incognito !== false || sender.frameId !== 0 || Date.now() >= request.expires ||
        !Number.isInteger(sender.tab.id)) return false;
    if (message.type === "drift-confirm-preview") {
      if (request.tabId !== undefined) return false;
      request.tabId = sender.tab.id;
      respond({ label:request.label, expires:request.expires });
    } else if (sender.tab.id === request.tabId && typeof message.approved === "boolean") {
      request.finish(message.approved);
      respond({ ok:true });
    }
    return false;
  }
  if (message?.type === "drift-link-review") {
    const tab = pendingReviews.get(sender.url);
    if (!tab || sender.frameId !== 0 || sender.tab?.incognito !== false ||
        sender.id !== driftBrowser.runtime.id || Date.now() > tab.expires) return false;
    pendingReviews.delete(sender.url);
    respond(tab);
    return false;
  }
  if (message?.type !== "drift-youtube" || typeof message.url !== "string" ||
      sender.frameId !== 0 || sender.tab?.incognito !== false ||
      !/^https:\/\/(?:www|m)\.youtube\.com\//.test(sender.url ?? "") ||
      !/^https:\/\/www\.youtube\.com\/watch\?v=[\w-]{11}$/.test(message.url)) {
    return false;
  }
  requireActions("video").then(() => sendToDrift({ action: "video", url: message.url })).then(
    (reply) => respond(reply),
    () => respond({ ok: false, error: "Could not reach Drift. Check the desktop app and native host installation." }),
  );
  return true;
});

// Firefox resolves removeAll as a Promise. Use the callback form on
// Chromium so installation also works on the oldest supported versions.
const manualActions = [
  { id: "drift-send", title: "Download link with Drift", contexts: ["link"], field: "linkUrl" },
  { id: "drift-media", title: "Download media with Drift", contexts: ["image", "video", "audio"], field: "srcUrl" },
  { id: "drift-links", title: "Download all links with Drift…", contexts: ["page", "link"] },
  { id: "drift-page", title: "Download page with Drift", contexts: ["page"], field: "pageUrl" },
];
function installMenus() {
  for (const {id, title, contexts} of manualActions) {
    driftBrowser.contextMenus.create({
      id, title, contexts, documentUrlPatterns: ["http://*/*", "https://*/*"],
    });
  }
}
driftBrowser.runtime.onInstalled?.addListener(() => {
  if (globalThis.browser) return driftBrowser.contextMenus.removeAll().then(installMenus);
  driftBrowser.contextMenus.removeAll(installMenus);
});

driftBrowser.contextMenus?.onClicked.addListener(async (info, tab) => {
  if (!tab || tab.incognito !== false) return;
  const action = manualActions.find(row => row.id === info.menuItemId);
  if (!action) return;
  let text = "!";
  try {
    // A linked image has both linkUrl and srcUrl. Never silently substitute
    // the enclosing link or page when the selected target is unsupported.
    if (action.id === "drift-links") {
      await openLinkReview(info, tab);
      return;
    }
    await queueLinks([info[action.field]], false);
    text = "✓";
  } catch { /* The badge reports that the handoff was declined. */ }
  await driftBrowser.action.setBadgeText({text, tabId: tab.id}).catch(() => {});
});
