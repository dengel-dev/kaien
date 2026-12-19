#!/usr/bin/env node
import { constants, closeSync, fstatSync, openSync, readFileSync } from 'node:fs';
import { X509Certificate } from 'node:crypto';
import { request } from 'node:https';
import { createInterface } from 'node:readline';
import { checkServerIdentity } from 'node:tls';
import { once } from 'node:events';

const usage = 'Usage: kaien-mcp /absolute/path/default.crt /absolute/path/agent.token';
const args = process.argv.slice(2);
if (args.length === 1 && ['--help', '-h', '--version'].includes(args[0])) {
  console.log(args[0] === '--version' ? 'kaien-mcp 0.12.0' : usage);
  process.exit(0);
}
if (args.length !== 2) {
  console.error(usage);
  process.exit(2);
}

function readToken(path) {
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.uid !== process.getuid() || (stat.mode & 0o077) || stat.size > 4096) {
      throw new Error('unsafe credentials');
    }
    const token = readFileSync(fd, 'utf8').trim();
    if (!/^kaien_agent_[A-Za-z0-9_-]+$/.test(token)) throw new Error('invalid credentials');
    return token;
  } finally {
    closeSync(fd);
  }
}

async function* events(stream) {
  let kind = '', data = [];
  for await (const line of createInterface({input: stream, crlfDelay: Infinity})) {
    if (!line) {
      if (data.length) yield [kind, data.join('\n')];
      kind = '';
      data = [];
    } else if (line.startsWith('event:')) kind = line.slice(6).trim();
    else if (line.startsWith('data:')) data.push(line.slice(5).trimStart());
  }
}

// Never echo credentials, requests or server-supplied errors to the client.
function abort() {
  console.error('Kaien MCP connection failed. Check the SSH tunnel, certificate, token file (0600) and listener.');
  process.exit(1);
}

async function main() {
  const ca = readFileSync(args[0]);
  const pin = new X509Certificate(ca).raw;
  const token = readToken(args[1]);
  const send = async (path, body) => {
    const headers = {Authorization: 'Bearer ' + token};
    if (body === undefined) headers.Accept = 'text/event-stream';
    else headers['Content-Type'] = 'application/json';
    const req = request({
      hostname: '127.0.0.1', port: 17800, agent: false, ca, allowPartialTrustChain: true,
      path, method: body === undefined ? 'GET' : 'POST', headers,
      checkServerIdentity: (host, peer) => checkServerIdentity(host, peer) ||
        (peer.raw.equals(pin) ? undefined : new Error('certificate mismatch'))
    });
    req.setTimeout(30000, () => req.destroy(new Error('timeout')));
    const response = once(req, 'response');
    req.end(body);
    return (await response)[0];
  };

  const stream = await send('/mcp/sse');
  if (stream.statusCode !== 200 || stream.headers['content-type']?.split(';')[0] !== 'text/event-stream') abort();
  stream.on('error', abort);
  const messages = events(stream);
  const [kind, endpoint] = (await messages.next()).value;
  if (kind !== 'endpoint' || !/^\/mcp\/message\?sessionId=[0-9a-f-]{36}$/.test(endpoint)) abort();
  stream.setTimeout(0);
  async function forward() {
    for await (const [type, body] of messages) {
      if (type !== 'message') continue;
      if (!process.stdout.write(JSON.stringify(JSON.parse(body)) + '\n')) await once(process.stdout, 'drain');
    }
    abort();
  }
  forward().catch(abort);
  for await (const line of createInterface({input: process.stdin, crlfDelay: Infinity})) {
    const response = await send(endpoint, JSON.stringify(JSON.parse(line)));
    if (![200, 202, 204].includes(response.statusCode)) abort();
    response.resume();
    await once(response, 'end');
  }
  process.exit(0);
}
main().catch(abort);
