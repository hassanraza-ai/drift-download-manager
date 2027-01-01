// Invoked by login_probe.py with its temporary loopback certificate.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const { createHash } = require("node:crypto");
const http2 = require("node:http2");
const { execFile } = require("node:child_process");
const { once } = require("node:events");
const run = require("node:util").promisify(execFile);

async function main() {
  const binary = process.argv[2];
  const data = Buffer.alloc(5 * 1024 * 1024 + 39);
  for (let i = 0; i < data.length; i++) data[i] = (i ^ (i >> 9) ^ (i >> 17)) & 255;
  const digest = createHash("sha256").update(data).digest("hex");
  const server = http2.createSecureServer({
    key: fs.readFileSync("server.key"),
    cert: fs.readFileSync("server.pem"),
    allowHTTP1: true
  });
  const requests = [];
  const sessions = new Set();
  server.on("session", session => {
    sessions.add(session);
    session.on("close", () => sessions.delete(session));
  });
  server.on("request", (req, res) => {
    const h2 = req.httpVersionMajor === 2;
    const mode = req.url.slice(1).split("?")[0];
    const span = req.headers.range;
    requests.push({h2, mode, span});
    if (h2) req.stream.on("error", () => {});
    if (mode === "forbidden") {
      res.writeHead(403);
      return res.end();
    }
    if (h2 && mode === "required") {
      return req.stream.close(http2.constants.NGHTTP2_HTTP_1_1_REQUIRED);
    }
    assert.equal(req.headers["user-agent"], "drift-protocol-test");
    assert.equal(req.headers["accept-encoding"], "identity");
    res.setHeader("ETag", '"fixture"');
    if (span) {
      const [start,end] = span.slice(6).split("-").map(Number);
      assert(start >= 0 && end < data.length && end >= start);
      const advertised = mode === "malformed" && h2 && span !== "bytes=0-0" ? start+1 : start;
      res.setHeader("Content-Range", "bytes " + advertised + "-" + end + "/" + data.length);
      res.setHeader("Content-Length", end - start + 1);
      res.writeHead(206);
      return res.end(data.subarray(start,end+1));
    }
    res.setHeader("Content-Length", data.length);
    res.writeHead(200);
    res.end(data);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  try {
    for (const mode of ["normal", "required", "malformed", "forbidden"]) {
      requests.length = 0;
      const url = "https://127.0.0.1:" + server.address().port + "/" + mode + "?secret-fixture";
      const name = mode + ".bin";
      const args = ["add", url, "--checksum", "sha256:" + digest, "--user-agent", "drift-protocol-test",
        "--name", name, "--folder", ".", "--connections", "2"];
      const result = await run(binary, args, {timeout: 25000}).catch(e => ({code:e.code,stderr:e.stderr,stdout:e.stdout}));
      assert(!String(result.stdout+result.stderr).includes("secret-fixture"));
      assert(requests[0]?.h2, "The first request must negotiate h2");
      if (mode === "forbidden") {
        assert.equal(result.code,5);
        assert(!fs.existsSync(name));
        assert.equal(requests.length,1);
      } else {
        assert.equal(result.code,undefined,mode+" "+result.stderr);
        assert(fs.readFileSync(name).equals(data));
        const h1 = requests.filter(r => !r.h2);
        if (mode === "normal") {
          assert.equal(h1.length,0);
          assert(requests.length >= 3);
        } else if (mode === "required") {
          assert(h1.length >= 3);
          assert(requests.slice(1).every(r => !r.h2));
        } else {
          assert.equal(h1.length,1);
          assert.equal(h1[0].span,undefined);
        }
      }
      console.log("Verified",mode,"HTTP protocol sequence",requests.map(r=>r.h2?"h2":"h1").join(","));
    }
  } finally {
    for (const session of sessions) session.destroy();
    server.close();
  }
}

main().catch(e => {console.error(e); process.exitCode = 1;});
