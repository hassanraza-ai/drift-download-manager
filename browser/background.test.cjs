const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const sources = path.join(__dirname, "extension");
const host = "io.github.hassanraza_ai.drift";
const download = {
  id: 17,
  url: "https://example.test/file.zip",
  danger: "safe",
  state: "in_progress",
  paused: false,
  totalBytes: 1024,
  mime: "application/zip",
};

function browserFixture(browser, options = {}) {
  const events = [];
  const current = { ...download, ...options.item };
  let listener;
  let receiver;
  let menu;
  let install;
  let searches = 0;
  const menus = new Map();
  const api = {
    storage: { local: { get: async () => ({
      enabled: options.enabled,
      captureFilters: options.filters,
    }) } },
    contextMenus: {
      removeAll: async () => {},
      create(details, callback) {
        menus.set(details.id, Array.from(details.contexts));
        callback();
      },
      onClicked: { addListener(callback) { menu = callback; } },
    },
    tabs: {
      async create({ url, openerTabId }) {
        events.push(`tab:${openerTabId}:${url}`);
      },
    },
    action: {
      setBadgeText: async ({ text }) => events.push(`badge:${text}`),
      setTitle: async () => {},
    },
    runtime: {
      getURL: (file) => `test-extension://drift/${file}`,
      onInstalled: { addListener(callback) { install = callback; } },
      onMessage: { addListener(callback) { receiver = callback; } },
      async sendNativeMessage(name, message) {
        assert.equal(name, host);
        if (message.action === "video") {
          assert.equal(message.url, "https://www.youtube.com/watch?v=aqz-KE-bpKQ");
          return { ok: true };
        }
        if (message.action === "batch") {
          assert.deepEqual(Array.from(message.urls), [current.url]);
          events.push("batch");
          return { ok: options.batch ?? true };
        }
        if (message.action === "finish") {
          assert.equal(message.id, "reservation");
          events.push(message.start ? "start" : "discard");
          if (options.loseAcknowledgement && events.filter((event) => event === "start").length === 1) {
            throw Error("Connection closed before acknowledgement");
          }
        } else {
          assert.equal(message.url, current.url);
          events.push(message.action);
        }
        const result = options[message.action];
        if (result instanceof Error) {
          throw result;
        }
        return { ok: result ?? true, id: message.action === "reserve" ? "reservation" : undefined };
      },
    },
    downloads: {
      onCreated: { addListener(callback) { listener = callback; } },
      onChanged: { addListener() {} },
      onErased: { addListener() {} },
      async search(query) {
        if (query.state === "in_progress") return [{ ...current, ...options.offer }];
        assert.equal(query.id, current.id);
        searches += 1;
        return [{ ...current, ...(searches === 1 ? options.updated : options.afterReservation) }];
      },
      async cancel(id) {
        assert.equal(id, current.id);
        events.push("cancel");
        if (options.cancelFails) {
          throw Error("Browser could not cancel");
        }
      },
    },
  };

  const context = vm.createContext({ [browser]: api, URL });
  const load = (file) => vm.runInContext(fs.readFileSync(path.join(sources, file), "utf8"), context);
  if (browser === "chrome") {
    context.importScripts = (...files) => files.forEach(load);
  } else {
    load("common.js");
    load("capture-rules.js");
  }
  load("background.js");
  const run = async () => {
    await listener({ ...current });
    return events;
  };
  run.video = (url, sender) => new Promise((resolve) => {
    if (!receiver({ type: "drift-youtube", url }, sender, resolve)) {
      resolve(false);
    }
  });
  run.captureMessage = (message, url = api.runtime.getURL("popup.html")) => new Promise((resolve) => {
    if (!receiver(message, { url }, resolve)) resolve(false);
  });
  run.menu = async (url, tab = { id: 1, incognito: false }) => {
    install();
    await menu({ menuItemId: "drift-download-link", linkUrl: url }, tab);
    assert.deepEqual(menus.get("drift-download-link"), ["link"]);
    return events;
  };
  run.review = async (mode, pageUrl, tab = { id: 8, incognito: false }) => {
    install();
    await menu({ menuItemId: `drift-review-${mode}`, pageUrl }, tab);
    assert.ok(menus.get(`drift-review-${mode}`).includes("page"));
    return events;
  };
  return run;
}

