
const linkPanel = document.querySelector("#page-links");
const linkList = document.querySelector("#link-list");
const linkText = document.querySelector("#link-search");
const linkExtensions = document.querySelector("#link-extensions");
const linkCount = document.querySelector("#link-count");
const linkMessage = document.querySelector("#link-message");
const queueLinks = document.querySelector("#queue-links");
const selectLinks = document.querySelector("#select-links");
const reviewLinks = document.querySelector("#review-links");
const reviewMedia = document.querySelector("#review-media");
const requestedSource = reviewRequest.get("source");
const sourceTab = requestedSource === null ? null : Number(requestedSource);
let links = [];
let selected = new Set();
let busy = false;

function visibleLinks() {
  const query = linkText.value.trim().toLowerCase();
  const extensions = linkExtensions.value
    .split(",")
    .map((value) => value.trim().replace(/^\./, "").toLowerCase())
    .filter(Boolean);
  return links.filter((url) => matchesLink(url, query, extensions));
}

function selectionChanged(visible) {
  linkCount.textContent = `${visible.length} shown · ${selected.size} selected`;
  queueLinks.disabled = busy || selected.size === 0;
  selectLinks.disabled = busy || visible.length === 0;
}

function renderLinks() {
  const visible = visibleLinks();
  const fragment = document.createDocumentFragment();
  for (const url of visible) {
    const label = document.createElement("label");
    const toggle = document.createElement("input");
    toggle.type = "checkbox";
    toggle.disabled = busy;
    toggle.checked = selected.has(url);
    const address = document.createElement("span");
    address.textContent = url;
    label.append(toggle, address);
    toggle.addEventListener("change", () => {
      if (toggle.checked) selected.add(url);
      else selected.delete(url);
      selectionChanged(visible);
    });
    fragment.append(label);
  }
  linkList.replaceChildren(fragment);
  selectionChanged(visible);
}

for (const field of [linkText, linkExtensions]) {
  field.addEventListener("input", () => {
    // Keep the review list and selection in sync when filters change.
    selected = new Set(visibleLinks().filter((url) => selected.has(url)));
    renderLinks();
  });
}

function lockReview(locked) {
  reviewLinks.disabled = locked;
  reviewMedia.disabled = locked;
}

async function reviewPage(mediaOnly) {
  lockReview(true);
  linkPanel.hidden = false;
  linkMessage.textContent = "Reading this page…";
  links = [];
  selected.clear();
  renderLinks();
  try {
    const tab = sourceTab === null
      ? (await driftBrowser.tabs.query({ active: true, currentWindow: true }))[0]
      : /^[0-9]+$/.test(requestedSource) && Number.isSafeInteger(sourceTab)
        ? await driftBrowser.tabs.get(sourceTab) : null;
    if (!tab || tab.incognito || typeof tab.id !== "number") {
      linkMessage.textContent = "Open a regular web page to review its links.";
      return;
    }
    const [{ result } = {}] = await driftBrowser.scripting.executeScript({
      target: { tabId: tab.id },
      func: collectPageLinks,
      args: [MAX_PREVIEW_LINKS, mediaOnly],
    });
    links = Array.isArray(result) ? result : [];
    renderLinks();
    linkMessage.textContent = links.length === MAX_PREVIEW_LINKS
      ? "Showing the first 500 links from this page."
      : links.length === 0 ? (mediaOnly ? "No media links found." : "No HTTP or HTTPS links found.") : "";
  } catch {
    linkMessage.textContent = "Drift could not read links from this page.";
  } finally {
    lockReview(false);
  }
}

reviewLinks.addEventListener("click", () => reviewPage(false));
reviewMedia.addEventListener("click", () => reviewPage(true));

const requestedReview = reviewRequest.get("review");
if (isReview) {
  const mediaOnly = requestedReview === "media";
  document.querySelector("h1").textContent = mediaOnly ? "Review video and audio" : "Review page links";
  reviewPage(mediaOnly);
}

selectLinks.addEventListener("click", () => {
  const visible = visibleLinks();
  selected = new Set(visible.slice(0, MAX_BATCH_LINKS));
  linkMessage.textContent = visible.length > MAX_BATCH_LINKS ? "Selected the first 100 shown links." : "";
  renderLinks();
});

queueLinks.addEventListener("click", async () => {
  busy = true;
  lockReview(true);
  linkText.disabled = true;
  linkExtensions.disabled = true;
  renderLinks();
  try {
    const message = linkBatch([...selected]);
    requireLinkBatchSupport(await driftConnection, message.urls);
    const reply = await sendToDrift(message);
    if (reply?.ok !== true) throw new Error(reply?.error || "Could not reach Drift.");
    linkMessage.textContent = `Added ${message.urls.length} links to Drift.`;
    selected.clear();
  } catch (error) {
    linkMessage.textContent = error.message;
  } finally {
    busy = false;
    lockReview(false);
    linkText.disabled = false;
    linkExtensions.disabled = false;
    renderLinks();
  }
});
