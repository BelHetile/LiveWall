#!/usr/bin/env python3
"""Bounded, exact loopback responder for an already prepared staging fixture.

No app launch, install, process stop, profile lookup, key access or download.
Only the two hash-verified generated artifacts may be served.
"""
from __future__ import annotations

import argparse
import base64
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
from typing import Callable

from sparkle_target_digest import validate_appcast_target_fields, validate_publisher_appcast

PREFIX = "livewall-updater-qa."
BASE = pathlib.Path("/private/tmp")
SP = "{http://www.andymatuschak.org/xml-namespaces/sparkle}"
LW = "{https://github.com/BelHetile/LiveWall/xml-namespaces/livewall}"
FRESH_POLICY = "fresh-archive-v1"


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


def parse_marker(data: bytes, keys: set[str]) -> tuple[dict[str, object], bool]:
    value = json.loads(data, object_pairs_hook=unique)
    need(type(value) is dict, "Fixture schema mismatch")
    if value.keys() == keys:
        return value, False
    need(value.keys() == keys | {"offer_policy"} and value["offer_policy"] == FRESH_POLICY,
         "Unknown staging offer policy or marker schema")
    return value, True


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def valid_hex(value: object, size: int) -> bool:
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{" + str(size) + r"}", value) is not None


def parse_fresh_xml(xml: bytes) -> ET.Element:
    # The generated feed is UTF-8. Parse that decoded text, not an alternate
    # encoding selected by an XML declaration. No DTD/entity expansion.
    try:
        text = xml.decode("utf-8", errors="strict")
    except UnicodeDecodeError as error:
        raise ValueError("Fresh fixture feed must be UTF-8") from error
    upper = text.upper()
    need("\x00" not in text and "<!DOCTYPE" not in upper and "<!ENTITY" not in upper,
         "Fresh fixture feed cannot contain a DTD or entity declaration")
    return ET.fromstring(text)


def validate_fresh_appcast(tree: ET.Element, marker: dict[str, object],
                           evidence: dict[str, object], archive_size: int, port: int) -> None:
    """Canonical generated fixture only; no claim to authenticate raw signatures here."""
    validate_publisher_appcast(
        tree, {"bundleCDHash": evidence["target_cdhash"], "executableSHA256": evidence["target_sha256"]},
        evidence["archive_sha256"], archive_size)
    # The native parser transforms XML into properties. Reject extra/aliased
    # raw fields before serving, then the native fresh guard checks the parsed
    # and signed properties and Sparkle authenticates the actual download.
    def container(node: ET.Element, tags: list[str], attrs: dict[str, str]) -> None:
        need(node.attrib == attrs and [child.tag for child in node] == tags
             and not (node.text or "").strip() and all(not (child.tail or "").strip() for child in node),
             "Fresh fixture XML shape mismatch")

    def leaf(node: ET.Element, content: str, attrs: dict[str, str] | None = None) -> None:
        need(not len(node) and node.attrib == (attrs or {}) and node.text == content,
             "Fresh fixture XML leaf mismatch")

    container(tree, ["channel"], {"version": "2.0"})
    channel = tree[0]
    container(channel, ["title", SP + "bundleIdentifier", "item"], {})
    leaf(channel[0], "Isolated full-product staging")
    leaf(channel[1], str(marker["bundle_id"]))
    item = channel[2]
    container(item, ["title", SP + "version", SP + "shortVersionString", "description",
                     LW + "bundleCDHash", LW + "executableSHA256", LW + "archiveSHA256", "enclosure"], {})
    leaf(item[0], "Staging fixture 9002")
    leaf(item[1], "9002")
    leaf(item[2], "9.0.2")
    leaf(item[3], "Disposable local full-product staging fixture.", {SP + "format": "plain-text"})
    # The shared publisher validator already checks the exact three digest
    # leaves and one canonical enclosure with Ed25519 signature/length/type.
    need(item[-1].get("url") == f"http://127.0.0.1:{port}/update.zip",
         "Fresh fixture archive URL mismatch")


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
    marker, fresh = parse_marker(marker_bytes, fields)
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
    if fresh:
        public_key = marker["public_key"]
        need(isinstance(public_key, str) and len(public_key) == 44, "Invalid fresh fixture public key")
        try:
            raw_key = base64.b64decode(public_key, validate=True)
        except (ValueError, UnicodeError) as error:
            raise ValueError("Invalid fresh fixture public key") from error
        need(len(raw_key) == 32 and any(raw_key) and base64.b64encode(raw_key).decode("ascii") == public_key,
             "Invalid fresh fixture public key")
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
    tree = parse_fresh_xml(xml) if fresh else ET.fromstring(xml)
    # Use the same strict reserved-namespace policy as the signed appcast
    # builder. A first-match lookup would accept a duplicate/conflicting or
    # misplaced digest even if the fixture evidence contained the first one.
    if fresh:
        validate_fresh_appcast(tree, marker, evidence, len(archive), port)
    else:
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


