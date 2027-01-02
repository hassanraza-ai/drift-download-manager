const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const sources = path.join(__dirname, "extension");
const host = "io.github.hassanraza_ai.drift";
const download = {
  id: 17,
  incognito: false,
  url: "https://example.test/file.zip",
  danger: "safe",
  state: "in_progress",
  paused: false,
  totalBytes: 1024,
  mime: "application/zip",
};

const reservation = "a".repeat(32);
function browserFixture(browser, options = {}) {
  const events = [];
  const current = { ...download, ...options.item };
  const store = options.store ?? {};
  let startup;
  let listener;
  let receiver;
  let searches = 0;
  const api = {
    storage: { local: {
      get: async () => ({ enabled: options.enabled, ...options.rules, ...store }),
      set: async (patch) => Object.assign(store, patch),
      remove: async (key) => { delete store[key]; },
    } },
    tabs: {
      async create({url}) {
        const source = {id:api.runtime.id, url, frameId:0, tab:{incognito:false, id:77}};
        const send = (message, overrides = {}) => {
          let response;
          receiver(message, {...source, ...overrides}, reply => { response = reply; });
          return response;
        };
        options.onPrompt({url, send, events:[...events]});
      },
    },
    runtime: {
      id:"test-extension",
      getURL: path => "chrome-extension://test-extension/" + path,
      onStartup: { addListener(callback) { startup = callback; } },
      onMessage: { addListener(callback) { receiver = callback; } },
      async sendNativeMessage(name, message) {
        assert.equal(name, host);
        if (message.action === "hello") return options.handshakes?.shift() ?? options.hello ?? {ok:true, proto:2, caps:["check","reserve","finish","video"]};
        if (message.action === "ping") return {ok:true, version:options.legacy};
        if (message.action === "video") {
          assert.equal(message.url, "https://www.youtube.com/watch?v=aqz-KE-bpKQ");
          return { ok: true };
        }
        if (message.action === "reserve") options.received?.push(message.mime);
        if (message.action === "reserve" && options.newRules) Object.assign(store, options.newRules);
        if (message.action === "finish") {
          assert.equal(message.id, reservation);
          events.push(message.start ? "start" : "discard");
        } else {
          assert.equal(message.url, current.url);
          events.push(message.action);
        }
        const result = options[message.action];
        if (result instanceof Error) {
          throw result;
        }
        return { ok: result ?? true, id: message.action === "reserve" ? reservation : undefined };
      },
    },
    downloads: {
      onCreated: { addListener(callback) { listener = callback; } },
      async search(query) {
        assert.equal(query.id, current.id);
        if (searches === 0 && options.onPrompt) {
          searches = -1;
          return [{...current, ...options.whileAsking}];
        }
        searches = Math.max(searches,0) + 1;
        if (searches > 2) {
          if (options.historyMissing) return [];
          return [{ ...current, state: options.completedDuringCancel ? "complete" : "interrupted" }];
        }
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

  const context = vm.createContext({
    [browser]: api, URL, crypto:{randomUUID:() => "request-id"},
    setTimeout: options.timer ?? setTimeout, clearTimeout,
  });
  const load = (file) => vm.runInContext(fs.readFileSync(path.join(sources, file), "utf8"), context);
  if (browser === "chrome") {
    context.importScripts = load;
  } else {
    load("common.js");
  }
  load("background.js");
  const run = async () => {
    await listener({ ...current });
    return events;
  };
  run.startup = async () => { await startup(); return events; };
  run.video = (url, sender) => new Promise((resolve) => {
    if (!receiver({ type: "drift-youtube", url }, sender, resolve)) {
      resolve(false);
    }
  });
  return run;
}

for (const browser of ["chrome", "browser"]) {
  test(`${browser} respects the desktop switch before prompting and before cancellation`, async () => {
    const enabled = {ok:true, proto:2, caps:["check","reserve","finish"], automatic_capture:true};
    const disabled = {...enabled, automatic_capture:false};
    let prompts = 0;
    const blocked = browserFixture(browser, {hello:disabled, rules:{askBeforeCapture:true},
      onPrompt() { prompts++; throw Error("Unexpected prompt"); }});
    assert.deepEqual(await blocked(), []);
    assert.equal(prompts, 0);
    assert.deepEqual(await browserFixture(browser,{hello:disabled})(), []);
    assert.deepEqual(await browserFixture(browser,{handshakes:[enabled, disabled]})(),
      ["check","reserve","discard"]);
    assert.deepEqual(await browserFixture(browser,{hello:enabled})(),
      ["check","reserve","cancel","start"]);
  });

  test(`${browser} asks once before sharing a URL and accepts only the requesting extension page`, async () => {
    const rules = {askBeforeCapture:true};
    const preview = {type:"drift-confirm-preview"};
    const approve = {type:"drift-confirm-choice", approved:true};
    const results = [];
    const run = browserFixture(browser, {
      item:{url:download.url + "?hidden=signature"}, rules,
      onPrompt({url, send, events}) {
        results.push(url, events, send(approve), send(preview, {id:"other"}),
          send(preview, {url:"https://example.test/"}), send(preview, {frameId:3}),
          send(preview, {tab:{incognito:true,id:77}}), send(preview)?.label, send(preview),
          send(approve, {tab:{incognito:false,id:99}}), send(approve)?.ok, send(approve));
      },
    });
    assert.deepEqual(await run(), ["check","reserve","cancel","start"]);
    assert.deepEqual(results, ["chrome-extension://test-extension/confirm.html?request=request-id",
      [], undefined, undefined, undefined, undefined, undefined, download.url,
      undefined, undefined, true, undefined]);
  });

  test(`${browser} leaves declined, expired, paused, excluded or finished downloads alone`, async () => {
    const rules = {askBeforeCapture:true};
    const choose = approved => ({send}) => {
      send({type:"drift-confirm-preview"});
      send({type:"drift-confirm-choice", approved});
    };
    for (const changes of [
      {onPrompt:choose(false)}, {whileAsking:{state:"complete"}}, {whileAsking:{paused:true}},
      {whileAsking:{finalUrl:"https://other.test/"}}, {onPrompt(){throw Error("Tab unavailable");}},
      {item:{incognito:true}}, {enabled:false}, {rules:{...rules,excludedTypes:"zip"}},
    ]) {
      assert.deepEqual(await browserFixture(browser,{rules,onPrompt:choose(true),...changes})(), []);
    }
    const store = {};
    const changed = browserFixture(browser,{rules,store,onPrompt(info) {
      store.enabled = false;
      choose(true)(info);
    }});
    assert.deepEqual(await changed(), []);
    let expire, prompts = 0;
    const waiting = browserFixture(browser, {rules, onPrompt(){ prompts++; },
      timer(callback) { expire = callback; }});
    const original = waiting();
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(await waiting(), []);
    assert.equal(prompts,1);
    expire();
    assert.deepEqual(await original, []);
    assert.deepEqual(await browserFixture(browser, {newRules:rules})(), ["check","reserve","discard"]);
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

  test(`${browser} handles completion during cancellation and disappearing history`, async () => {
    assert.deepEqual(await browserFixture(browser, { completedDuringCancel: true })(),
      ["check", "reserve", "cancel", "discard"]);
    assert.deepEqual(await browserFixture(browser, { historyMissing: true })(),
      ["check", "reserve", "cancel", "start"]);
  });

  test(`${browser} discards the reservation if cancellation fails`, async () => {
    assert.deepEqual(
      await browserFixture(browser, { cancelFails: true })(),
      ["check", "reserve", "cancel", "discard"],
    );
  });

  test(`${browser} replays only the final decision after a disconnected host`, async () => {
    for (const cancelFails of [false, true]) {
      const store = {};
      const decision = cancelFails ? "discard" : "start";
      const first = browserFixture(browser, { store, cancelFails, finish: Error("disconnected") });
      assert.deepEqual(await first(), ["check", "reserve", "cancel", decision, decision]);
      const saved = store["driftFinal." + reservation];
      assert.deepEqual(Object.keys(saved).sort(), ["start", "time"]);
      assert.equal(saved.start, !cancelFails);
      const next = browserFixture(browser, { store });
      assert.deepEqual(await next.startup(), [decision]);
      assert.deepEqual(store, {});
    }
  });

  test(`${browser} deletes stale decisions without contacting the host`, async () => {
    const store = { ["driftFinal." + reservation]: { start: true, time: 0 }, enabled: true };
    assert.deepEqual(await browserFixture(browser, { store }).startup(), []);
    assert.deepEqual(store, { enabled: true });
  });

  test(`${browser} skips disabled, private, flagged, HTML, and blob downloads`, async () => {
    for (const options of [
      { enabled: false },
      { item: { incognito: true } },
      { item: { incognito: undefined } },
      { item: { danger: "malicious" } },
      { item: { mime: "text/html; charset=utf-8" } },
      { item: { url: "blob:https://example.test/id" } },
    ]) {
      assert.deepEqual(await browserFixture(browser, options)(), []);
    }
  });
}

test("exclusions run before native handoff", async () => {
  for (const rules of [
    { excludedTypes: ".pdf, ZIP" },
    { excludedSites: "test" },
    { excludedSites: "unrelated, example.test" },
    { minKiB: 2 },
  ]) {
    assert.deepEqual(await browserFixture("chrome", { rules })(), []);
  }
  assert.deepEqual(await browserFixture("browser", {
    rules: { minKiB: 1, excludedSites: "ample.test" },
  })(), ["check", "reserve", "cancel", "start"]);
});

test("1000 browser cancellation races each end with exactly one disposition", async () => {
  for (const browser of ["chrome", "browser"]) {
    for (let i = 0; i < 500; i++) {
      const afterReservation = i % 4 === 0 ? {state: "complete"} : {};
      const events = await browserFixture(browser, { afterReservation, cancelFails: i % 4 === 1, completedDuringCancel: i % 4 === 3 })();
      assert.equal(events.filter(e => e === "start" || e === "discard").length, 1);
      assert.equal(events.at(-1), i % 4 === 2 ? "start" : "discard");
    }
  }
});

test("manual links filter credentials, deduplicate fragments and preserve queries", async () => {
  let received;
  const context = vm.createContext({URL, TextEncoder, chrome: {runtime: {
    async sendNativeMessage(name, message) {
      if (message.action === "hello") return {ok:true,proto:2,caps:["batch"]};
      received = message;return {ok:true};
    }
  }}});
  vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), context);
  const count = await context.queueLinks(["file:///tmp/a","https://u:p@example.test/x",
    "https://a.test/?t=1#anchor","https://a.test/?t=1#top","https://a.test/?t=2"],true);
  assert.equal(count,2);
  assert.equal(received.later,true);
  assert.equal(received.urls.join(","),"https://a.test/?t=1,https://a.test/?t=2");
});

test("0.4 capture remains usable but incompatible hosts never see a download", async () => {
  for (const browser of ["chrome", "browser"]) {
    const old = {hello: {ok: false}, legacy: "0.4.0"};
    assert.deepEqual(await browserFixture(browser, old)(), ["check", "reserve", "cancel", "start"]);
    for (const options of [
      {hello: {ok:true, proto:2, caps:["check","reserve"]}},
      {hello: {ok:true, proto:3, caps:["check","reserve","finish"]}},
      {hello: {ok:false, proto:2}, legacy: "0.4.0"},
      {hello: {ok:false}, legacy:"0.3.9"},
    ]) assert.deepEqual(await browserFixture(browser, options)(), []);
  }
});

test("a legacy native host gets no unsupported batch or link data", async () => {
  const actions = [];
  const context = vm.createContext({URL, TextEncoder, chrome: {runtime: {
    async sendNativeMessage(name, message) {
      actions.push({...message});
      return message.action === "ping" ? {ok:true, version:"0.4.0"} : {ok:false};
    }
  }}});
  vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), context);
  await assert.rejects(context.queueLinks([download.url], true), /Update/);
  assert.deepEqual(actions, [{action:"hello"}, {action:"ping"}]);
});

test("link review filters exact host suffixes and extensions independently of signed queries", () => {
  const context = vm.createContext({URL, chrome:{}});
  vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), context);
  const urls = ["https://a.test/file.zip?private=1","https://sub.a.test/file.PDF",
    "https://bada.test/file.zip","https://a.test/file.zip.exe","https://a.test/x?file.zip"];
  assert.deepEqual(context.matchingLinks(urls,"FILE",".zip, *.pdf","*.A.test"), urls.slice(0,2));
  assert.deepEqual(context.matchingLinks(urls,"private","",""), []);
  assert.deepEqual(context.matchingLinks(urls,"","pdf",""), [urls[1]]);
});

