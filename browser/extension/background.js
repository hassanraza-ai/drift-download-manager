"use strict";

if (typeof importScripts === "function") {
  importScripts("common.js", "capture-rules.js");
}

function downloadUrl(item) {
  if (!item || item.incognito || item.state !== "in_progress" || item.danger !== "safe") {
    return null;
  }
  if (/^(text\/html|application\/xhtml\+xml)(;|$)/i.test(item.mime ?? "")) {
    return null;
  }
  return directLink(item.finalUrl || item.url);
}

function directLink(address) {
  try {
    const url = new URL(address);
    if (["http:", "https:"].includes(url.protocol) && !url.username && !url.password) {
      url.hash = "";
      return url.href;
    }
  } catch {
    // The browser keeps downloads that have no direct URL.
  }
  return null;
}

const downloadLinkMenu = "drift-download-link";
const reviewLinksMenu = "drift-review-links";
const reviewMediaMenu = "drift-review-media";
const actionTitle = "Drift Download Capture";

driftBrowser.runtime.onInstalled.addListener(() => {
  driftBrowser.contextMenus.removeAll().then(() => {
    const documentUrlPatterns = ["http://*/*", "https://*/*"];
    const ignoreLastError = () => { void driftBrowser.runtime.lastError; };
    driftBrowser.contextMenus.create({
      id: downloadLinkMenu,
      title: "Download link with Drift",
      contexts: ["link"],
      documentUrlPatterns,
      targetUrlPatterns: documentUrlPatterns,
    }, ignoreLastError);
    driftBrowser.contextMenus.create({
      id: reviewLinksMenu,
      title: "Review page links with Drift…",
      contexts: ["page", "link", "selection"],
      documentUrlPatterns,
    }, ignoreLastError);
    driftBrowser.contextMenus.create({
      id: reviewMediaMenu,
      title: "Review video and audio with Drift…",
      contexts: ["page", "video", "audio"],
      documentUrlPatterns,
    }, ignoreLastError);
  }).catch(() => {});
});

async function sendSelectedLink(info, tab) {
  const url = directLink(info.linkUrl);
  if (!url || url.length > 8192) return;
  const tabId = tab.id;
  const reply = await sendToDrift({ action: "batch", urls: [url] }).catch(() => null);
  const accepted = reply?.ok === true;
  await driftBrowser.action.setBadgeText({ tabId, text: accepted ? "" : "!" });
  await driftBrowser.action.setTitle({
    tabId,
    title: accepted ? actionTitle : "Could not add this link. Check Drift’s connection in the popup.",
  });
}

async function handleMenu(info, tab) {
  if (tab?.incognito || !Number.isSafeInteger(tab?.id) || tab.id < 0) return;
  switch (info.menuItemId) {
    case downloadLinkMenu:
      return sendSelectedLink(info, tab);
    case reviewLinksMenu:
    case reviewMediaMenu: {
      if (!directLink(info.pageUrl)) return;
      const mode = info.menuItemId === reviewMediaMenu ? "media" : "links";
      const url = driftBrowser.runtime.getURL(`popup.html?source=${tab.id}&review=${mode}`);
      await driftBrowser.tabs.create({ url, windowId: tab.windowId, openerTabId: tab.id });
    }
  }
}

driftBrowser.contextMenus.onClicked.addListener((info, tab) => handleMenu(info, tab).catch(() => {}));

async function currentRules() {
  const { enabled = true, captureFilters = {} } = await driftBrowser.storage.local.get(["enabled", "captureFilters"]);
  return enabled ? parseCaptureRules(captureFilters) : null;
}

function eligibleUrl(item, rules) {
  const url = downloadUrl(item);
  return url && url.length <= 8192 && !item.paused && matchesCaptureRules(rules, url, item) ? url : null;
}

const activeHandoffs = new Set();

