from http.server import BaseHTTPRequestHandler, HTTPServer
from os import getenv

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"kaien-python-ready\n")

HTTPServer(("0.0.0.0", int(getenv("PORT", "8080"))), Handler).serve_forever()