test("captions and posters stay separate from media and ordinary page links", () => {
  const url = "https://example.test/";
  const document = {
    links: [{href: url + "manual.pdf"}],
    querySelectorAll(selector) {
      if (selector === "video[poster]") return [{poster: url + "cover.jpg"}, {poster:"data:image/jpeg,abc"}];
      if (selector.includes("track")) return [
        {kind:"subtitles", src:url + "en.vtt"},
        {kind:"captions", src:url + "fr.vtt?token=abc"},
        {kind:"chapters", src:url + "chapters.vtt"},
        {kind:"metadata", src:url + "tracking.json"},
      ];
      return [{currentSrc:"blob:abc"}, {src:url + "video.webm"}];
    },
  };
  const performance = {getEntriesByType: () => ["en.vtt","fr.vtt?token=abc","urdu.srt","text.ttml","master.m3u8"]
    .map(file => ({name:url + file}))};
  const context = vm.createContext({ URL, document, performance });
  vm.runInContext(fs.readFileSync(path.join(sources,"common.js"),"utf8"), context);
  const list = mode => Array.from(context.inspectPage(mode));
  assert.deepEqual(list("extras"), ["cover.jpg","en.vtt","fr.vtt?token=abc","urdu.srt","text.ttml"].map(v=>url+v));
  assert.deepEqual(list("media"), [url+"video.webm",url+"master.m3u8"]);
  assert.deepEqual(list("links"), [url+"manual.pdf"]);
});