MAX_CONNECTIONS = 64
MAX_ACTIVE_CONNECTIONS = 4
SOCKET_TIMEOUT = 4
SLOW_ZIP_SECONDS = 30
ZIP_CHUNK_BYTES = 128 * 1024
ROUTES = {"/appcast.xml", "/update.zip"}


class ConnectionBudget:
    """Count accepted sockets before reading headers or starting any thread."""

    def __init__(self, max_connections: int = MAX_CONNECTIONS, max_active: int = MAX_ACTIVE_CONNECTIONS):
        need(type(max_connections) is int and type(max_active) is int
             and 1 <= max_active <= min(max_connections, MAX_ACTIVE_CONNECTIONS)
             and max_connections <= MAX_CONNECTIONS, "Invalid connection budget")
        self.maximum = max_connections
        self.concurrent = max_active
        self._lock = threading.Lock()
        self._accepted = 0
        self._active = 0

    def try_acquire(self, client_address: str) -> bool:
        with self._lock:
            if self._accepted >= self.maximum:
                return False
            # Rejected/partial requests still consume the finite accepted-socket
            # budget, but cannot create or consume an active handler.
            self._accepted += 1
            if client_address != "127.0.0.1" or self._active >= self.concurrent:
                return False
            self._active += 1
            return True

    def release(self) -> None:
        with self._lock:
            need(self._active > 0, "Connection budget release without admission")
            self._active -= 1

    def snapshot(self) -> tuple[int, int]:
        with self._lock:
            return self._accepted, self._active

    def exhausted(self) -> bool:
        with self._lock:
            return self._accepted >= self.maximum


def exact_route(artifacts: dict[str, tuple[str, bytes]], path: str) -> tuple[str, bytes] | None:
    return artifacts.get(path) if path in ROUTES else None


def write_body(writer, data: bytes, *, slow: bool, deadline: float,
               stopped: Callable[[], bool], now=time.monotonic, sleep=time.sleep,
               chunk_size: int = ZIP_CHUNK_BYTES) -> bool:
    """Bounded immutable body transmission; false means incomplete, never retry.

    Only the explicitly selected ZIP gets fixed pacing. Injected clock/writer
    support deterministic offline cancellation/deadline/short-write tests.
    """
    need(type(data) is bytes and 0 < len(data) <= 128 * 1024 * 1024
         and type(chunk_size) is int and 0 < chunk_size <= ZIP_CHUNK_BYTES,
         "Invalid fixture response body")
    start = now()
    chunks = (len(data) + chunk_size - 1) // chunk_size
    view = memoryview(data)
    try:
        for index, offset in enumerate(range(0, len(data), chunk_size)):
            if stopped() or now() >= deadline:
                return False
            if slow:
                due = start + SLOW_ZIP_SECONDS * (index + 1) / chunks
                # Check the absolute server deadline and shutdown while waiting.
                while True:
                    current = now()
                    if stopped() or current >= deadline:
                        return False
                    if current >= due:
                        break
                    sleep(min(0.1, due - current, deadline - current))
            if stopped() or now() >= deadline:
                return False
            part = view[offset:offset + chunk_size]
            written = writer.write(part)
            if written != len(part):
                return False
        return True
    except OSError:
        # A browser/updater cancellation, reset, timeout or broken pipe is
        # ordinary fixture interruption. Never echo headers or client input.
        return False