async function handoff(item, rules) {
  const url = eligibleUrl(item, rules);
  if (!url || activeHandoffs.has(item.id)) return false;
  activeHandoffs.add(item.id);
  try {
    return await transfer(item, url, rules);
  } finally {
    activeHandoffs.delete(item.id);
  }
}

async function transfer(item, url, rules) {
  const size = Number.isSafeInteger(item.totalBytes) && item.totalBytes > 0 ? item.totalBytes : null;
  const check = await sendToDrift({ action: "check", url, size });
  if (check?.ok !== true) return false;
  const [current] = await driftBrowser.downloads.search({ id: item.id });
  if (eligibleUrl(current, rules) !== url) return false;
  const reservation = await sendToDrift({ action: "reserve", url });
  if (reservation?.ok !== true || typeof reservation.id !== "string") return false;
  let start = false;
  let finished;
  try {
    const [latest] = await driftBrowser.downloads.search({ id: item.id });
    if (eligibleUrl(latest, rules) === url) {
      await driftBrowser.downloads.cancel(item.id);
      start = true;
    }
  } finally {
    const request = { action: "finish", id: reservation.id, start };
    finished = await sendToDrift(request).catch(() => sendToDrift(request));
  }
  if (start && finished?.ok !== true) throw new Error("Drift saved the entry. Open the desktop app to resume it.");
  return start;
}

async function capture(item) {
  if (!downloadUrl(item) || item.paused) return;
  const rules = await currentRules();
  if (!rules || rules.mode === "manual" || !eligibleUrl(item, rules)) return;
  if (rules.mode === "ask") {
    await driftBrowser.action.setBadgeText({ text: "?" });
  } else {
    await handoff(item, rules);
  }
}

async function captureOffers() {
  const rules = await currentRules();
  const offers = [];
  if (rules?.mode === "ask") {
    const items = await driftBrowser.downloads.search({ state: "in_progress", limit: 40, orderBy: ["-startTime"] });
    for (const item of items) {
      const address = eligibleUrl(item, rules);
      if (!address) continue;
      const url = new URL(address);
      const name = item.filename?.split(/[\\/]/).pop() || url.pathname.split("/").pop() || "Download";
      offers.push({ id: item.id, name, host: url.hostname });
    }
  }
  await driftBrowser.action.setBadgeText({ text: offers.length ? "?" : "" });
  return { offers };
}

async function acceptCapture(id) {
  const rules = await currentRules();
  if (rules?.mode !== "ask" || !Number.isSafeInteger(id) || id < 0) return { ok: false };
  const [item] = await driftBrowser.downloads.search({ id });
  return { ok: await handoff(item, rules) };
}

driftBrowser.downloads.onCreated.addListener((item) => capture(item).catch(() => {}));
driftBrowser.downloads.onChanged.addListener(({ state, paused }) => {
  if (state || paused) captureOffers().catch(() => {});
});
driftBrowser.downloads.onErased.addListener(() => captureOffers().catch(() => {}));

driftBrowser.runtime.onMessage.addListener((message, sender, respond) => {
  if (message?.type === "drift-capture-offers" || message?.type === "drift-accept-capture") {
    if (sender.url !== driftBrowser.runtime.getURL("popup.html")) return false;
    const task = message.type === "drift-capture-offers" ? captureOffers() : acceptCapture(message.id);
    task.then(respond, () => respond({ ok: false, error: "Could not hand off the download. Check the browser and Drift queues." }));
    return true;
  }
  if (message?.type !== "drift-youtube" || typeof message.url !== "string" ||
      sender.frameId !== 0 || sender.tab?.incognito ||
      !/^https:\/\/(?:www|m)\.youtube\.com\//.test(sender.url ?? "") ||
      !/^https:\/\/www\.youtube\.com\/watch\?v=[\w-]{11}$/.test(message.url)) {
    return false;
  }
  sendToDrift({ action: "video", url: message.url }).then(
    (reply) => respond(reply),
    () => respond({ ok: false, error: "Drift’s browser integration is unavailable." }),
  );
  return true;
});
