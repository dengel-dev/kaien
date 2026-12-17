#!/usr/bin/env python3
"""Bridge stdio to Kaien 0.9's SSE transport through a loopback SSH tunnel."""
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import re
import ssl
import stat
import sys
import threading

if len(sys.argv) != 3:
    sys.exit("Usage: preview-mcp.py /absolute/path/default.crt /absolute/path/agent.token")
cert, token = map(Path, sys.argv[1:])
meta = token.lstat()
if (not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.getuid()
        or meta.st_mode & 0o077):
    sys.exit("Use a private token file owned by this user (chmod 600)")
auth = token.read_text().strip()
if not re.fullmatch(r"kaien_agent_[A-Za-z0-9_-]+", auth):
    sys.exit("Expected one Kaien agent token")
headers = {"Authorization": "Bearer " + auth}
context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
context.load_verify_locations(cafile=str(cert))
context.verify_flags |= ssl.VERIFY_X509_PARTIAL_CHAIN


def connect(timeout):
    client = HTTPSConnection("127.0.0.1", 17800, context=context, timeout=timeout)
    client.connect()
    if client.sock.getpeercert(binary_form=True) != ssl.PEM_cert_to_DER_cert(cert.read_text()):
        sys.exit("Unexpected MCP listener certificate")
    return client


def events(response):
    event, data = "", []
    for line in response:
        line = line.decode().rstrip("\r\n")
        if not line:
            if data:
                yield event, "\n".join(data)
            event, data = "", []
        elif line.startswith("event:"):
            event = line[6:].strip()
        elif line.startswith("data:"):
            data.append(line[5:].lstrip())


def forward(messages):
    try:
        for event, body in messages:
            if event == "message":
                print(json.dumps(json.loads(body)), flush=True)
    finally:
        # A dead SSE connection cannot be reused for a new session.
        os._exit(1)


stream = connect(15)
stream.request("GET", "/mcp/sse", headers={**headers, "Accept": "text/event-stream"})
resp = stream.getresponse()
if resp.status != 200 or resp.headers.get_content_type() != "text/event-stream":
    sys.exit(f"MCP handshake failed ({resp.status})")
messages = events(resp)
kind, path = next(messages)
if kind != "endpoint" or not re.fullmatch(r"/mcp/message\?sessionId=[0-9a-f-]{36}", path):
    sys.exit("Unexpected Kaien session endpoint")
stream.sock.settimeout(None)
threading.Thread(target=forward, args=(messages,), daemon=True).start()
with_client = connect(30)
for line in sys.stdin.buffer:
    with_client.request("POST", path, line, {**headers, "Content-Type": "application/json"})
    answer = with_client.getresponse()
    answer.read()
    if answer.status not in (200, 202, 204):
        sys.exit(f"MCP message rejected ({answer.status})")