test("media review keeps local handles private and offers only direct alternatives", () => {
  const player = {currentSrc:"blob:https://video.test/private-id"};
  const resources = [];
  const ctx = vm.createContext({
    URL, document: {
      baseURI:"https://video.test/watch/",
      querySelectorAll() { return [player]; },
    },
    performance:{getEntriesByType() { return resources; }},
  });
  vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), ctx);
  const inspect = mode => JSON.parse(JSON.stringify(ctx.inspectPage(mode)));
  assert.deepEqual(inspect("panel"), {count:0, browserLocal:true});
  assert.deepEqual(inspect("reviewMedia"), {urls:[],pick:null,browserLocal:true});
  player.dataset = {
    src:"../media/demo.mkv#fragment", hls:"/playlist.m3u8?quality=720",
    dash:"https://user:secret@video.test/blocked.mpd",
    audioSrc:"data:audio/wav,fake.wav", tracking:"https://ads.test/pixel.mp4",
  };
  resources.push(...[
    "https://video.test/playlist.m3u8?quality=720", "https://cdn.test/audio.aac",
    "https://ads.test/log?file=duplicate.mp4", "blob:https://video.test/private.mkv",
  ].map(name => ({name})));
  assert.deepEqual(inspect("reviewMedia"), {
    urls:["https://video.test/media/demo.mkv","https://video.test/playlist.m3u8?quality=720",
      "https://cdn.test/audio.aac"], pick:null, browserLocal:true,
  });
});

