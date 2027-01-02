"use strict";

// A named HTML element can create window.browser on Chromium. Only
// prefer that namespace over Chrome when it supplies the extension API.
const driftBrowser = globalThis.browser?.runtime || !globalThis.chrome
  ? globalThis.browser : globalThis.chrome;
const driftHost = "io.github.hassanraza_ai.drift";

function sendToDrift(message) {
  return driftBrowser.runtime.sendNativeMessage(driftHost, message);
}

function directUrl(raw) {
  if (typeof raw !== "string" || raw.length > 8192 || /[\r\n]/.test(raw)) return null;
  try {
    const url = new URL(raw);
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return null;
    url.hash = "";
    return url.href;
  } catch {
    return null;
  }
}

// A separate manual review action. The page path, query and fragment stay
// in the tab. Only the target URL itself can include a download query.
function reviewRequest(tab, link, userAgent) {
  if (tab?.incognito !== false || !directUrl(tab.url) || !directUrl(link) ||
      typeof userAgent !== "string" || !/^[\x20-\x7e]{1,512}$/.test(userAgent)) return null;
  const target = new URL(directUrl(link));
  const page = new URL(tab.url);
  if (page.protocol !== "https:" || target.origin !== page.origin ||
      /\.(m3u8|mpd)$/i.test(target.pathname)) return null;
  return { action: "review", url: target.href, referer: page.origin + "/", user_agent: userAgent };
}

// User-initiated import only. The original browser entry stays intact.
async function recentDownloads() {
  const results = await driftBrowser.downloads.search({
    limit: 100, state: "complete", orderBy: ["-startTime"],
  });
  const links = new Set();
  for (const item of results.slice(0, 100)) {
    if (item.incognito !== false || item.danger !== "safe" || item.state !== "complete") continue;
    const url = directUrl(item.finalUrl || item.url);
    if (url) links.add(url);
  }
  return [...links];
}

// Parse site rules locally, before any contact with the native host. Only
// individual character classes go to RegExp. Repetition uses prefix lengths
// instead of backtracking, so even a long sequence of a* terms stays bounded.
function compileSite(site) {
  const regex = site.startsWith("re:");
  if (!regex && (/^\*?\.[^*?]+$/.test(site) || !/[*?]/.test(site))) {
    const domain = site.replace(/^\*?\./, "").replace(/\.$/, "");
    if (!domain || !/^(?:[a-z0-9_.-]+|\[[0-9a-f:.]+\])$/.test(domain)) throw Error("Invalid site");
    return host => host === domain || host.endsWith("." + domain);
  }
  let pattern = regex ? site.slice(3).replace(/^\^/, "").replace(/\$$/, "") : site;
  if (!pattern) throw Error("Missing pattern");
  const terms = [];
  while (pattern) {
    let atom = pattern[0];
    pattern = pattern.slice(1);
    let repeat = "";
    let match;
    if (!regex && (atom === "*" || atom === "?")) {
      match = () => true;
      if (atom === "*") repeat = "*";
    } else if (regex && atom === ".") {
      match = () => true;
    } else if (regex && atom === "[") {
      const end = pattern.indexOf("]");
      const body = pattern.slice(0, end);
      if (end < 1 || !/^[a-z0-9_.-]+$/.test(body)) throw Error("Invalid character class");
      const one = new RegExp("[" + body + "]");
      match = ch => one.test(ch);
      pattern = pattern.slice(end + 1);
    } else {
      if (regex && atom === "\\" && pattern.startsWith(".")) {
        atom = ".";
        pattern = pattern.slice(1);
      } else if (!/^[a-z0-9_.-]$/.test(atom)) {
        throw Error("Unsupported site pattern");
      }
      match = ch => ch === atom;
    }
    if (regex && /^[?*+]/.test(pattern)) {
      repeat = pattern[0];
      pattern = pattern.slice(1);
    }
    terms.push({match, repeat});
  }
  return host => {
    const seen = new Uint8Array(host.length + 1);
    seen[0] = 1;
    for (const {match, repeat} of terms) {
      const optional = repeat === "*" || repeat === "?";
      const many = repeat === "*" || repeat === "+";
      let previous = seen[0];
      if (!optional) seen[0] = 0;
      for (let i = 1; i <= host.length; i++) {
        const old = seen[i];
        seen[i] = Number(Boolean((optional && old) ||
          ((previous || (many && seen[i - 1])) && match(host[i - 1]))));
        previous = old;
      }
    }
    return seen[host.length] === 1;
  };
}

function siteRules(value) {
  const list = String(value ?? "").trim().toLowerCase();
  if (list.length > 4096) throw Error("Too many sites");
  return list.split(/[,\s]+/).filter(Boolean).map(compileSite);
}

