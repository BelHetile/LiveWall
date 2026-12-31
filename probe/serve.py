#!/usr/bin/env python3
# Answers in the place of github.com on a disposable Mac: the same addresses and redirects, but files from a folder.
import http.server
import os
import socket
import ssl
import sys
import threading
import time

site, log, chain, key = sys.argv[1:5]
RELEASES = "/BelHetile/LiveWall/releases"
ASSETS = "https://release-assets.githubusercontent.com"


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def note(self, code, size=0):
        with open(log, "a") as out:
            out.write("%s %s %s%s %s %s\n" % (time.strftime("%H:%M:%S"), self.command, self.headers.get("Host"), self.path, code, size))

    def empty(self, code, target=None):
        self.send_response(code)
        if target:
            self.send_header("Location", target)
        self.send_header("Content-Length", "0")
        self.end_headers()
        self.note(code)

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        with open(os.path.join(site, "latest")) as source:
            tag = source.read().strip()
        path = self.path.split("?")[0]
        name = os.path.basename(path)
        if path.startswith(RELEASES + "/latest/download/"):
            return self.empty(302, "https://github.com%s/download/%s/%s" % (RELEASES, tag, name))
        if path.startswith(RELEASES + "/download/"):
            return self.empty(302, "%s/%s/%s?sp=r" % (ASSETS, path.split("/")[-2], name))
        file = os.path.join(site, *[part for part in path.split("/") if part not in ("", "..")])
        if not os.path.isfile(file):
            return self.empty(404)
        with open(file, "rb") as source:
            data = source.read()
        slow = os.path.exists(os.path.join(site, "slow")) and file.endswith(".zip")
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        sent = 0
        if self.command == "GET":
            try:
                while sent < len(data):
                    part = data[sent:sent + (65536 if slow else 1 << 20)]
                    self.wfile.write(part)
                    sent += len(part)
                    if slow:
                        time.sleep(0.3)
            except OSError:
                pass
        self.note(200, sent)

    def log_message(self, *_):
        pass


class Six(http.server.ThreadingHTTPServer):
    address_family = socket.AF_INET6


context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(chain, key)
servers = [http.server.ThreadingHTTPServer(("127.0.0.1", 443), Handler), Six(("::1", 443), Handler)]
for server in servers:
    server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
print("serving", flush=True)
threading.Event().wait()
