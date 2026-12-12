"use strict";

const form = document.querySelector("form");
const fields = form.querySelector("fieldset");
const feedback = document.querySelector("#options-status");

async function loadSettings() {
  const { captureFilters = {} } = await driftBrowser.storage.local.get("captureFilters");
  for (const [name, value] of Object.entries(captureFilters)) {
    const field = form.elements.namedItem(name);
    if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement ||
        field instanceof HTMLSelectElement) field.value = value;
  }
  fields.disabled = false;
}

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const captureFilters = Object.fromEntries(new FormData(form));
    parseCaptureRules(captureFilters);
    fields.disabled = true;
    await driftBrowser.storage.local.set({ captureFilters });
    feedback.textContent = "Settings saved.";
  } catch (error) {
    feedback.textContent = error.message;
  } finally {
    fields.disabled = false;
  }
});

loadSettings().catch(() => {
  feedback.textContent = "Could not load settings.";
});
