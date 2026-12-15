import next from "next";
import http from "node:http";
import { DatabaseSync } from "node:sqlite";
import { WebSocketServer } from "ws";
const revision = process.env.REVISION;
if (!/^r[12]$/.test(revision)) throw Error("missing fixture revision");
const app = next({ dev: false });
await app.prepare();
const render = app.getRequestHandler();
const db = new DatabaseSync("/tmp/kaien-orders-" + process.pid + ".db");
db.exec(`DROP TABLE IF EXISTS orders;
CREATE TABLE orders(customer INTEGER, amount INTEGER);
WITH RECURSIVE seq(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM seq WHERE i<65535)
INSERT INTO orders SELECT i%256,(i*17)%1000 FROM seq;
CREATE INDEX bycustomer ON orders(customer);`);
const query = db.prepare(
  "SELECT count(*) AS n,sum(amount) AS total FROM orders WHERE customer=?",
);
const server = http.createServer((req, res) => {
  const u = new URL(req.url, "http://app.test");
  function send(data) {
    res.writeHead(200, {
      "Content-Type": "application/json",
      "Cache-Control": "no-store",
    });
    res.end(JSON.stringify({ revision, ...data }));
  }
  if (u.pathname === "/version" || req.url === "/") return send({});
  const id = Number(u.searchParams.get("id"));
  if (!Number.isSafeInteger(id) || id < 0) {
    res.writeHead(400);
    return res.end();
  }
  if (u.pathname === "/api")
    return send({
      id,
      items: Array.from({ length: 32 }, (_, i) => ((id + i) * 17) % 1000),
    });
  if (u.pathname === "/db") return send({ id, ...query.get(id % 256) });
  if (u.pathname === "/hold") return setTimeout(() => send({ id }), 12000);
  return render(req, res);
});
const ws = new WebSocketServer({
  server,
  path: "/events",
  maxPayload: 128,
  perMessageDeflate: false,
});
ws.on("connection", (socket) =>
  socket.on("message", (data) => socket.send(revision + "-" + data)),
);
process.once("SIGTERM", () =>
  server.close(() => {
    db.close();
    process.exit(0);
  }),
);
server.listen(Number(process.env.PORT || 80), process.env.BIND || "0.0.0.0");
