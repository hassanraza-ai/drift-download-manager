"use strict";

const driftBrowser = globalThis.browser ?? globalThis.chrome;
const driftHost = "io.github.hassanraza_ai.drift";

function sendToDrift(message) {
  return driftBrowser.runtime.sendNativeMessage(driftHost, message);
}
