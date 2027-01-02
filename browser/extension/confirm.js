"use strict";

const keep = document.querySelector("#keep-download");
const useDrift = document.querySelector("#drift");
const statusLine = document.querySelector("#status");
let timer;

function disablePrompt() {
  clearTimeout(timer);
  keep.disabled = useDrift.disabled = true;
  statusLine.textContent = "This request has closed. You can close this tab.";
}

async function choose(approved) {
  if (keep.disabled) return;
  disablePrompt();
  const response = await driftBrowser.runtime.sendMessage({
    type:"drift-confirm-choice", approved,
  }).catch(() => null);
  if (response?.ok) window.close();
}

async function preview() {
  const info = await driftBrowser.runtime.sendMessage({type:"drift-confirm-preview"});
  if (!info || info.expires <= Date.now()) return disablePrompt();
  document.querySelector("#target").textContent = info.label;
  keep.onclick = () => choose(false);
  useDrift.onclick = () => choose(true);
  window.addEventListener("pagehide", () => choose(false), {once:true});
  keep.disabled = useDrift.disabled = false;
  keep.focus();
  statusLine.textContent = "If you wait 20 seconds, the browser keeps the download.";
  timer = setTimeout(disablePrompt, info.expires - Date.now());
}

preview().catch(disablePrompt);
