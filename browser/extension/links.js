"use strict";

const MAX_BATCH_LINKS = 100;
const MAX_PREVIEW_LINKS = 500;

function collectPageLinks(limit, mediaOnly = false) {
  const urls = new Set();
  function add(address, requireMediaExtension) {
    if (!address || urls.size >= limit) return;
    try {
      const url = new URL(address);
      if (!["https:", "http:"].includes(url.protocol) || url.username || url.password) return;
      if (requireMediaExtension && !/\.(m3u8|mpd|mp4|m4v|webm|mkv|mp3|m4a|aac|ogg|opus|wav|flac)$/i.test(url.pathname)) return;
      url.hash = "";
      if (url.href.length <= 8192) urls.add(url.href);
    } catch {
      // Ignore elements without an address.
    }
  }
  if (mediaOnly) {
    for (const element of document.querySelectorAll("video, audio, video source, audio source")) {
      add(element.currentSrc || element.src, false);
      if (urls.size >= limit) break;
    }
    for (const entry of performance.getEntriesByType("resource")) {
      add(entry.name, true);
      if (urls.size >= limit) break;
    }
  }
  for (const link of document.links) {
    add(link.href, mediaOnly);
    if (urls.size >= limit) break;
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

function requireLinkBatchSupport(reply, urls = []) {
  if (reply?.ok !== true) throw new Error("Could not reach Drift.");
  if (!Array.isArray(reply.capabilities) || !reply.capabilities.includes("batch")) {
    throw new Error("Update the Drift desktop app to add links from this page.");
  }
  if (!reply.capabilities.includes("hls") && urls.some((url) => /\.m3u8$/i.test(new URL(url).pathname))) {
    throw new Error("Update the Drift desktop app to download HLS media.");
  }
  if (!reply.capabilities.includes("dash") && urls.some((url) => /\.mpd$/i.test(new URL(url).pathname))) {
    throw new Error("Update the Drift desktop app to download DASH media.");
  }
}
