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
  let searches = 0;
  const api = {
    storage: { local: { get: async () => ({ enabled: options.enabled }) } },
    runtime: {
      async sendNativeMessage(name, message) {
        assert.equal(name, host);
        assert.equal(message.url, current.url);
        events.push(message.action);
        const result = options[message.action];
        if (result instanceof Error) {
          throw result;
        }
        return { ok: result ?? true };
      },
    },
    downloads: {
      onCreated: { addListener(callback) { listener = callback; } },
      async search(query) {
        assert.equal(query.id, current.id);
        searches += 1;
        return [{ ...current, ...(searches === 1 ? options.updated : {}) }];
      },
      async pause(id) {
        assert.equal(id, current.id);
        events.push("pause");
        if (options.pauseFails) {
          throw Error("Download finished");
        }
        current.paused = true;
      },
      async cancel(id) {
        assert.equal(id, current.id);
        events.push("cancel");
        if (options.cancelFails) {
          throw Error("Browser could not cancel");
        }
      },
      async resume(id) {
        assert.equal(id, current.id);
        events.push("resume");
        current.paused = false;
      },
    },
  };

  const context = vm.createContext({ [browser]: api, URL });
  const load = (file) => vm.runInContext(fs.readFileSync(path.join(sources, file), "utf8"), context);
  if (browser === "chrome") {
    context.importScripts = load;
  } else {
    load("common.js");
  }
  load("background.js");
  return async () => {
    await listener({ ...current });
    return events;
  };
}

for (const browser of ["chrome", "browser"]) {
  test(`${browser} cancels only after Drift accepts the download`, async () => {
    assert.deepEqual(await browserFixture(browser)(), ["check", "pause", "capture", "cancel"]);
  });

  test(`${browser} resumes if Drift is unavailable after pausing`, async () => {
    assert.deepEqual(
      await browserFixture(browser, { capture: Error("Host disconnected") })(),
      ["check", "pause", "capture", "resume"],
    );
  });

  test(`${browser} preserves rejected and already completed downloads`, async () => {
    assert.deepEqual(await browserFixture(browser, { check: false })(), ["check"]);
    assert.deepEqual(await browserFixture(browser, { updated: { state: "complete" } })(), ["check"]);
    assert.deepEqual(await browserFixture(browser, { pauseFails: true })(), ["check", "pause"]);
  });

  test(`${browser} keeps the original paused if cancellation fails after acceptance`, async () => {
    assert.deepEqual(
      await browserFixture(browser, { cancelFails: true })(),
      ["check", "pause", "capture", "cancel"],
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
}