test("transfer summaries contain anonymous counters only", () => {
  const ctx = vm.createContext({ URL });
  vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), ctx);
  const row = {name: "private", url: "https://example.test/file?token=secret",
    total: 4 * 1048576, received: 1048576, bytes_per_second: 32768};
  assert.equal(ctx.transferSummary(row), "25% received · 32 KiB/s");
  assert.equal(ctx.transferSummary({...row, total: null}), "1.0 MiB received · 32 KiB/s");
});

test("allow lists intersect, exclusions win, and late changes discard the reservation", async () => {
  for (const browser of ["chrome", "browser"]) {
    const rules = {includedSites:"*.example.test", includedTypes:"pdf, *.tar.gz"};
    const item = {url:"https://cdn.example.test/package.TAR.GZ?private=1"};
    assert.deepEqual(await browserFixture(browser, {item, rules})(), ["check","reserve","cancel","start"]);
    for (const blocked of [{includedSites:"ample.test"}, {includedTypes:"zip"}, {excludedTypes:".gz"}, {excludedSites:"cdn.example.test"}]) {
      assert.deepEqual(await browserFixture(browser, {item, rules:{...rules,...blocked}})(), []);
    }
    for (const newRules of [{enabled:false}, {includedTypes:"zip"}, {excludedSites:"example.test"}]) {
      assert.deepEqual(await browserFixture(browser, {item, rules, newRules})(), ["check","reserve","discard"]);
    }
  }
});

for (const browser of ["browser", "chrome"]) {
  test(browser + " recent downloads include only safe, complete, public HTTP URLs", async () => {
    const item = {...download, state: "complete"};
    const files = [
      {...item, finalUrl: "https://example.test/redirect.zip?key=fixture#fragment"},
      {...item, incognito: undefined, url: "https://example.test/unknown-mode"},
      {...item, incognito: true, url: "https://example.test/private"},
      {...item, danger: "uncommon", url: "https://example.test/uncommon"},
      {...item, danger: undefined, url: "https://example.test/unknown"},
      {...item, state: "interrupted", url: "https://example.test/incomplete"},
      {...item, finalUrl: "file:///private"},
      {...item, url: "https://name:password@example.test/path"},
      item, {...item, url: item.url + "#same"},
      ...Array(90).fill(item), {...item, url: "https://example.test/too-old"},
    ];
    const ctx = vm.createContext({URL, [browser]: {downloads: {
      async search(query) {
        assert.deepEqual(JSON.parse(JSON.stringify(query)), {
          limit: 100, state: "complete", orderBy: ["-startTime"],
        });
        return files;
      },
    }}});
    vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), ctx);
    assert.deepEqual(Array.from(await ctx.recentDownloads()), [
      "https://example.test/redirect.zip?key=fixture", item.url,
    ]);
  });
}

test("media picker requires a trusted click, fresh resources and popup review", () => {
  const url = "https://media.test/file.m3u8?secret=fixture";
  let resources = [url + "#fragment", url, "https://u:p@media.test/private.mp4",
    "blob:unsupported", "https://[error", "https://media.test/demo.mp4"];
  let cleanup;
  let current;
  const element = () => ({
    style: {}, children: [], attrs: {},
    append(...items) { this.children.push(...items); },
    setAttribute(key, value) { this.attrs[key] = value; },
    attachShadow(options) {
      assert.equal(options.mode, "closed");
      this.root = element();
      return this.root;
    },
    remove() { this.removed = true; },
  });
  const ctx = vm.createContext({
    URL, performance: {getEntriesByType: () => []},
    addEventListener(type, fn) { assert.equal(type, "pagehide"); cleanup = fn; },
    removeEventListener(type, fn) { assert.equal(fn, cleanup); cleanup = null; },
    document: {
      documentElement: {append(host) { current = host; }},
      createElement: element,
      querySelectorAll() { return resources.map(src => ({src})); },
    },
  });
  vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), ctx);
  const inspect = ctx.inspectPage;
  const box = () => current.root.children[0];
  const pick = () => box().children[3].onclick({isTrusted: true});
  assert.equal(inspect("panel").count, 2);
  assert.equal(box().children[3].textContent, "media.test/file.m3u8");
  assert(!JSON.stringify(current).includes("secret"));
  box().children[3].onclick({isTrusted: false});
  assert.equal(inspect("reviewMedia").pick, null);
  pick();
  assert.equal(inspect("reviewMedia").pick, url);
  assert(current.removed);
  assert.equal(inspect("reviewMedia").pick, null);
  inspect("panel");
  const previous = current;
  inspect("panel");
  assert(previous.removed);
  pick();
  resources = ["https://media.test/new.webm"];
  assert.equal(inspect("reviewMedia").pick, null);
  inspect("panel");
  pick();
  cleanup();
  assert.equal(inspect("reviewMedia").pick, null);
  inspect("panel");
  box().onkeydown({key: "Escape"});
  assert(current.removed);
  resources = [];
  assert.equal(inspect("panel").count, 0);
});

