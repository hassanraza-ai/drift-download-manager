"use strict";

const toggle = document.querySelector("#enabled");
const feedback = document.querySelector("#status");

async function initialize() {
  const { enabled = true } = await driftBrowser.storage.local.get("enabled");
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
    feedback.textContent = `Drift ${reply.version || "host"} is available.` +
      (reply.proto === 1 ? " Update the native host to send batches and streams." : "");
  } catch (error) {
    feedback.textContent = error.message?.startsWith("Update ") ? error.message : "Install the Drift native host.";
  }
}

initialize().catch(() => {
  feedback.textContent = "Could not load settings.";
});

const byId = id => document.getElementById(id);
const ruleKeys = ["includedSites", "includedTypes", "excludedSites", "excludedTypes", "minKiB"];
driftBrowser.storage.local.get(ruleKeys).then(values => {
  for (const key of ruleKeys) if (key in values) byId(key).value = values[key];
});
byId("save").onclick = async () => {
  if (!byId("minKiB").reportValidity()) return;
  const options = Object.fromEntries(ruleKeys.map(key => [key, byId(key).value.trim()]));
  await driftBrowser.storage.local.set(options);
  feedback.textContent = "Capture rules saved.";
};

let candidates = [];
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
  byId("send").disabled = !selected.size || (stream && selected.size !== 1);
}
for (const field of ["filter", "types", "site"]) byId(field).oninput = renderLinks;
byId("clear").onclick = () => { selected.clear(); renderLinks(); };

async function discover(mode) {
  const [tab] = await driftBrowser.tabs.query({active: true, currentWindow: true});
  if (!tab || tab.incognito) throw Error("Choose a non-private tab.");
  let urls, pick;
  if (mode === "recent") {
    urls = await recentDownloads();
  } else {
    const [frame] = await driftBrowser.scripting.executeScript({
      target: {tabId: tab.id}, func: inspectPage, args: [mode === "media" ? "reviewMedia" : mode],
    });
    if (mode === "panel") {
      if (frame.result) window.close();
      else feedback.textContent = "No media found. Try playing the video first.";
      return;
    }
    if (mode === "media") ({urls, pick} = frame.result);
    else urls = frame.result;
  }
  candidates = [...new Set(urls.map(directUrl).filter(Boolean))];
  selected.clear();
  if (pick && candidates.includes(pick)) {
    candidates = [pick, ...candidates.filter(url => url !== pick)];
    selected.add(pick);
  }
  for (const field of ["filter", "types", "site"]) byId(field).value = "";
  byId("review").hidden = !candidates.length;
  feedback.textContent = candidates.length ? candidates.length + " direct links found." : "No direct links found.";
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
byId("send").onclick = async () => {
  byId("send").disabled = true;
  try {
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
