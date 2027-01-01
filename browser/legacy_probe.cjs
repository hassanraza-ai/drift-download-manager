// The download event is synthetic. Every native message goes to the shipped host.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const {execFileSync} = require("node:child_process");
const [host, url] = process.argv.slice(2);
const actions = [];
const store = {};
const event = {addListener() {}};
const item = {id:1, url, danger:"safe", state:"in_progress", mime:"text/plain"};
const context = vm.createContext({URL, chrome:{
  runtime: {
    onStartup:event, onMessage:event,
    async sendNativeMessage(name, message) {
      assert.equal(name,"io.github.hassanraza_ai.drift");
      actions.push(message.action);
      const body = Buffer.from(JSON.stringify(message));
      const header = Buffer.alloc(4);
      header.writeUInt32LE(body.length);
      const output = execFileSync(host, ["--native-messaging"], {
        input:Buffer.concat([header, body]), timeout:10000, maxBuffer:16388,
      });
      assert.equal(output.readUInt32LE(),output.length - 4);
      return JSON.parse(output.subarray(4));
    },
  },
  storage:{local:{
    get:async () => ({...store}),
    set:async patch => Object.assign(store,patch),
    remove:async key => { delete store[key]; },
  }},
  downloads:{
    onCreated:event,
    search:async () => [{...item}],
    cancel:async () => {
      actions.push("cancel");
      item.state = "interrupted";
    },
  },
}});
for (const file of ["common.js","background.js"]) {
  vm.runInContext(fs.readFileSync(path.join(__dirname,"extension",file),"utf8"),context);
}
async function main() {
  await assert.rejects(context.requireActions("batch"), /Update the Drift native host/);
  // A missing privacy flag and a private event must both leave the
  // download in the browser without contacting even a legacy native host.
  await context.capture({...item});
  await context.capture({...item, incognito:true});
  assert.deepEqual(actions,["hello","ping"]);
  item.incognito = false;
  await context.capture(item);
  assert.deepEqual(actions,["hello","ping","hello","ping","check","reserve","cancel","finish"]);
  assert.deepEqual(store, {});
}
main().catch(error => { console.error(error); process.exitCode=1; });
