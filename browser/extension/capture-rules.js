"use strict";

function parseCaptureRules({
  includeHosts = "", excludeHosts = "", extensions = "", minimumKiB = 0, mode = "automatic",
}) {
  if (!["automatic", "ask", "manual"].includes(mode)) throw new Error("Select a capture mode.");
  const list = (value) => {
    if (typeof value !== "string" || value.length > 4096) throw new Error("A filter is too long.");
    return [...new Set(value.toLowerCase().split(/[\s,]+/).filter(Boolean))];
  };
  const site = (value) => {
    const wildcard = value.startsWith("*.");
    const name = wildcard ? value.slice(2) : value;
    if (!name || /[\\/:?#@*%]/.test(name)) throw new Error(`Invalid site filter: ${value}`);
    let host;
    try {
      host = new URL(`https://${name}`).hostname.replace(/\.$/, "");
    } catch {
      throw new Error(`Invalid site filter: ${value}`);
    }
    if (!host || host.split(".").some((label) => !/^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label))) {
      throw new Error(`Invalid site filter: ${value}`);
    }
    return wildcard ? `*.${host}` : host;
  };
  const suffixes = list(extensions).map((value) => value.replace(/^\./, ""));
  if (suffixes.some((suffix) => !/^[a-z0-9][a-z0-9._+-]{0,31}$/.test(suffix))) {
    throw new Error("Use file extensions such as zip, pdf, or tar.gz.");
  }
  const kib = Number(minimumKiB);
  if (!Number.isSafeInteger(kib) || kib < 0 || kib > Math.floor(Number.MAX_SAFE_INTEGER / 1024)) {
    throw new Error("Enter a whole number of KiB for the minimum size.");
  }
  return {
    mode,
    includeHosts: list(includeHosts).map(site),
    excludeHosts: list(excludeHosts).map(site),
    extensions: suffixes,
    minimumBytes: kib * 1024,
  };
}

function matchesCaptureRules(rules, address, item) {
  const url = new URL(address);
  const host = url.hostname.replace(/\.$/, "");
  const initialHost = new URL(item.url || address).hostname.replace(/\.$/, "");
  const matches = (hostname, pattern) => pattern.startsWith("*.")
    ? hostname.endsWith(pattern.slice(1))
    : hostname === pattern;
  if (rules.excludeHosts.some((pattern) => matches(host, pattern) || matches(initialHost, pattern))) return false;
  if (rules.includeHosts.length && !rules.includeHosts.some((pattern) => matches(host, pattern))) return false;
  if (rules.minimumBytes && (!Number.isSafeInteger(item.totalBytes) || item.totalBytes < rules.minimumBytes)) {
    return false;
  }
  if (!rules.extensions.length) return true;
  const filename = (item.filename || "").toLowerCase();
  const pathname = url.pathname.toLowerCase();
  return rules.extensions.some((extension) => filename.endsWith(`.${extension}`) || pathname.endsWith(`.${extension}`));
}