for (const browser of ["browser", "chrome"]) {
  test(browser + " only sends a valid MIME hint to a host advertising support", async () => {
    for (const [mime, enabled, expected] of [
      ["Application/Zip; charset=utf-8", true, "application/zip"],
      ["video/webm", false, undefined],
      ["invalid", true, undefined],
      ["video/mp4/other", true, undefined],
      ["video/" + "a".repeat(128), true, undefined],
    ]) {
      const received = [];
      const caps = ["check","reserve","finish"];
      if (enabled) caps.push("reserve_mime");
      const run = browserFixture(browser, {updated:{mime}, received, hello:{ok:true, proto:2, caps}});
      assert.deepEqual(await run(), ["check","reserve","cancel","start"]);
      assert.deepEqual(received, [expected]);
    }
  });
}

for (const browser of ["browser", "chrome"]) {
  test(browser + " private popup requires tab-local review and fresh consent for each selection", async () => {
    const tab = { id: 42, incognito: true };
    const calls = [];
    const elements = new Map();
    const element = () => ({
      checked: false, value: "", hidden: true,
      append() {}, replaceChildren() {}, addEventListener() {},
    });
    const get = id => {
      if (!elements.has(id)) elements.set(id, element());
      return elements.get(id);
    };
    const document = {
      getElementById: get, querySelector: s => get(s.slice(1)), createElement: element,
    };
    const link = "https://example.test/one.pdf?token=fixture";
    const api = {
      extension: { inIncognitoContext: true },
      storage: {local: {
        get() { calls.push("read storage"); },
        set() { calls.push("write storage"); },
      }},
      downloads: {async search() { calls.push("history"); return []; }},
      tabs: {async query() { return [{...tab}]; }},
      scripting: {async executeScript({target, args}) {
        calls.push(["inspect",target.tabId, args[0]]);
        return [{result:[link]}];
      }},
      runtime: {async sendNativeMessage(name, message) {
        assert.equal(name, host);
        calls.push(message.action);
        if (message.action === "hello") return {ok:true,proto:2,caps:["batch"]};
        assert.deepEqual([...message.urls], [link]);
        return {ok:true};
      }},
    };
    const context = vm.createContext({[browser]: api, URL, TextEncoder, document});
    for (const script of ["common.js","popup.js"]) {
      vm.runInContext(fs.readFileSync(path.join(sources,script),"utf8"),context);
    }
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(get("privateGate").hidden, false);
    assert.equal(get("rules").hidden, true);
    assert.equal(get("actions").hidden, true);
    const check = (id, value = true) => {
      const box=get(id);
      box.checked = value;
      box.onchange();
    };
    await get("links").onclick();
    check("reviewPrivate");
    assert.equal(get("actions").hidden,false);
    await get("recent").onclick();
    await get("panel").onclick();
    assert.deepEqual(calls, []);
    await get("links").onclick();
    assert.deepEqual(calls,[["inspect",42,"links"]]);
    check("select");
    assert.equal(get("send").disabled,true);
    await get("send").onclick();
    check("confirmPrivate");
    assert.equal(get("send").disabled,false);
    get("filter").oninput();
    assert.equal(get("send").disabled,true);
    check("confirmPrivate");
    tab.id++;
    await get("send").onclick();
    tab.id--;
    assert.equal(get("send").disabled,true);
    check("confirmPrivate");
    check("reviewPrivate",false);
    await get("send").onclick();
    assert.equal(get("review").hidden,true);
    assert.deepEqual(calls,[["inspect",42,"links"]]);
    check("reviewPrivate");
    await get("links").onclick();
    check("select");
    check("confirmPrivate");
    await get("send").onclick();
    assert.equal(get("confirmPrivate").checked,false);
    assert.equal(get("send").disabled,true);
    assert.deepEqual(calls,[["inspect",42,"links"],["inspect",42,"links"],"hello","batch"]);
  });
}