def serve(port: int, artifacts: dict[str, tuple[str, bytes]], seconds: int, *, slow_zip: bool = False) -> None:
    need(type(port) is int and 1 <= port <= 65535 and type(seconds) is int and 10 <= seconds <= 240
         and type(slow_zip) is bool, "Invalid fixture listener limits")
    need(set(artifacts) == ROUTES
         and artifacts["/appcast.xml"][0] == "application/rss+xml"
         and artifacts["/update.zip"][0] == "application/zip"
         and type(artifacts["/appcast.xml"][1]) is bytes and 0 < len(artifacts["/appcast.xml"][1]) <= 128 * 1024
         and type(artifacts["/update.zip"][1]) is bytes and 0 < len(artifacts["/update.zip"][1]) <= 128 * 1024 * 1024,
         "Expected exact verified fixture routes")
    budget = ConnectionBudget()
    stop = threading.Event()
    deadline = time.monotonic() + seconds

    class Handler(http.server.BaseHTTPRequestHandler):
        def setup(self):
            super().setup()
            self.connection.settimeout(SOCKET_TIMEOUT)

        def log_message(self, *_):
            pass

        def send_error(self, code, message=None, explain=None):
            # Never include arbitrary method/path/header strings in a log or
            # generated HTML response for an unsupported request.
            self.close_connection = True
            try:
                self.send_response(code)
                self.send_header("Connection", "close")
                self.send_header("Content-Length", "0")
                self.end_headers()
            except OSError:
                pass
            print("fixture request refused", flush=True)

        def send_artifact(self, head: bool) -> None:
            self.close_connection = True
            # BaseHTTPRequestHandler may normalize a leading // prefix.
            # Require the original request target as well, never a normalized
            # alias for one of the two allowed URLs.
            parts = self.requestline.split()
            raw_path = parts[1] if len(parts) in (2, 3) else ""
            item = exact_route(artifacts, raw_path) if raw_path == self.path else None
            available = not stop.is_set() and time.monotonic() < deadline
            if not available:
                item = None
            status = 200 if item is not None else (404 if available else 503)
            try:
                self.send_response(status)
                self.send_header("Connection", "close")
                self.send_header("Content-Type", item[0] if item else "text/plain")
                self.send_header("Content-Length", str(len(item[1]) if item else 0))
                self.end_headers()
            except OSError:
                print("fixture response interrupted", flush=True)
                return
            print(f"fixture {'HEAD' if head else 'GET'} {self.path if item else 'refused'} {status}", flush=True)
            if item and not head:
                is_zip = self.path == "/update.zip"
                if is_zip:
                    print("fixture ZIP started (slow)" if slow_zip else "fixture ZIP started", flush=True)
                complete = write_body(self.wfile, item[1], slow=is_zip and slow_zip,
                                      deadline=deadline, stopped=stop.is_set)
                if is_zip:
                    print("fixture ZIP complete" if complete else "fixture ZIP interrupted", flush=True)

        def do_GET(self):
            self.send_artifact(False)

        def do_HEAD(self):
            self.send_artifact(True)

    class Server(http.server.ThreadingHTTPServer):
        daemon_threads = True
        allow_reuse_address = False
        request_queue_size = 8

        def process_request(self, request, client_address):
            if not budget.try_acquire(client_address[0]):
                self.shutdown_request(request)
                print("fixture connection refused", flush=True)
                return
            try:
                request.settimeout(SOCKET_TIMEOUT)
                super().process_request(request, client_address)
            except BaseException:
                budget.release()
                raise

        def process_request_thread(self, request, client_address):
            try:
                super().process_request_thread(request, client_address)
            finally:
                budget.release()

        def handle_error(self, request, client_address):
            print("fixture connection interrupted", flush=True)

    try:
        with Server(("127.0.0.1", port), Handler) as server:
            print(f"Exact fixture loopback listening; bounded {seconds}s, no app launch.", flush=True)
            while time.monotonic() < deadline and not budget.exhausted():
                # No new work at expiry; active daemon handlers see stop or
                # their per-socket timeout rather than keeping the listener alive.
                server.timeout = max(0.0, min(0.25, deadline - time.monotonic()))
                server.handle_request()
    finally:
        stop.set()
    print("Fixture loopback closed.", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--verify", action="store_true", help="read-only fixture integrity check; do not bind")
    modes.add_argument("--serve", action="store_true", help="explicit bounded loopback server; no app launch")
    parser.add_argument("root", type=pathlib.Path)
    parser.add_argument("--seconds", type=int, default=240)
    parser.add_argument("--slow-zip", action="store_true",
                        help="serve verified ZIP body over a fixed 30-second pacing window for cancellation QA")
    args = parser.parse_args()
    need(10 <= args.seconds <= 240, "Expected bounded 10–240 second window")
    need(not args.slow_zip or args.serve, "Slow ZIP mode requires explicit serve mode")
    port, artifacts = load(args.root)
    print("Exact previously signed fixture artifacts verified.", flush=True)
    if args.serve:
        serve(port, artifacts, args.seconds, slow_zip=args.slow_zip)


if __name__ == "__main__":
    main()
