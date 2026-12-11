"use strict";

const MAX_BATCH_LINKS = 100;
const MAX_PREVIEW_LINKS = 500;

function collectPageLinks(limit) {
  const urls = new Set();
  for (const link of document.links) {
    try {
      const url = new URL(link.href);
      if (!["https:", "http:"].includes(url.protocol) || url.username || url.password) continue;
      url.hash = "";
      if (url.href.length <= 8192) urls.add(url.href);
      if (urls.size === limit) break;
    } catch {
      // Ignore elements without an address.
    }
  }
  return [...urls];
}

function matchesLink(url, query, extensions) {
  if (query && !url.toLowerCase().includes(query)) return false;
  if (!extensions.length) return true;
  const name = new URL(url).pathname.toLowerCase();
  return extensions.some((extension) => name.endsWith("." + extension));
}

function linkBatch(urls) {
  if (!urls.length) throw new Error("Select at least one link.");
  if (urls.length > MAX_BATCH_LINKS) throw new Error("Select at most 100 links at a time.");
  const message = { action: "batch", urls };
  const size = new TextEncoder().encode(JSON.stringify(message)).length;
  if (size > 16 * 1024) throw new Error("The link list is too large. Select fewer links.");
  return message;
}

function requireLinkBatchSupport(reply) {
  if (reply?.ok !== true) throw new Error("Could not reach Drift.");
  if (!Array.isArray(reply.capabilities) || !reply.capabilities.includes("batch")) {
    throw new Error("Update the Drift desktop app to add links from this page.");
  }
}
