"use strict";

const toggle = document.querySelector("#enabled");
const status = document.querySelector("#status");
const driftConnection = sendToDrift({ action: "ping" }).catch(() => null);

document.querySelector("#open-settings").addEventListener("click", () => {
  driftBrowser.runtime.openOptionsPage().catch(() => {
    status.textContent = "Could not open capture settings.";
  });
});

async function initialize() {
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
  const unavailable = "Drift’s browser integration is unavailable.";
  const reply = await driftConnection;
  status.textContent = reply?.ok ? `Drift ${reply.version} is available.` : unavailable;
}

initialize().catch(() => {
  status.textContent = "Could not load settings.";
});