for (const browser of ["browser", "chrome"]) {
  test(browser + " menu installation and handoff keep links and media separate", async () => {
    let install, click;
    const menus = [], sent = [], badges = [];
    const api = {
      runtime: {
        onStartup: {addListener() {}}, onMessage: {addListener() {}},
        onInstalled: {addListener(callback) { install = callback; }},
        async sendNativeMessage(name, message) {
          assert.equal(name, host);
          if (message.action === "hello") return {ok:true,proto:2,caps:["batch"]};
          assert.equal(message.action,"batch");
          assert.equal(message.later,false);
          sent.push(...message.urls);
          return {ok:true};
        },
      },
      action:{async setBadgeText({text, tabId}) {assert.equal(tabId,42);badges.push(text);}},
      downloads:{onCreated:{addListener() {}}},
      contextMenus:{
        removeAll(...args) {
          menus.length = 0;
          if (browser === "browser") {
            assert.equal(args.length, 0);
            return Promise.resolve();
          }
          args[0]();
        },
        create(item) {menus.push(item);},
        onClicked:{addListener(callback) {click = callback;}},
      },
    };
    const context = vm.createContext({[browser]:api,URL,TextEncoder});
    for (const script of ["common.js","background.js"]) {
      vm.runInContext(fs.readFileSync(path.join(sources,script),"utf8"),context);
    }
    await install();
    await install();
    assert.equal(menus.length,4);
    const tab = {id:42,incognito:false};
    const urls = {pageUrl:"https://docs.test/index",linkUrl:"https://docs.test/file",srcUrl:"https://cdn.test/item"};
    for (const [type, key] of Object.entries({link:"linkUrl",page:"pageUrl",image:"srcUrl",audio:"srcUrl",video:"srcUrl"})) {
      const menu = menus.find(m => m.id !== "drift-links" && m.contexts.includes(type));
      assert.deepEqual([...menu.documentUrlPatterns],["http://*/*","https://*/*"]);
      const info = {...urls,menuItemId:menu.id};
      await click(info,{...tab,incognito:true});
      await click(info,{id:42});
      assert.equal(sent.length,0);
      await click(info,tab);
      assert.deepEqual(sent.splice(0),[urls[key]]);
      await click({...info,[key]:"blob:https://docs.test/unsupported"},tab);
      assert.deepEqual(sent,[]);
      assert.deepEqual(badges.splice(0),["✓","!"]);
    }
  });
}

test("manual login review shares an origin only for a non-private HTTPS link", () => {
  const context = vm.createContext({ URL, chrome: {} });
  vm.runInContext(fs.readFileSync(path.join(sources, "common.js"), "utf8"), context);
  const tab = {incognito:false, url:"https://site.test/private/path?account=123#p"};
  const link = "https://site.test/file.zip?version=1#download";
  const request = context.reviewRequest(tab, link, "Browser/1.0");
  assert.deepEqual({...request}, {
    action:"review", url:"https://site.test/file.zip?version=1",
    referer:"https://site.test/", user_agent:"Browser/1.0",
  });
  for (const bad of [undefined, {...tab,incognito:true}, {url:tab.url},
    {...tab,url:"https://name:secret@site.test/"}, {...tab,url:"file:///docs"}]) {
    assert.equal(context.reviewRequest(bad,link,"browser"), null);
  }
  for (const bad of ["https://site.test:8443/file.zip", "https://sub.site.test/path",
      "http://site.test/file", "https://name:pass@site.test/path", "https://site.test/video.m3u8"]) {
    assert.equal(context.reviewRequest(tab,bad,"browser"), null);
  }
  for (const bad of [undefined,"","a".repeat(513),"agent\r\nOther: header"]) {
    assert.equal(context.reviewRequest(tab,link,bad), null);
  }
});

