"use strict";

const captureSection = document.querySelector("#capture-offers");
const captureList = document.querySelector("#capture-list");
const captureMessage = document.querySelector("#capture-message");

async function showCaptureOffers() {
  const { offers = [] } = await driftBrowser.runtime.sendMessage({ type: "drift-capture-offers" });
  captureList.replaceChildren();
  captureSection.hidden = !offers.length && !captureMessage.textContent;
  for (const { id, name, host } of offers) {
    const row = document.createElement("div");
    const label = document.createElement("p");
    label.textContent = `${name} · ${host}`;
    const accept = document.createElement("button");
    accept.type = "button";
    accept.textContent = "Move to Drift";
    accept.addEventListener("click", async () => {
      accept.disabled = true;
      try {
        const reply = await driftBrowser.runtime.sendMessage({ type: "drift-accept-capture", id });
        captureMessage.textContent = reply?.ok
          ? "Sent to Drift."
          : reply?.error ?? "The download is no longer available for handoff.";
        await showCaptureOffers();
      } catch {
        captureMessage.textContent = "Could not reach Drift.";
        accept.disabled = false;
      }
    });
    row.append(label, accept);
    captureList.append(row);
  }
}

if (!isReview) {
  showCaptureOffers().catch(() => {});
  driftBrowser.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && changes.enabled) {
      captureMessage.textContent = "";
      showCaptureOffers().catch(() => {});
    }
  });
}
