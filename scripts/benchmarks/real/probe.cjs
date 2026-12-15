#!/usr/bin/env node
// Run only on the private load generator. Never disable certificate checks.
const WebSocket = require("ws"),
  http = require("node:http"),
  https = require("node:https"),
  fs = require("node:fs");
const { performance: clock } = require("node:perf_hooks");
const local = process.argv[2] === "--local";
if (!local && process.argv[2] !== "10.213.88.31") throw Error("wrong server");
const transport = local ? http : https;
const opts = local
  ? {}
  : {
      ca: fs.readFileSync("default.crt"),
      servername: "app.test",
      minVersion: "TLSv1.3",
      lookup: (name, options, cb) =>
        cb(
          null,
          options.all
            ? [{ address: "10.213.88.31", family: 4 }]
            : "10.213.88.31",
          4,
        ),
    };
const base = local ? "http://127.0.0.1:19538" : "https://app.test";
const agent = new transport.Agent({ ...opts, maxSockets: 32, keepAlive: true });
function get(path, timeout = 3000) {
  return new Promise((resolve, reject) => {
    const req = transport.get(base + path, { agent, ...opts }, (res) => {
      let data = "";
      res.on("data", (x) => {
        data += x;
        if (data.length > 100000) req.destroy(Error("oversize"));
      });
      res.on("error", reject);
      res.on("end", () =>
        res.statusCode === 200
          ? resolve(data)
          : reject(Error(String(res.statusCode))),
      );
    });
    const timer = setTimeout(() => req.destroy(Error("timeout")), timeout);
    req.once("close", () => clearTimeout(timer));
    req.on("error", reject);
  });
}
function connect() {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(base.replace("http", "ws") + "/events", {
      ...opts,
      handshakeTimeout: 3000,
      perMessageDeflate: false,
    });
    ws.on("error", reject);
    ws.once("open", () => {
      const pending = new Map();
      ws.on("message", (b) => {
        const [rev, id] = b.toString().split("-");
        pending.get(id)?.(rev);
      });
      ws.once("close", () => {
        for (const finish of pending.values()) finish(null);
      });
      resolve({
        close: () => ws.terminate(),
        send: (id) =>
          new Promise((done) => {
            if (ws.readyState !== WebSocket.OPEN) return done(null);
            const finish = (value) => {
              clearTimeout(timer);
              pending.delete(String(id));
              done(value);
            };
            const timer = setTimeout(() => finish(null), 3000);
            pending.set(String(id), finish);
            ws.send(String(id));
          }),
      });
    });
  });
}
function validate(kind, id, body) {
  if (kind === "ssr") return body.includes('data-proof="r1-' + id + '"');
  const obj = JSON.parse(body);
  if (obj.revision !== "r1" || obj.id !== id) return false;
  if (kind === "api")
    return (
      obj.items?.length === 32 &&
      obj.items.every((v, i) => v === ((id + i) * 17) % 1000)
    );
  let total = 0;
  for (let i = id % 256; i < 65536; i += 256) total += (i * 17) % 1000;
  return obj.n === 256 && obj.total === total;
}
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function measure(kind, trial, secs) {
  const rate = { ssr: 40, api: 300, db: 200, ws: 100 }[kind];
  if (!rate || ![1, 3].includes(secs)) throw Error("bad trial");
  const ws = kind === "ws" ? await connect().catch(() => null) : null;
  const lat = [],
    jobs = [];
  const start = clock.now();
  let active = 0,
    missed = 0;
  for (let i = 0; i < rate * secs; i++) {
    const due = start + (i * 1000) / rate,
      id = 100000 * (trial + 1) + i;
    while (clock.now() < due)
      await pause(Math.max(1, Math.ceil(due - clock.now())));
    if (active >= 32) {
      missed++;
      continue;
    }
    active++;
    jobs.push(
      (async () => {
        try {
          const valid =
            kind === "ws"
              ? (await ws?.send(id)) === "r1"
              : validate(
                  kind,
                  id,
                  await get((kind === "ssr" ? "/" : "/" + kind) + "?id=" + id),
                );
          if (valid) lat.push(Math.round(1000 * (clock.now() - due)));
        } catch {
        } finally {
          active--;
        }
      })(),
    );
  }
  await pause(Math.max(0, start + secs * 1000 - clock.now()));
  await Promise.all(jobs);
  ws?.close();
  lat.sort((a, b) => a - b);
  const pct = (p) => lat[Math.ceil((lat.length * p) / 100) - 1] ?? null;
  return {
    kind,
    trial,
    rate,
    secs,
    elapsed_ms: clock.now() - start,
    scheduled: rate * secs,
    valid: lat.length,
    errors: rate * secs - lat.length,
    missed,
    p50_us: pct(50),
    p95_us: pct(95),
    p99_us: pct(99),
  };
}
async function main() {
  const lines = require("node:readline").createInterface({
    input: process.stdin,
  });
  console.log("ready");
  let held;
  for await (const line of lines) {
    const [kind, t, d] = line.split(" ");
    if (kind === "hold") {
      const ws = await connect();
      if ((await ws.send(1)) !== "r1") throw Error("baseline");
      held = { ws, body: get("/hold?id=1", 20000).catch(() => null) };
      await pause(250);
      console.log("holding");
    } else if (kind === "check") {
      const old = await held.ws.send(2);
      held.ws.close();
      const body = await held.body;
      const fresh = await connect();
      const next = await fresh.send(3);
      fresh.close();
      console.log(
        JSON.stringify({ old, next, held: body && JSON.parse(body).revision }),
      );
    } else
      console.log(JSON.stringify(await measure(kind, Number(t), Number(d))));
  }
  agent.destroy();
}
main().catch((e) => {
  console.error(e.message);
  process.exit(1);
});