for (const browser of ["browser", "chrome"]) {
  test(browser + " explains local media in the popup and panel without sending a download", async () => {
    const messages = [];
    let browserLocal = true;
    const api = {
      tabs: {async query() { return [{id:9, incognito:false, url:"https://media.test/"}]; }},
      storage: {local:{async get() { return {}; }}},
      scripting: {async executeScript({args:[mode]}) {
        return [{result:mode === "panel" ? {count:0, browserLocal} : {urls:[], pick:null, browserLocal}}];
      }},
      runtime: {async sendNativeMessage(_,request) {
        messages.push(request.action);
        return {ok:true, proto:2, caps:["check","reserve","finish"]};
      }},
    };
    const elements = new Map();
    const get = id => {
      if (!elements.has(id)) elements.set(id,{hidden:true,checked:false,value:"",
        replaceChildren() {}, addEventListener() {}});
      return elements.get(id);
    };
    const document = {getElementById:get, querySelector: s => get(s.slice(1))};
    const ctx = vm.createContext({[browser]:api, URL, TextEncoder, document});
    for (const script of ["common.js","popup.js"]) {
      vm.runInContext(fs.readFileSync(path.join(sources,script),"utf8"),ctx);
    }
    await new Promise(resolve => setImmediate(resolve));
    messages.length = 0;
    for (const mode of ["panel","media"]) {
      browserLocal = true;
      await get(mode).onclick();
      assert.match(get("status").textContent, /browser-only link.*download button/);
      assert.equal(get("review").hidden,true);
      browserLocal = false;
      await get(mode).onclick();
      assert.match(get("status").textContent, /^No (direct links|media) found/);
    }
    assert.deepEqual(messages,[]);
  });

  test(browser + " login review requires a current selection and a compatible host", async () => {
    const tab = {id: 7, incognito:false, url:"https://site.test/page?secret=private"};
    const link = "https://site.test/report.pdf";
    const messages = [];
    let supported = false;
    const api = {
      tabs: {async query() { return [{...tab}]; }},
      storage: {local:{async get() { return {}; }}},
      scripting: {async executeScript() { return [{result:[link]}]; }},
      runtime: {async sendNativeMessage(_,request) {
        if (request.action === "hello") {
          const caps = ["check","reserve","finish"];
          if (supported) caps.push("review");
          return {ok:true,proto:2,caps};
        }
        messages.push({...request});
        return {ok:true};
      }},
    };
    const elements = new Map();
    const element = () => ({hidden:true, checked:false, value:"",
      append() {}, replaceChildren() {}, addEventListener() {}});
    const get = id => {
      if (!elements.has(id)) elements.set(id,element());
      return elements.get(id);
    };
    const document = {getElementById:get, querySelector: s => get(s.slice(1)), createElement:element};
    const context = vm.createContext({[browser]:api, URL, TextEncoder, document, navigator:{userAgent:"Browser/1.0"}});
    for (const script of ["common.js","popup.js"]) {
      vm.runInContext(fs.readFileSync(path.join(sources,script),"utf8"),context);
    }
    await new Promise(resolve => setImmediate(resolve));
    await get("links").onclick();
    assert.equal(get("loginReview").hidden,true);
    get("select").checked = true;
    get("select").onchange();
    assert.equal(get("loginReview").hidden,false);
    await get("reviewLink").onclick();
    assert.deepEqual(messages,[]);
    supported = true;
    const original = tab.url;
    tab.url = "https://site.test/different";
    await get("reviewLink").onclick();
    assert.deepEqual(messages,[]);
    tab.url = original;
    await get("reviewLink").onclick();
    assert.deepEqual(messages,[{action:"review",url:link,referer:"https://site.test/",user_agent:"Browser/1.0"}]);
    assert.equal(get("loginReview").hidden,true);
  });
}

for (const browser of ["browser", "chrome"]) {
  test(browser + " context menu reviews one current non-private page and sends only chosen links", async () => {
    let click, message, reviewPage, now = 100;
    const opened = [], sent = [], scans = [];
    const tab = {id:42, windowId:7, incognito:false, url:"https://docs.test/page?private=1#start"};
    const info = {menuItemId:"drift-links", pageUrl:tab.url};
    const link = "https://docs.test/guide.pdf?token=fixture";
    const api = {
      runtime:{
        id:"test-extension",
        getURL: path => "chrome-extension://test-extension/" + path,
        onStartup:{addListener() {}},
        onMessage:{addListener(callback) {message = callback;}},
        async sendNativeMessage(name, request) {
          assert.equal(name, host);
          if (request.action === "hello") return {ok:true, proto:2, caps:["batch"]};
          sent.push(request);
          return {ok:true};
        },
      },
      downloads:{onCreated:{addListener() {}}},
      contextMenus:{onClicked:{addListener(callback) {click = callback;}}},
      action:{async setBadgeText() {assert.fail("unexpected badge");}},
      tabs:{
        async create({url, windowId}) {
          assert.equal(windowId, tab.windowId);
          reviewPage = url;
          opened.push(url);
        },
        async get(id) {assert.equal(id,tab.id); return {...tab};},
      },
      scripting:{
        async executeScript({target,args}) {
          scans.push([target.tabId,...args]);
          return [{result:[link,link+"#same","https://docs.test/other.zip","blob:ignored"]}];
        },
      },
    };
    const bg = vm.createContext({[browser]:api,URL,TextEncoder, Date:{now:()=>now},
      crypto:{randomUUID:()=>String(now)}, setTimeout(){}, clearTimeout(){}});
    const run = (script, context) => vm.runInContext(
      fs.readFileSync(path.join(sources,script+".js"),"utf8"),context
    );
    run("common",bg);
    run("background",bg);
    const receive = (changes = {}) => {
      let reply;
      message({type:"drift-link-review"},
        {id:api.runtime.id, url:reviewPage, frameId:0, tab:{incognito:false}, ...changes},
        value => {reply = value;});
      return reply;
    };
    api.runtime.sendMessage = async () => receive();
    await click(info,{...tab,incognito:true});
    await click(info,{...tab,incognito:undefined});
    await click(info,{...tab,url:"https://another.test/"});
    assert.deepEqual(opened,[]);
    await click(info,tab);
    now += 16000;
    assert.equal(receive(),undefined);
    await click(info,tab);
    assert.equal(opened.length,2);
    assert.equal(reviewPage, api.runtime.getURL("popup.html?links=" + now));
    for (const invalid of [{frameId:1},{tab:{incognito:true}},{id:"other"},{url:tab.url}]) {
      assert.equal(receive(invalid),undefined);
    }
    const elements = new Map();
    const element = () => ({hidden:true,checked:false,value:"",
      append(){},replaceChildren(){},addEventListener(){}});
    const get = id => {
      if (!elements.has(id)) elements.set(id,element());
      return elements.get(id);
    };
    const document = {body:{classList:{add(){}}},getElementById:get,
      querySelector:s=>get(s.slice(1)),createElement:element};
    const page = vm.createContext({[browser]:api,URL,TextEncoder,document,location:new URL(reviewPage)});
    run("common",page);
    run("popup",page);
    await new Promise(resolve=>setImmediate(resolve));
    assert.equal(receive(),undefined);
    assert.deepEqual(scans,[[42,"links"]]);
    assert.match(get("selection").textContent,/2 shown .* 0 selected/);
    assert.equal(get("send").disabled,true);
    assert.equal(get("rules").hidden,true);
    assert.deepEqual(sent,[]);
    get("types").value = "pdf";
    get("types").oninput();
    get("select").checked = get("later").checked = true;
    get("select").onchange();
    assert.match(get("selection").textContent,/1 shown .* 1 selected/);
    const original = tab.url;
    for (const changes of [{url:"https://docs.test/different"},{incognito:true}]) {
      Object.assign(tab,changes);
      await get("send").onclick();
      assert.deepEqual(sent,[]);
      Object.assign(tab,{url:original,incognito:false});
    }
    await get("send").onclick();
    assert.equal(sent.length,1);
    assert.deepEqual(JSON.parse(JSON.stringify(sent[0])), {action:"batch", urls:[link], later:true});
  });
}

