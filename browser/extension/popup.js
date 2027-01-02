"use strict";

const toggle = document.querySelector("#enabled");
const feedback = document.querySelector("#status");

const byId = id => document.getElementById(id);
const ruleKeys = ["includedSites", "includedTypes", "excludedSites", "excludedTypes", "minKiB"];
const menuReview = globalThis.location?.search?.startsWith("?links=");
let sourceTab;
let sending = false;
let generation = 0;
async function currentTab() {
  const tab = menuReview
    ? await driftBrowser.tabs.get(sourceTab.id)
    : (await driftBrowser.tabs.query({active: true, currentWindow: true}))[0];
  if (!Number.isInteger(tab?.id) || typeof tab.incognito !== "boolean" ||
      (menuReview && (!directUrl(tab.url) || directUrl(tab.url) !== sourceTab.url)) ||
      (sourceTab && (tab.id !== sourceTab.id || tab.incognito !== sourceTab.incognito))) {
    throw Error("Reopen Drift on the tab you want to review.");
  }
  return tab;
}

async function initialize() {
  if (menuReview) {
    document.body.classList.add("page-links");
    document.querySelector("h1").textContent = "Drift · Page links";
    const source = await driftBrowser.runtime.sendMessage({type:"drift-link-review"});
    if (!source || source.incognito !== false || !Number.isInteger(source.id) ||
        !directUrl(source.url)) throw Error("Expired review");
    sourceTab = source;
    await discover("links");
    return;
  }
  sourceTab = await currentTab();
  if (sourceTab.incognito) {
    // Never persist approval, private links or review state in shared storage.
    byId("privateGate").hidden = false;
    byId("privateWarning").hidden = false;
    byId("recent").hidden = byId("panel").hidden = true;
    feedback.textContent = "Private tab. Automatic capture is off.";
    const consent = byId("reviewPrivate");
    consent.checked = false;
    consent.onchange = () => {
      generation++;
      byId("actions").hidden = !consent.checked;
      byId("review").hidden = true;
      selected.clear();
      candidates = [];
      renderLinks();
      feedback.textContent = consent.checked ? "Choose what to review." : "Private review is off.";
    };
    return;
  }
  byId("actions").hidden = byId("captureSetting").hidden = byId("rules").hidden = false;
  const values = await driftBrowser.storage.local.get(["enabled", "askBeforeCapture", ...ruleKeys]);
  const { enabled = true } = values;
  for (const key of ruleKeys) if (key in values) byId(key).value = values[key];
  byId("askBeforeCapture").checked = values.askBeforeCapture === true;
  toggle.checked = enabled;
  toggle.disabled = false;
  toggle.addEventListener("change", async () => {
    try {
      await driftBrowser.storage.local.set({ enabled: toggle.checked });
    } catch {
      toggle.checked = !toggle.checked;
      feedback.textContent = "Could not save the setting.";
    }
  });
  try {
    const reply = await requireActions("check", "reserve", "finish");
    byId("desktop").hidden = !["open", "progress"].every(action => reply.caps.includes(action));
    if (reply.automatic_capture === false) {
      feedback.textContent = "Automatic capture is off in Drift for all browsers. Manual commands remain available.";
      return;
    }
    feedback.textContent = `Drift ${reply.version || "host"} is available.` +
      (reply.proto === 1 ? " Update the native host to send batches and streams." : "");
  } catch (error) {
    feedback.textContent = error.message?.startsWith("Update ") ? error.message : "Install the Drift native host.";
  }
}

initialize().catch(() => {
  feedback.textContent = menuReview
    ? "Reopen Download all links on the original page."
    : "Could not load settings.";
});