for (const browser of ["chrome", "browser"]) {
  test(`${browser} sends only explicitly selected normal links from the context menu`, async () => {
    assert.deepEqual(await browserFixture(browser, { enabled: false }).menu(download.url), ["batch", "badge:"]);
    assert.deepEqual(await browserFixture(browser, { batch: false }).menu(download.url), ["batch", "badge:!"]);
    assert.deepEqual(await browserFixture(browser).menu(download.url, { id: 1, incognito: true }), []);
    assert.deepEqual(await browserFixture(browser).menu("ftp://example.test/file"), []);
  });
  test(`${browser} opens a review for the source tab and skips private or unsupported pages`, async () => {
    for (const mode of ["links", "media"]) {
      assert.deepEqual(await browserFixture(browser).review(mode, "https://example.test/"), [
        `tab:8:test-extension://drift/popup.html?source=8&review=${mode}`,
      ]);
      assert.deepEqual(await browserFixture(browser).review(mode, "https://example.test/", { id: 8, incognito: true }), []);
      assert.deepEqual(await browserFixture(browser).review(mode, "file:///secret.html"), []);
    }
  });
  test(`${browser} sends a YouTube video only from a normal top-level YouTube tab`, async () => {
    const run = browserFixture(browser);
    const url = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
    const page = { url, frameId: 0, tab: { incognito: false } };
    assert.equal((await run.video(url, page)).ok, true);
    assert.equal(await run.video(url, { ...page, frameId: 1 }), false);
    assert.equal(await run.video(url, { ...page, tab: { incognito: true } }), false);
    assert.equal(await run.video(url, { ...page, url: "https://example.org/" }), false);
    assert.equal(await run.video(url + "&list=other", page), false);
  });
  test(`${browser} starts Drift only after the browser copy is cancelled`, async () => {
    assert.deepEqual(await browserFixture(browser)(), ["check", "reserve", "cancel", "start"]);
    assert.deepEqual(await browserFixture(browser, { loseAcknowledgement: true })(),
      ["check", "reserve", "cancel", "start", "start"]);
  });
  test(`${browser} waits for a popup decision in ask mode`, async () => {
    const run = browserFixture(browser, { filters: { mode: "ask" } });
    assert.deepEqual(await run(), ["badge:?"]);
    const offers = await run.captureMessage({ type: "drift-capture-offers" });
    assert.equal(offers.offers[0].name, "file.zip");
    assert.equal(offers.offers[0].host, "example.test");
    const request = { type: "drift-accept-capture", id: download.id };
    assert.equal(await run.captureMessage(request, download.url), false);
    assert.equal((await run.captureMessage(request)).ok, true);
    assert.deepEqual(await run(), ["badge:?", "badge:?", "check", "reserve", "cancel", "start", "badge:?"]);
  });
  test(`${browser} leaves completed offers and manual downloads in the browser`, async () => {
    const request = { type: "drift-accept-capture", id: download.id };
    const expired = browserFixture(browser, { filters: { mode: "ask" }, updated: { state: "complete" } });
    assert.equal((await expired.captureMessage(request)).ok, false);
    assert.deepEqual(await expired(), ["badge:?"]);
    const manual = browserFixture(browser, { filters: { mode: "manual" } });
    assert.equal((await manual.captureMessage(request)).ok, false);
    assert.deepEqual(await manual(), []);
  });

  test(`${browser} leaves the browser copy alone if Drift is unavailable`, async () => {
    assert.deepEqual(
      await browserFixture(browser, { reserve: Error("Host disconnected") })(),
      ["check", "reserve"],
    );
  });

  test(`${browser} preserves rejected and already completed downloads`, async () => {
    assert.deepEqual(await browserFixture(browser, { check: false })(), ["check"]);
    assert.deepEqual(await browserFixture(browser, { updated: { state: "complete" } })(), ["check"]);
    assert.deepEqual(
      await browserFixture(browser, { afterReservation: { state: "complete" } })(),
      ["check", "reserve", "discard"],
    );
  });

  test(`${browser} discards the reservation if cancellation fails`, async () => {
    assert.deepEqual(
      await browserFixture(browser, { cancelFails: true })(),
      ["check", "reserve", "cancel", "discard"],
    );
  });

  test(`${browser} skips disabled, private, flagged, HTML, and blob downloads`, async () => {
    for (const options of [
      { enabled: false },
      { item: { incognito: true } },
      { item: { danger: "malicious" } },
      { item: { mime: "text/html; charset=utf-8" } },
      { item: { url: "blob:https://example.test/id" } },
    ]) {
      assert.deepEqual(await browserFixture(browser, options)(), []);
    }
  });

  test(`${browser} filters automatic capture by site, file extension, and size`, async () => {
    const filters = { includeHosts: "EXAMPLE.test", extensions: ".zip, tar.gz", minimumKiB: "1" };
    assert.deepEqual(await browserFixture(browser, { filters })(), ["check", "reserve", "cancel", "start"]);
    for (const options of [
      { filters: { ...filters, excludeHosts: "example.test" } },
      { filters: { ...filters, includeHosts: "*.example.test" } },
      { filters: { ...filters, includeHosts: "*.unrelated.test" } },
      { filters: { ...filters, extensions: "pdf" } },
      { filters, item: { totalBytes: -1 } },
      { filters, item: { totalBytes: 1023 } },
      { filters: { ...filters, includeHosts: "example.test\\other" } },
      { filters: { ...filters, excludeHosts: "example.test" }, item: { finalUrl: "https://other.test/file.zip" } },
    ]) {
      assert.deepEqual(await browserFixture(browser, options)(), []);
    }
    assert.deepEqual(
      await browserFixture(browser, { filters, updated: { totalBytes: 1023 } })(),
      ["check"],
    );
    assert.deepEqual(
      await browserFixture(browser, { filters, afterReservation: { totalBytes: 1023 } })(),
      ["check", "reserve", "discard"],
    );
    const subdomain = { item: { url: "https://files.example.test/FILE.ZIP" } };
    assert.deepEqual(
      await browserFixture(browser, { ...subdomain, filters: { ...filters, includeHosts: "*.example.test" } })(),
      ["check", "reserve", "cancel", "start"],
    );
  });
}