test("bounded site patterns match the whole host before sharing a URL", async () => {
  const item = {url:"https://cdn-15.example.test/report.pdf"};
  const matches = ["example.test", "*.example.test", "cdn-??.example.*",
    "re:^cdn-[0-9]+\\.example\\.test$", "re:cdn-1?5\\.ex[a-z]*\\.test", "re:.*\\.test"];
  for (const includedSites of matches) {
    assert.deepEqual(await browserFixture("chrome", {item, rules:{includedSites}})(),
      ["check","reserve","cancel","start"], includedSites);
    assert.deepEqual(await browserFixture("browser", {item, rules:{excludedSites:includedSites}})(),
      [], includedSites);
  }
  for (const includedSites of ["cdn-?.example.*", "re:cdn-1+\\.example\\.test",
    "re:example\\.test", "re:.*\\.example", "re:.*\\.example\\.tes", "re:" + ".*".repeat(800) + "z"]) {
    assert.deepEqual(await browserFixture("browser", {item, rules:{includedSites}})(), [], includedSites);
  }
  for (const excludedSites of ["re:([a-z]+)+", "re:[z-a]", "re:[x", "re:^$", "a".repeat(4097)]) {
    assert.deepEqual(await browserFixture("chrome", {item, rules:{excludedSites}})(), []);
  }
});

for (const platform of ["chrome", "browser"]) {
  test(`${platform} opens the packaged confirmation page and returns either decision`, async () => {
    const html = fs.readFileSync(path.join(sources,"confirm.html"), "utf8");
    for (const id of ["keep-download", "drift"]) {
      const messages = [];
      let closed = false;
      const elements = Object.fromEntries([...html.matchAll(/id="([^"]+)"/g)].map(([,name]) =>
        [name, {disabled:true, focus(){ this.focused = true; }}]));
      const api = {runtime:{async sendMessage(request) {
        messages.push(request.type);
        if (request.type === "drift-confirm-preview") {
          return {label:download.url, expires:Date.now() + 20000};
        }
        messages.push(request.approved);
        return {ok:true};
      }}};
      const context = vm.createContext({
        ...elements,
        // Chromium exposes named elements on window when an API is absent.
        browser:{disabled:true}, [platform]:api,
        document:{querySelector:selector => elements[selector.slice(1)]},
        window:{addEventListener(){},close(){closed = true;}},
        setTimeout:()=>1,clearTimeout(){},
      });
      for (const [,script] of html.matchAll(/<script src="([^"]+)"/g)) {
        vm.runInContext(fs.readFileSync(path.join(sources,script),"utf8"), context);
      }
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(elements.target.textContent, download.url);
      assert.equal(elements["keep-download"].focused, true);
      assert.equal(elements[id].disabled, false);
      await elements[id].onclick();
      assert.deepEqual(messages, ["drift-confirm-preview","drift-confirm-choice",id === "drift"]);
      assert.equal(closed,true);
      assert.equal(elements[id].disabled,true);
    }
  });
}