byId("save").onclick = async () => {
  if (sourceTab?.incognito !== false) return;
  if (!byId("minKiB").reportValidity()) return;
  const options = Object.fromEntries(ruleKeys.map(key => [key, byId(key).value.trim()]));
  try {
    siteRules(options.includedSites);
    siteRules(options.excludedSites);
  } catch {
    feedback.textContent = "Invalid site list. Use a domain, glob or supported re: pattern, up to 4096 characters.";
    return;
  }
  options.askBeforeCapture = byId("askBeforeCapture").checked;
  await driftBrowser.storage.local.set(options);
  feedback.textContent = "Capture rules saved.";
};

let candidates = [];
let reviewTab;
const selected = new Set();
function isStream(url) {
  return /\.(m3u8|mpd)$/i.test(new URL(url).pathname);
}
function renderLinks() {
  const results = byId("results");
  results.replaceChildren();
  const visible = matchingLinks(candidates, byId("filter").value, byId("types").value, byId("site").value);
  const hidden = selected.size - visible.filter(url => selected.has(url)).length;
  byId("selection").textContent = visible.length + " shown · " + selected.size + " selected" +
    (hidden ? " (" + hidden + " hidden)" : "");
  const select = byId("select");
  select.checked = visible.length > 0 && visible.every(url => selected.has(url));
  select.onchange = () => {
    for (const url of visible) select.checked ? selected.add(url) : selected.delete(url);
    renderLinks();
  };
  for (const url of visible) {
    const label = document.createElement("label");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = selected.has(url);
    box.onchange = () => {
      box.checked ? selected.add(url) : selected.delete(url);
      renderLinks();
    };
    const parsed = new URL(url);
    label.append(box, parsed.host + parsed.pathname);
    results.append(label);
  }
  const stream = [...selected].some(isStream);
  byId("quality").hidden = !stream;
  byId("send").textContent = stream ? (selected.size === 1 ? "Capture stream with FFmpeg" : "Select one stream at a time") : "Send " + selected.size + " to Drift";
  byId("loginReview").hidden = !!hidden || selected.size !== 1 ||
    !reviewRequest(reviewTab, [...selected][0], globalThis.navigator?.userAgent);
  byId("reviewLink").disabled = sending;
  byId("confirmPrivate").checked = false;
  updateSend();
}
function updateSend() {
  byId("send").disabled = sending || !selected.size ||
    (selected.size > 1 && [...selected].some(isStream)) ||
    (sourceTab?.incognito && !(byId("reviewPrivate").checked && byId("confirmPrivate").checked));
}
byId("confirmPrivate").onchange = updateSend;
for (const field of ["filter", "types", "site"]) byId(field).oninput = renderLinks;
byId("clear").onclick = () => { selected.clear(); renderLinks(); };