function captureAllowed(item, url, settings) {
  const tokens = (value) => String(value ?? "").toLowerCase().split(/[,\s]+/).filter(Boolean);
  const parsed = new URL(url);
  const host = parsed.hostname.toLowerCase().replace(/\.$/, "");
  if (host.length > 254) return false;
  let includedSites, excludedSites;
  try {
    includedSites = siteRules(settings.includedSites);
    excludedSites = siteRules(settings.excludedSites);
  } catch {
    return false;
  }
  const siteMatches = matches => matches(host);
  const path = parsed.pathname.toLowerCase();
  const typeMatches = ext => path.endsWith("." + ext.replace(/^\*?\./, ""));
  const includedTypes = tokens(settings.includedTypes);
  if (includedSites.length && !includedSites.some(siteMatches)) return false;
  if (includedTypes.length && !includedTypes.some(typeMatches)) return false;
  if (excludedSites.some(siteMatches) ||
      tokens(settings.excludedTypes).some(typeMatches)) return false;
  const min = Number(settings.minKiB ?? 0);
  return !min || (Number.isSafeInteger(item.totalBytes) && item.totalBytes >= min * 1024);
}

async function queueLinks(urls, later) {
  const safe = [...new Set(urls.map(directUrl).filter(Boolean))];
  if (!safe.length || safe.length > 500) throw Error("Select 1–500 direct links.");
  const message = { action: "batch", urls: safe, later };
  if (new TextEncoder().encode(JSON.stringify(message)).length > 1024 * 1024) {
    throw Error("This selection is too large. Send fewer links.");
  }
  await requireActions("batch");
  const reply = await sendToDrift(message);
  if (!reply?.ok) throw Error(reply?.error || "Update the Drift desktop app to send links.");
  return safe.length;
}

// Negotiate before handing the native host any URLs. A 0.4 host answers
// unknown actions with {ok:false} and supports the original ping verb.
async function nativeProtocol() {
  const hello = await sendToDrift({action: "hello"});
  if (hello?.ok === true && hello.proto === 2 && Array.isArray(hello.caps) &&
      hello.caps.every(cap => typeof cap === "string")) {
    return hello;
  }
  if (hello?.ok === false && hello.proto === undefined) {
    const legacy = await sendToDrift({action: "ping"});
    if (legacy?.ok === true && typeof legacy.version === "string" &&
        /^0\.4\.\d+$/.test(legacy.version) && legacy.proto === undefined) {
      return {proto: 1, version: legacy.version, caps: ["check", "reserve", "finish", "video"]};
    }
  }
  throw Error("Update Drift and its browser extension to compatible versions.");
}

async function requireActions(...actions) {
  const protocol = await nativeProtocol();
  if (!actions.every(action => protocol.caps.includes(action))) {
    throw Error("Update the Drift native host to use this feature.");
  }
  return protocol;
}

// Search only the fields visible during review. Queries may carry secrets.
function matchingLinks(links, query, types, site) {
  const filter = query.trim().toLowerCase();
  const extensions = types.toLowerCase().split(/[,\s]+/).filter(Boolean).map(t => t.replace(/^\*?\./, ""));
  const host = site.trim().toLowerCase().replace(/^\*?\./, "").replace(/\.$/, "");
  return links.filter(link => {
    const url = new URL(link);
    const domain = url.hostname.toLowerCase().replace(/\.$/, "");
    if (host && domain !== host && !domain.endsWith("." + host)) return false;
    const path = url.pathname.toLowerCase();
    if (extensions.length && !extensions.some(ext => path.endsWith("." + ext))) return false;
    return (url.host.toLowerCase() + path).includes(filter);
  });
}

