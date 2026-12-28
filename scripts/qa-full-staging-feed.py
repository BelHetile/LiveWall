#!/usr/bin/env python3
"""Bounded, exact loopback responder for an already prepared staging fixture.

No app launch, install, process stop, profile lookup, key access or download.
Only the two hash-verified generated artifacts may be served.
"""
from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
import pathlib
import re
import stat
import threading
import time
import xml.etree.ElementTree as ET

from sparkle_target_digest import validate_appcast_target_fields

PREFIX = "livewall-updater-qa."
BASE = pathlib.Path("/private/tmp")
SP = "{http://www.andymatuschak.org/xml-namespaces/sparkle}"
LW = "{https://github.com/BelHetile/LiveWall/xml-namespaces/livewall}"


def need(ok: bool, message: str) -> None:
    if not ok:
        raise ValueError(message)


def owned_directory(path: pathlib.Path) -> os.stat_result:
    meta = path.lstat()
    need(path.resolve(strict=True) == path and stat.S_ISDIR(meta.st_mode)
         and meta.st_uid == os.geteuid() and stat.S_IMODE(meta.st_mode) == 0o700,
         "Fixture directory is not canonical owner-only")
    return meta


def owned_bytes(path: pathlib.Path, limit: int) -> bytes:
    meta = path.lstat()
    need(path.resolve(strict=True) == path and stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1
         and meta.st_uid == os.geteuid() and stat.S_IMODE(meta.st_mode) == 0o600
         and 0 < meta.st_size <= limit, "Unsafe fixture file")
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as handle:
        opened = os.fstat(handle.fileno())
        need((meta.st_dev, meta.st_ino) == (opened.st_dev, opened.st_ino), "Fixture inode changed")
        data = handle.read(limit + 1)
        after = os.fstat(handle.fileno())
        named = path.lstat()
    need(len(data) == meta.st_size and len(data) <= limit
         and (meta.st_dev, meta.st_ino, meta.st_mtime_ns, meta.st_size)
         == (after.st_dev, after.st_ino, after.st_mtime_ns, after.st_size)
         == (named.st_dev, named.st_ino, named.st_mtime_ns, named.st_size), "Fixture changed while reading")
    return data


def unique(pairs: list[tuple[str, object]]) -> dict[str, object]:
    out: dict[str, object] = {}
    for key, value in pairs:
        need(key not in out, "Duplicate fixture field")
        out[key] = value
    return out


def parse(data: bytes, keys: set[str]) -> dict[str, object]:
    value = json.loads(data, object_pairs_hook=unique)
    need(type(value) is dict and value.keys() == keys, "Fixture schema mismatch")
    return value


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def valid_hex(value: object, size: int) -> bool:
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{" + str(size) + r"}", value) is not None