async function discover(mode) {
  const request = ++generation;
  const tab = await currentTab();
  if (request !== generation || !sourceTab || sending) return;
  if (tab.incognito && (!byId("reviewPrivate").checked || mode === "recent" || mode === "panel")) return;
  byId("review").hidden = true;
  byId("confirmPrivate").checked = false;
  const localHint = "This player uses a browser-only link. Try the site's download button, or play the video and check Media again for a playlist.";
  let urls, pick, browserLocal;
  if (mode === "recent") {
    urls = await recentDownloads();
  } else {
    const [frame] = await driftBrowser.scripting.executeScript({
      target: {tabId: tab.id}, func: inspectPage, args: [mode === "media" ? "reviewMedia" : mode],
    });
    if (mode === "panel") {
      if (request !== generation) return;
      if (frame.result.count) window.close();
      else if (frame.result.browserLocal) feedback.textContent = localHint;
      else feedback.textContent = "No media found. Try playing the video first.";
      return;
    }
    if (mode === "media") ({urls, pick, browserLocal} = frame.result);
    else urls = frame.result;
  }
  if (menuReview) await currentTab();
  if (request !== generation) return;
  reviewTab = mode === "recent" || tab.incognito !== false ? undefined : tab;
  candidates = [...new Set(urls.map(directUrl).filter(Boolean))];
  selected.clear();
  if (pick && candidates.includes(pick)) {
    candidates = [pick, ...candidates.filter(url => url !== pick)];
    selected.add(pick);
  }
  for (const field of ["filter", "types", "site"]) byId(field).value = "";
  byId("review").hidden = !candidates.length;
  feedback.textContent = candidates.length ? candidates.length + " direct links found." : "No direct links found.";
  if (!candidates.length && browserLocal) feedback.textContent = localHint;
  if (selected.size) feedback.textContent = "Panel choice selected. Review before sending.";
  renderLinks();
  byId("results").scrollTop = 0;
}
for (const mode of ["links","media","panel","extras","recent"]) {
  byId(mode).onclick = () => discover(mode).catch(() => {
    byId("review").hidden = true;
    feedback.textContent = "Open a normal HTTP or HTTPS tab to review links.";
  });
}
byId("reviewLink").onclick = async () => {
  if (sending || byId("loginReview").hidden || !reviewTab || selected.size !== 1) return;
  const [link] = selected;
  const request = ++generation;
  sending = true;
  byId("reviewLink").disabled = true;
  updateSend();
  try {
    await requireActions("review");
    const tab = await currentTab();
    const message = reviewRequest(tab, link, globalThis.navigator?.userAgent);
    if (request !== generation || !message || directUrl(tab.url) !== directUrl(reviewTab.url) ||
        selected.size !== 1 || !selected.has(link) || byId("loginReview").hidden) {
      throw Error("The page or selection changed. Review the link again.");
    }
    const reply = await sendToDrift(message);
    if (!reply?.ok) throw Error("Could not open the review in Drift.");
    selected.clear();
    feedback.textContent = "Choose a login and confirm the download in Drift.";
  } catch (error) {
    feedback.textContent = error.message;
  } finally {
    sending = false;
    renderLinks();
  }
};

byId("send").onclick = async () => {
  updateSend();
  if (byId("send").disabled || !sourceTab) return;
  const request = ++generation;
  sending = true;
  byId("send").disabled = true;
  try {
    const tab = await currentTab();
    if (request !== generation || (tab.incognito &&
        !(byId("reviewPrivate").checked && byId("confirmPrivate").checked))) {
      throw Error("Review the selection before sending.");
    }
    byId("confirmPrivate").checked = false;
    const urls = [...selected];
    const later = byId("later").checked;
    let count = 1;
    if (urls.length === 1 && isStream(urls[0])) {
      await requireActions("stream");
      const reply = await sendToDrift({action: "stream", url: urls[0], later, max_height: Number(byId("height").value) || null});
      if (!reply?.ok) throw Error(reply?.error || "Update Drift to capture streams.");
    } else {
      count = await queueLinks(urls, later);
    }
    selected.clear();
    feedback.textContent = count + " links sent to Drift.";
  } catch (error) {
    feedback.textContent = error.message;
  }
  sending = false;
  renderLinks();
};

byId("open").onclick = async () => {
  const button = byId("open");
  button.disabled = true;
  try {
    const reply = await sendToDrift({action:"open"});
    if (!reply?.ok) throw Error();
    feedback.textContent = "Opened Drift.";
  } catch {
    feedback.textContent = "Could not open Drift. Check the desktop installation.";
  } finally {
    button.disabled = false;
  }
};

byId("progress").onclick = async () => {
  const button = byId("progress");
  const output = byId("activity");
  button.disabled = true;
  try {
    const reply = await sendToDrift({action:"progress"});
    if (!reply?.ok || !Array.isArray(reply.active)) throw Error();
    output.replaceChildren();
    if (!reply.active.length) output.textContent = "No transfers running.";
    for (const item of reply.active) {
      const row = document.createElement("div");
      row.textContent = transferSummary(item);
      output.append(row);
    }
  } catch {
    output.textContent = "No connection. Open Drift to see progress.";
  } finally {
    button.disabled = false;
  }
};
