"use strict";

const toggle = document.querySelector("#enabled");
const status = document.querySelector("#status");
const driftConnection = sendToDrift({ action: "ping" }).catch(() => null);
const desktop = document.querySelector("#desktop-downloads");
const desktopDownloads = document.querySelector("#desktop-download-list");
const openDesktop = document.querySelector("#open-desktop");
const reviewRequest = new URL(location.href).searchParams;
const isReview = reviewRequest.has("source");
if (isReview) document.body.dataset.review = "true";

async function refreshDownloads() {
  const result = await sendToDrift({ action: "status" }).catch(() => null);
  desktopDownloads.replaceChildren();
  if (result?.ok && Array.isArray(result.downloads)) {
    for (const job of result.downloads) {
      const name = document.createElement("p");
      name.textContent = job.name;
      const detail = document.createElement("small");
      const percent = Number(job.total) > 0
        ? ` · ${Math.min(100, Math.floor(100 * job.received / job.total))}%`
        : "";
      detail.textContent = job.status + percent;
      desktopDownloads.append(name, detail);
    }
  }
  setTimeout(refreshDownloads, 2500);
}

openDesktop.addEventListener("click", async () => {
  openDesktop.disabled = true;
  try {
    const reply = await sendToDrift({ action: "open" });
    if (reply?.ok) window.close();
    else status.textContent = "Could not open the Drift desktop app.";
  } catch {
    status.textContent = "Could not reach Drift’s browser integration.";
  } finally {
    openDesktop.disabled = false;
  }
});

document.querySelector("#open-settings").addEventListener("click", () => {
  driftBrowser.runtime.openOptionsPage().catch(() => {
    status.textContent = "Could not open capture settings.";
  });
});

async function initialize() {
  if (!isReview) {
    const { enabled = true } = await driftBrowser.storage.local.get("enabled");
    toggle.checked = enabled;
    toggle.disabled = false;
    toggle.addEventListener("change", async () => {
      try {
        await driftBrowser.storage.local.set({ enabled: toggle.checked });
      } catch {
        toggle.checked = !toggle.checked;
        status.textContent = "Could not save the setting.";
      }
    });
  }
  const unavailable = "Drift’s browser integration is unavailable.";
  const reply = await driftConnection;
  status.textContent = reply?.ok ? `Drift ${reply.version} is available.` : unavailable;
  if (!isReview && reply?.capabilities?.includes("desktop-status")) {
    desktop.hidden = false;
    void refreshDownloads();
  }
}

initialize().catch(() => {
  status.textContent = "Could not load settings.";
});