function linkReview(hrefs, { sources: elements = [], resources = [] } = {}) {
  const context = vm.createContext({ URL, TextEncoder, document: {
    links: hrefs.map((href) => ({ href })),
    querySelectorAll: () => elements,
  }, performance: { getEntriesByType: () => resources.map((name) => ({ name })) } });
  const source = fs.readFileSync(path.join(sources, "links.js"), "utf8");
  vm.runInContext(source, context);
  return context;
}

test("page review keeps distinct HTTP links and filters by path extension", () => {
  const context = linkReview([
    "https://example.test/FILE.ZIP?part=1#download",
    "https://example.test/FILE.ZIP?part=1",
    "https://example.test/notes?name=file.zip",
    "https://user:secret@example.test/private.zip",
    "mailto:someone@example.test",
    "javascript:void(0)",
  ]);
  const urls = Array.from(context.collectPageLinks(500));
  assert.deepEqual(urls, [
    "https://example.test/FILE.ZIP?part=1",
    "https://example.test/notes?name=file.zip",
  ]);
  assert.deepEqual(Array.from(context.collectPageLinks(1)), urls.slice(0, 1));
  assert.deepEqual(urls.filter((url) => context.matchesLink(url, "example", ["zip"])), [urls[0]]);
});

test("page review limits selections and encoded native messages", () => {
  const { linkBatch } = linkReview([]);
  const url = "https://example.test/file.zip";
  assert.equal(linkBatch([url]).urls[0], url);
  assert.throws(() => linkBatch([]), /at least one/);
  assert.throws(() => linkBatch(Array(101).fill(url)), /at most 100/);
  assert.throws(() => linkBatch(Array(40).fill(url + "€".repeat(200))), /too large/);
});

test("page review checks batch support on older and current native hosts", () => {
  const { requireLinkBatchSupport } = linkReview([]);
  assert.throws(() => requireLinkBatchSupport(null), /Could not reach Drift/);
  assert.throws(() => requireLinkBatchSupport({ ok: true, version: "0.4.0" }), /Update the Drift desktop app/);
  assert.doesNotThrow(() => requireLinkBatchSupport({ ok: true, capabilities: ["batch"] }));
  const media = ["https://example.test/stream.m3u8"];
  const dash = ["https://example.test/stream.mpd"];
  assert.throws(() => requireLinkBatchSupport({ ok: true, capabilities: ["batch"] }, media), /download HLS media/);
  const hlsHost = { ok: true, capabilities: ["batch", "hls"] };
  assert.doesNotThrow(() => requireLinkBatchSupport(hlsHost, media));
  assert.throws(() => requireLinkBatchSupport(hlsHost, dash), /download DASH media/);
  assert.doesNotThrow(() => requireLinkBatchSupport({ ok: true, capabilities: ["batch", "dash"] }, dash));
});

test("media review includes direct players and known media resources", () => {
  const context = linkReview(["https://example.test/article", "https://example.test/audio.flac"], {
    sources: [{ currentSrc: "blob:https://example.test/stream" }, { src: "https://example.test/video?id=12" }],
    resources: ["https://example.test/stream.m3u8#player", "https://example.test/stream.mpd", "https://example.test/theme.css"],
  });
  assert.deepEqual(Array.from(context.collectPageLinks(500, true)), [
    "https://example.test/video?id=12",
    "https://example.test/stream.m3u8",
    "https://example.test/stream.mpd",
    "https://example.test/audio.flac",
  ]);
});
