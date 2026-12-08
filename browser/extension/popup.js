"use strict";

const toggle = document.querySelector("#enabled");
const status = document.querySelector("#status");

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
  try {
    const reply = await sendToDrift({ action: "ping" });
    status.textContent = reply?.ok ? `Drift ${reply.version} is available.` : "Install the current Drift Linux package.";
  } catch {
    status.textContent = "Install the current Drift Linux package.";
  }
}

initialize().catch(() => {
  status.textContent = "Could not load settings.";
});