// This function is serialized by scripting.executeScript. Do not close over popup state.
function inspectPage(mode) {
  // The isolated extension world owns the pick. The page cannot queue
  // downloads, and labels omit queries and fragments.
  function panel(urls) {
    globalThis.driftMediaPanel?.close();
    if (!urls.length) return 0;
    const host = document.createElement("div");
    host.style.cssText = "all:initial;position:fixed;right:16px;bottom:16px;z-index:2147483647;";
    const root = host.attachShadow({mode: "closed"});
    const box = document.createElement("section");
    box.setAttribute("aria-label", "Drift media picker");
    box.style.cssText = "background:#151c27;color:#edf4fd;padding:14px;border:1px solid #47596c;" +
      "border-radius:12px;box-shadow:0 8px 24px #0005;width:min(320px,80vw);font:14px/1.4 system-ui;" +
      "max-height:60vh;overflow:auto;color-scheme:dark;direction:ltr;";
    const title = document.createElement("strong");
    title.textContent = "Drift · " + urls.length + " media links";
    title.style.color = "#64e4c5";
    const close = document.createElement("button");
    close.textContent = "Close";
    close.style.cssText = "float:right;cursor:pointer;";
    const hint = document.createElement("p");
    hint.setAttribute("role", "status");
    hint.textContent = "Choose a link to review in the extension.";
    box.append(close, title, hint);
    const state = {
      pick: null,
      close() {
        host.remove();
        globalThis.removeEventListener("pagehide", state.close);
        delete globalThis.driftMediaPanel;
      },
    };
    close.onclick = state.close;
    box.onkeydown = event => { if (event.key === "Escape") state.close(); };
    let active;
    for (const raw of urls) {
      const url = new URL(raw);
      const button = document.createElement("button");
      button.textContent = url.host + url.pathname;
      button.style.cssText = "display:block;width:100%;text-align:left;padding:8px;border:1px solid #47596c;" +
        "border-radius:6px;background:#202e40;color:#edf4fd;overflow-wrap:anywhere;cursor:pointer;margin-top:6px;";
      button.setAttribute("aria-pressed", "false");
      button.onclick = event => {
        if (!event.isTrusted) return;
        if (active) {
          active.setAttribute("aria-pressed", "false");
          active.style.borderColor = "#47596c";
        }
        active = button;
        button.setAttribute("aria-pressed", "true");
        button.style.borderColor = "#64e4c5";
        state.pick = raw;
        hint.textContent = "Open the Drift extension and choose Media to review and send.";
      };
      box.append(button);
    }
    root.append(box);
    document.documentElement.append(host);
    globalThis.driftMediaPanel = state;
    globalThis.addEventListener("pagehide", state.close, {once: true});
    return urls.length;
  }

  const links = new Set();
  let browserLocal = false;
  const add = value => {
    if (links.size >= 500 || typeof value !== "string" || value.length > 8192 ||
        !/^https?:\/\//i.test(value) || /[\r\n]/.test(value)) return;
    try {
      const url = new URL(value);
      if (url.username || url.password) return;
      url.hash = "";
      links.add(url.href);
    } catch { /* Ignore invalid resource URLs. */ }
  };
  if (mode === "extras") {
    for (const node of document.querySelectorAll("video[poster]")) add(node.poster);
    for (const track of document.querySelectorAll("video track[src], audio track[src]")) {
      if (["subtitles", "captions"].includes(track.kind)) add(track.src);
    }
    for (const entry of performance.getEntriesByType("resource")) {
      if (/\.(vtt|srt|ttml)(?:[?#]|$)/i.test(entry.name)) add(entry.name);
    }
  } else if (["media", "panel", "reviewMedia"].includes(mode)) {
    // Only inspect explicit media attributes. Keep local player handles
    // inside this frame and review ordinary resource URLs independently.
    const mediaPath = /\.(m3u8|mpd|mp4|webm|m4a|mp3|mov|ogg|flac|flv|aac|mkv|opus|wav)$/i;
    const resource = value => {
      if (typeof value !== "string" || !value || value.length > 8192 ||
          /[\r\n]/.test(value) || links.size >= 500) return;
      try {
        const url = new URL(value, document.baseURI);
        if (mediaPath.test(url.pathname)) add(url.href);
      } catch { /* Ignore incomplete lazy-loading attributes. */ }
    };
    for (const node of document.querySelectorAll("video, audio, video source, audio source")) {
      const value = node.currentSrc || node.src;
      if (typeof value === "string" && /^blob:/i.test(value)) {
        browserLocal = true;
        if (node.src !== value) add(node.src);
      } else add(value);
      for (const key of ["src", "videoSrc", "audioSrc", "hls", "dash"]) {
        resource(node.dataset?.[key]);
      }
    }
    for (const entry of performance.getEntriesByType("resource")) resource(entry.name);
  } else {
    for (const node of document.links) add(node.href);
  }
  if (mode === "panel") return {count: panel([...links]), browserLocal};
  if (mode === "reviewMedia") {
    const state = globalThis.driftMediaPanel;
    const pick = state?.pick;
    if (pick) state.close();
    return {urls: [...links], pick: links.has(pick) ? pick : null, browserLocal};
  }
  return [...links];
}

function transferSummary({received, total, bytes_per_second}) {
  const amount = total > 0 ? Math.min(100, Math.floor(received * 100 / total)) + "%" :
    (received / 1048576).toFixed(1) + " MiB";
  return amount + " received · " + Math.round(bytes_per_second / 1024) + " KiB/s";
}