def load(root: pathlib.Path) -> tuple[int, dict[str, tuple[str, bytes]]]:
    need(root.parent == BASE and re.fullmatch(PREFIX.replace(".", r"\.") + r"[0-9a-f]{32}", root.name) is not None,
         "Expected exact disposable staging root")
    nonce = root.name.removeprefix(PREFIX)
    r, d, s = (owned_directory(p) for p in (root, root / "data", root / "sources"))
    owned_directory(root / "feed")
    need(not os.path.lexists(root / "ephemeral-key"), "Fixture signer must not remain")
    marker_bytes = owned_bytes(root / ".livewall-staging.json", 4096)
    fields = {"protocol", "nonce", "bundle_id", "feed", "public_key", "data", "socket", "sources", "root_dev",
              "root_ino", "data_dev", "data_ino", "sources_dev", "sources_ino", "from_build", "target_build"}
    marker = parse(marker_bytes, fields)
    need(marker["protocol"] == 2 and marker["nonce"] == nonce
         and marker["bundle_id"] == "io.github.belhetile.livewall.qa.updater." + nonce
         and (marker["data"], marker["socket"], marker["sources"]) == ("data", "ipc.sock", "sources")
         and (marker["root_dev"], marker["root_ino"]) == (r.st_dev, r.st_ino)
         and (marker["data_dev"], marker["data_ino"]) == (d.st_dev, d.st_ino)
         and (marker["sources_dev"], marker["sources_ino"]) == (s.st_dev, s.st_ino)
         and (marker["from_build"], marker["target_build"]) == (9001, 9002), "Fixture identity mismatch")
    match = re.fullmatch(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/appcast\.xml", str(marker["feed"]))
    need(match is not None and 1 <= int(match.group(1)) <= 65535, "Expected canonical numeric loopback feed")
    port = int(match.group(1))
    evidence = parse(owned_bytes(root / "offer-evidence.json", 4096),
                     {"protocol", "marker_sha256", "appcast_sha256", "archive_sha256", "from_build", "target_build",
                      "old_cdhash", "old_sha256", "target_cdhash", "target_sha256"})
    need(evidence["protocol"] == 2 and evidence["marker_sha256"] == digest(marker_bytes)
         and (evidence["from_build"], evidence["target_build"]) == (9001, 9002)
         and all(valid_hex(evidence[key], length) for key, length in (("old_cdhash", 40), ("target_cdhash", 40),
                 ("old_sha256", 64), ("target_sha256", 64), ("appcast_sha256", 64), ("archive_sha256", 64)))
         and evidence["old_cdhash"] != evidence["target_cdhash"] and evidence["old_sha256"] != evidence["target_sha256"],
         "Missing distinct signed package evidence")
    xml = owned_bytes(root / "feed" / "appcast.xml", 128 * 1024)
    archive = owned_bytes(root / "feed" / "update.zip", 128 * 1024 * 1024)
    need(digest(xml) == evidence["appcast_sha256"] and digest(archive) == evidence["archive_sha256"],
         "Previously verified signed fixture artifacts changed")
    tree = ET.fromstring(xml)
    # Use the same strict reserved-namespace policy as the signed appcast
    # builder. A first-match lookup would accept a duplicate/conflicting or
    # misplaced digest even if the fixture evidence contained the first one.
    proofs = validate_appcast_target_fields(tree)
    need(proofs == [{"bundleCDHash": evidence["target_cdhash"],
                     "executableSHA256": evidence["target_sha256"]}], "Feed target proof mismatch")
    channel = tree.find("channel")
    need(channel is not None and channel.findtext(SP + "bundleIdentifier") == marker["bundle_id"], "Feed identity mismatch")
    items = channel.findall("item")
    need(len(items) == 1, "Expected single signed fixture offer")
    item = items[0]
    descriptions = item.findall("description")
    need(not descriptions or (len(descriptions) == 1 and descriptions[0].attrib == {SP + "format": "plain-text"}
         and len(descriptions[0]) == 0 and descriptions[0].text == "Disposable local full-product staging fixture."),
         "Fixture description must use exact Sparkle plain-text format")
    enclosure = item.find("enclosure")
    need(item.findtext(SP + "version") == "9002" and enclosure is not None
         and enclosure.get("url") == f"http://127.0.0.1:{port}/update.zip"
         and enclosure.get("length") == str(len(archive)) and bool(enclosure.get(SP + "edSignature")), "Feed target proof mismatch")
    return port, {"/appcast.xml": ("application/rss+xml", xml), "/update.zip": ("application/zip", archive)}


def serve(port: int, artifacts: dict[str, tuple[str, bytes]], seconds: int) -> None:
    # Bound server lifetime, concurrent request count and per-socket time.
    maximum = 64
    lock = threading.Lock()
    requests = 0

    class Handler(http.server.BaseHTTPRequestHandler):
        def setup(self):
            super().setup()
            self.connection.settimeout(4)

        def log_message(self, *_):
            pass

        def send_artifact(self, head: bool) -> None:
            nonlocal requests
            with lock:
                requests += 1
                allowed = requests <= maximum
            item = artifacts.get(self.path) if allowed and self.client_address[0] == "127.0.0.1" else None
            status = 200 if item is not None else (404 if allowed else 503)
            self.send_response(status)
            self.send_header("Connection", "close")
            self.send_header("Content-Type", item[0] if item else "text/plain")
            self.send_header("Content-Length", str(len(item[1]) if item else 0))
            self.end_headers()
            print(f"fixture {'HEAD' if head else 'GET'} {self.path if item else 'refused'} {status}", flush=True)
            if item and not head:
                self.wfile.write(item[1])

        def do_GET(self):
            self.send_artifact(False)

        def do_HEAD(self):
            self.send_artifact(True)

    class Server(http.server.ThreadingHTTPServer):
        daemon_threads = True
        allow_reuse_address = False

    with Server(("127.0.0.1", port), Handler) as server:
        server.timeout = 0.25
        deadline = time.monotonic() + seconds
        print(f"Exact fixture loopback listening; bounded {seconds}s, no app launch.", flush=True)
        while time.monotonic() < deadline:
            with lock:
                if requests >= maximum:
                    break
            server.handle_request()
    print("Fixture loopback closed.", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--verify", action="store_true", help="read-only fixture integrity check; do not bind")
    modes.add_argument("--serve", action="store_true", help="explicit bounded loopback server; no app launch")
    parser.add_argument("root", type=pathlib.Path)
    parser.add_argument("--seconds", type=int, default=240)
    args = parser.parse_args()
    need(10 <= args.seconds <= 240, "Expected bounded 10–240 second window")
    port, artifacts = load(args.root)
    print("Exact previously signed fixture artifacts verified.", flush=True)
    if args.serve:
        serve(port, artifacts, args.seconds)


if __name__ == "__main__":
    main()
