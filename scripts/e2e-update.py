#!/usr/bin/env python3
"""Exercise real Sparkle UI against a new, locally signed full-product staging fixture on a disposable Mac."""
import argparse
import hashlib
import http.server
import importlib.util
import json
import os
from pathlib import Path
import plistlib
import re
import socket
import subprocess as sp
import threading
import time

# Both helpers are versioned test code adjacent to this script. Never import from the test fixture.
def helper(filename):
    spec = importlib.util.spec_from_file_location("e2e_" + filename.replace("-", "_"), Path(__file__).with_name(filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


d = helper("e2e-desktop.py")
feed = helper("qa-full-staging-feed.py")


def stage_pid(app):
    result = d.run("pgrep", "-x", "LiveWallStaging", check=False)
    if result.returncode == 1:
        return None
    result.check_returncode()
    pids = result.stdout.decode().split()
    d.need(len(pids) == 1, "Ambiguous staging process.")
    pid = int(pids[0])
    path = d.run("ps", "-ww", "-p", str(pid), "-o", "comm=").stdout.decode().strip()
    d.need(path == str(app / "Contents/MacOS/LiveWallStaging"), "Unexpected staging image.")
    return pid


def ui(bundle, action, label=""):
    # Runtime-selected UI text is passed as argv, never interpreted as program source.
    script = """on run opts
        set ident to item 1 of opts
        set verb to item 2 of opts
        set labelText to item 3 of opts
        tell application "System Events"
            set p to first process whose bundle identifier is ident
            set frontmost of p to true
            if verb is "check" then
                repeat with m in (menu bar items of menu bar 1 of p)
                    repeat with e in (menu items of menu 1 of m)
                        if (name of e as text) starts with "Check for Updates" then
                            click e
                            return "clicked"
                        end if
                    end repeat
                end repeat
            else if verb is "quit" then
                keystroke "q" using command down
                return "quit sent"
            else
                repeat with w in (windows of p)
                    -- A loop over "entire contents" itself is empty, only its result is a list.
                    set parts to entire contents of w
                    repeat with e in parts
                        try
                            if verb is "observe" and role of e is "AXStaticText" then
                                if (value of e as text) contains labelText then return "observed"
                            else if verb is "button" and role of e is "AXButton" and name of e is labelText and enabled of e then
                                click e
                                return "clicked"
                            end if
                        end try
                    end repeat
                end repeat
            end if
        end tell
        return "missing"
    end run"""
    return d.run("osascript", "-e", script, bundle, action, label, timeout=8).stdout.decode().strip() != "missing"


def responder(root, case):
    port, routes = feed.load(root)
    appcast_requested, downloading = threading.Event(), threading.Event()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path not in routes:
                self.send_error(404)
                return
            mime, body = routes[self.path]
            if self.path == "/appcast.xml":
                appcast_requested.set()
            else:
                downloading.set()
                if case == "damaged":
                    body = body[:-1] + bytes([body[-1] ^ 1])
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                if self.path == "/update.zip" and case in ("quit", "kill", "lost"):
                    self.wfile.write(body[:1024])
                    self.wfile.flush()
                    if case != "lost":
                        time.sleep(20)
                    return
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionResetError):
                pass

        def do_HEAD(self):
            if self.path not in routes:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(routes[self.path][1])))
            self.end_headers()

    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, appcast_requested, downloading


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disposable-mac", action="store_true")
    parser.add_argument("case", choices=("valid", "quit", "kill", "damaged", "lost"))
    args = parser.parse_args()
    d.guard(args.disposable_mac)
    d.need(d.run("pgrep", "-x", "LiveWallStaging", check=False).returncode == 1, "Staging session already open.")
    root_repo = Path(__file__).resolve().parents[1]
    d.run("cargo", "build", "--release", "--locked", "-p", "livewall", "-p", "lwctl", "--features", "staging-support",
          "--bin", "LiveWallStaging", "--bin", "lwctl", timeout=2400)
    target = Path(json.loads(d.run("cargo", "metadata", "--no-deps", "--format-version", "1").stdout)["target_directory"])
    exe = target / "release/LiveWallStaging"
    archive = root_repo / "build/.sparkle-2.11.1/Sparkle-2.11.1.tar.xz"
    d.need(archive.is_file(), "Build the release bundle first to prepare the pinned (public) Sparkle archive.")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    prepared = d.run("bash", root_repo / "scripts/qa-full-staging.sh", "--prepare-fresh-offer", exe,
                     hashlib.sha256(exe.read_bytes()).hexdigest(), archive, str(port), timeout=600).stdout.decode()
    match = re.search(r"^Prepared offline-only disposable fixture (/private/tmp/livewall-updater-qa\.[0-9a-f]{32})$",
                      prepared, re.MULTILINE)
    d.need(match, "Unknown prepared fixture path.")
    root = Path(match.group(1))
    marker = json.loads((root / ".livewall-staging.json").read_bytes())
    app = root / "LiveWallStaging.app"
    bundle = marker["bundle_id"]
    evidence = json.loads((root / "offer-evidence.json").read_bytes())
    server, requested, downloading = responder(root, args.case)
    try:
        def ctl(*words):
            env = dict(os.environ, LIVEWALL_SOCKET=str(root / "ipc.sock"))
            result = sp.run([target / "release/lwctl", "--json", *words], capture_output=True,
                            env=env, timeout=5, check=True)
            response = json.loads(result.stdout)
            d.need(response["status"] == "ok", "Staging IPC refused: " + words[0])
            return response["data"]
        d.run("open", app)
        d.until("staging IPC", lambda: stage_pid(app) and ctl("status"))
        sources = sorted((root / "sources").glob("*.png"))
        d.need(sources, "Fixture has no source PNG.")
        ids = {x["id"] for x in ctl("library", "add", *sources)["results"]}
        d.need(len(ids) == len(sources), "Staging import incomplete.")
        def assets():
            return {p.relative_to(root): hashlib.sha256(p.read_bytes()).hexdigest()
                    for folder in (root / "sources", root / "data/Wallpapers")
                    for p in folder.rglob("*") if p.is_file()}
        before = assets()
        old_pid = stage_pid(app)
        d.until("native Check for Updates menu", lambda: ui(bundle, "check"))
        d.need(requested.wait(25), "No real appcast request.")
        d.until("native Install Update button", lambda: ui(bundle, "button", "Install Update"))
        d.need(not downloading.wait(3), "Downloaded the archive before the consent.")
        d.until("native install consent", lambda: ui(bundle, "button", "Install & Restart Now"))
        d.need(downloading.wait(30), "No real archive download.")
        if args.case == "valid":
            d.until("new process after replacement", lambda: stage_pid(app) and stage_pid(app) != old_pid, 90)
        elif args.case in ("quit", "kill"):
            d.need(stage_pid(app) == old_pid, "Original staging process changed before interruption.")
            if args.case == "quit":
                ui(bundle, "quit")
            else:
                os.kill(old_pid, 9)
            d.until("interrupted original exited", lambda: stage_pid(app) is None)
            d.run("open", app)
        else:
            d.until("Sparkle displayed an update error", lambda: ui(bundle, "observe", "error")
                    or ui(bundle, "observe", "could not"), 65)
            d.until("dismiss actual error alert", lambda: ui(bundle, "button", "Cancel Update")
                    or ui(bundle, "button", "OK"))
        d.until("working IPC after update", lambda: stage_pid(app) and ctl("status"))
        valid = args.case == "valid"
        info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
        d.need(int(info["CFBundleVersion"]) == (9002 if valid else 9001), "Unexpected installed version.")
        expected = evidence["target_sha256" if valid else "old_sha256"]
        d.need(hashlib.sha256((app / "Contents/MacOS/LiveWallStaging").read_bytes()).hexdigest() == expected,
               "Unexpected installed executable.")
        d.run("codesign", "--verify", "--deep", "--strict", app)
        d.need({x["id"] for x in ctl("library", "list")["items"]} == ids and assets() == before,
               "Update did not preserve the synthetic library.")
        renamed = sorted(ids)[0]
        ctl("library", "rename", renamed, "--title", "After update")
        d.need(any(x["id"] == renamed and x["title"] == "After update" for x in ctl("library", "list")["items"]),
               "Post-update mutation did not persist.")
        ctl("quit")
        d.until("staging process exited", lambda: stage_pid(app) is None)
        print(f"PASS: signed full-product staging {args.case}; physical wallpaper is tested separately.")
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
