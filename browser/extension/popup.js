"use strict";

const toggle = document.querySelector("#enabled");
const status = document.querySelector("#status");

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
  try {
    const reply = await sendToDrift({ action: "ping" });
    status.textContent = reply?.ok ? `Drift ${reply.version} is available.` : unavailable;
  } catch {
    status.textContent = unavailable;
  }
}

initialize().catch(() => {
  status.textContent = "Could not load settings.";
});
