#!/usr/bin/env python3
"""Exercise the installed app, ordinary profile, native window and actual pixels on a disposable Mac."""
import argparse
import getpass
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import statistics
import subprocess as sp
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
APP = Path("/Applications/LiveWall.app")
PROFILE = Path.home() / "Library/Application Support/LiveWall"
CTL = APP / "Contents/MacOS/lwctl"
OLD_SHA = "a2f5afa9e7aa1a9c4c514d6f14ff8470a73352031970a89ea58b8f3f51fd6b8b"


def need(condition, reason):
    if not condition:
        raise RuntimeError(reason)


class Failed(sp.CalledProcessError):
    def __str__(self):
        said = (self.stderr or self.output or b"").decode(errors="replace").strip()
        return f"{super().__str__()} {said[-1500:]}"


def run(*args, timeout=30, check=True):
    result = sp.run(args, stdin=sp.DEVNULL, capture_output=True, timeout=timeout)
    if check and result.returncode:
        raise Failed(result.returncode, args, result.stdout, result.stderr)
    return result


def guard(explicit):
    hosted = os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
    need(hosted or explicit, "Refusing: requires a disposable hosted runner or --disposable-mac.")
    need(platform.system() == "Darwin" and platform.machine() == "arm64", "Requires Apple Silicon macOS.")
    need(os.geteuid() != 0 and run("stat", "-f", "%Su", "/dev/console").stdout.decode().strip() == getpass.getuser(),
         "Requires a logged-in, non-root console owner.")
    need(not any(k.startswith(("LIVEWALL_", "LW_E2E")) for k in os.environ), "Inherited app overrides are not allowed.")
    for p in (APP, PROFILE, Path.home() / "Library/Preferences/io.github.belhetile.livewall.plist"):
        need(not os.path.lexists(p), f"Refusing an occupied machine: {p.name} exists.")
        need(p.parent.resolve() == p.parent, "Refusing an aliased parent.")
    need(run("pgrep", "-x", "LiveWall", check=False).returncode == 1, "Another LiveWall is running.")
    return hosted


def until(label, probe, seconds=25):
    deadline = time.monotonic() + seconds
    last = None
    while time.monotonic() < deadline:
        try:
            last = probe()
            if last:
                return last
        except (sp.SubprocessError, ValueError, OSError) as exc:
            last = str(exc)
        time.sleep(0.35)
    raise RuntimeError(f"Timed out: {label}; last observation: {last!r}")


def ctl(*args):
    reply = json.loads(run(CTL, "--json", *args, timeout=6).stdout)
    need(reply.get("status") == "ok", f"Command failed: {args[0]}: {reply}")
    return reply["data"]


def app_pid():
    result = run("pgrep", "-x", "LiveWall", check=False)
    if result.returncode == 1:
        return None
    result.check_returncode()
    pids = result.stdout.decode().split()
    need(len(pids) == 1, "More than one LiveWall is running.")
    pid = int(pids[0])
    path = run("ps", "-ww", "-p", str(pid), "-o", "comm=").stdout.decode().strip()
    need(path == str(APP / "Contents/MacOS/LiveWall"), "Unexpected LiveWall process image.")
    return pid


def start(damaged_notice=False):
    # Right after a crash the system can still believe that the app is running.
    until("macOS opens the app", lambda: run("open", APP))
    if damaged_notice:
        pid = until("new app process", app_pid)
        script = """on run opts
            set targetPid to item 1 of opts as integer
            tell application "System Events" to tell (first process whose unix id is targetPid)
                repeat with w in windows
                    try
                        if (value of static texts of w as text) contains "library file was damaged" then
                            click button "OK" of w
                            return "dismissed"
                        end if
                    end try
                end repeat
            end tell
            return "waiting"
        end run"""
        until("notice for this deliberately damaged fixture",
              lambda: run("osascript", "-e", script, str(pid), timeout=5).stdout.strip() == b"dismissed")
    until("installed app ready", lambda: app_pid() and ctl("status"))
    run("osascript", "-e", 'tell application "System Events" to set visible of process "LiveWall" to false')


def stop(crash=False):
    pid = app_pid()
    need(pid is not None, "No test process to stop.")
    if crash:
        os.kill(pid, 9)
    else:
        ctl("quit")
    until("installed process exited", lambda: app_pid() is None)


def settings():
    ctl("settings", "set", json.dumps({
        "optimize_on_import": False, "open_library_at_launch": False, "muted": True,
        "transition": {"kind": "none"}, "scenes": {"listen": False}, "auto_rotate": False,
        "pause_when_maximized": False, "stop_after_seconds": 0,
    }))


def add(path):
    data = ctl("library", "add", path)
    need(data["added"] == 1, f"Could not import {path.name}: {data}")
    return data["results"][0]["id"]


def pixels(out):
    image = out / "screen.png"
    run("screencapture", "-x", "-D", "1", image)
    raw = run("ffmpeg", "-nostdin", "-loglevel", "error", "-i", image, "-vf",
              "scale=9:9:flags=neighbor", "-f", "rawvideo", "-pix_fmt", "rgb24", "-").stdout
    need(len(raw) == 9 * 9 * 3, "Incomplete screen capture.")
    return [tuple(raw[(y * 9 + x) * 3:(y * 9 + x) * 3 + 3]) for y in range(2, 7) for x in range(2, 7)]


def visible(item, out, color, tells_ready=True):
    def probe():
        current, windows = ctl("current"), ctl("windows")
        if current.get("item") != item or tells_ready and current.get("ready") is not True:
            return False
        if not any(w["item"] == item and w["active"] and (w["ready"] or not tells_ready) and w["is_on_active_space"]
                   for w in windows["windows"]):
            return False
        frame = pixels(out)
        return sum(max(abs(a - b) for a, b in zip(pixel, color)) <= 42 for pixel in frame) >= 17
    until(f"current + visible ready window + screen colour {color}", probe)


def make_fixtures(out):
    fixtures = out / "fixtures"
    fixtures.mkdir()
    def encode(name, source, *args):
        path = fixtures / name
        run("ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", source, *args, path, timeout=90)
        return path
    picture = encode("Green.png", "color=0x20c040:s=320x180", "-frames:v", "1")
    movie = encode("Blue.mp4", "color=0x2040e0:s=320x180:r=30", "-t", "4", "-c:v", "libx264", "-pix_fmt", "yuv420p")
    gif = encode("Rose.gif", "color=0xe02060:s=320x180:r=8", "-vf",
                 "drawbox=x=0:y=0:w=iw:h=ih:color=0xe0c020:t=fill:enable='gte(mod(t,2),1)'",
                 "-t", "2", "-loop", "0")
    web, scene = fixtures / "BlueGreen", fixtures / "Purple"
    for folder, kind, file in [(web, "web", "index.html"), (scene, "scene", "scene.json")]:
        folder.mkdir()
        (folder / "project.json").write_text(json.dumps({"title": folder.name, "type": kind, "file": file}))
        shutil.copyfile(picture, folder / "preview.png")
    (web / "index.html").write_text('<html style="background:#20c0c0"><body></body></html>')
    (scene / "scene.json").write_text(json.dumps({"general": {"clearcolor": "1 0 1",
        "orthogonalprojection": {"width": 320, "height": 180}}, "objects": []}))
    for file in ("assets/shaders/common.h", "assets/materials/util/white.tex"):
        path = fixtures / "engine" / file
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"")
    return [(picture, (32, 192, 64)), (movie, (32, 64, 224)), (gif, (224, 32, 96)),
            (web, (32, 192, 192)), (scene, (255, 0, 255))]


def space():
    value = ctl("spaces")["topology"]
    current = [s for s in value["spaces"] if s["kind"] == "user" and s["uuid"] == value["current"]]
    return current[0]["id"] if not value["fallback"] and len(current) == 1 else None


def make_second_desktop():
    original = space()
    need(original is not None, "Unverified desktop identity before switching.")
    run("open", "-b", "com.apple.exposelauncher")
    time.sleep(2)
    run("osascript", "-e", 'tell application "System Events" to tell process "Dock" to click button 1 of group '
        '"Spaces Bar" of group 1 of group "Mission Control"')
    run("osascript", "-e", 'tell application "System Events" to key code 53')
    time.sleep(1)
    turn(124)
    other = until("new user desktop is active", lambda: (s if (s := space()) is not None and s != original else None))
    turn(123)
    until("original user desktop is active", lambda: space() == original)
    return original, other


def turn(code):
    run("osascript", "-e", f'tell application "System Events" to key code {code} using control down')


def verify_both_desktops(item, color, out, original, other):
    for code, expected in ((124, other), (123, original)):
        turn(code)
        until("expected user desktop is active", lambda: space() == expected)
        visible(item, out, color)


def round_trip(out, original, other):
    # The gray level is a clock: a restarted decoder returns to black.
    path = out / "Continuity.mp4"
    run("ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", "color=white:s=160x90:r=15",
        "-vf", "fade=t=in:st=0:d=60", "-t", "65", "-c:v", "libx264", "-pix_fmt", "yuv420p", path, timeout=90)
    item = add(path)
    ctl("apply", "--item", item, "--target", "default")
    def luma():
        w = ctl("windows")["windows"]
        if not any(x["item"] == item and x["active"] and x["ready"] and x["is_on_active_space"] for x in w):
            return 0
        frame = [p for p in pixels(out) if max(p) - min(p) < 14]
        return statistics.median(p[1] for p in frame) if len(frame) >= 17 else 0
    before = until("video running before desktop switch", lambda: (x if 50 < (x := luma()) < 145 else 0), 40)
    turn(124)
    until("second user desktop is active", lambda: space() == other)
    until("video continued on second desktop", lambda: space() == other and luma() >= before - 4, 5)
    turn(123)
    until("returned to original Space", lambda: space() == original)
    until("decoder did not restart", lambda: luma() >= before + 2, 5)


def run_desktop(out, fixtures):
    baseline = pixels(out)
    run("bash", ROOT / "scripts/build.sh", "--install", timeout=2400)
    run("codesign", "--verify", "--deep", "--strict", APP)
    start()
    settings()
    ctl("workshop", "files", "--folder", out / "fixtures/engine")
    original, other = make_second_desktop()
    for path, color in fixtures:
        item = add(path)
        ctl("apply", "--item", item, "--target", "default")
        visible(item, out, color)
        stop()
        start()
        visible(item, out, color)
        if path.suffix == ".gif":
            visible(item, out, (224, 192, 32))
            visible(item, out, color)
        verify_both_desktops(item, color, out, original, other)
        print(f"PASS: {path.name} renders after restart and on both user desktops", flush=True)
    round_trip(out, original, other)
    stop()
    def restored():
        after = pixels(out)
        return sum(max(abs(x - y) for x, y in zip(a, b)) <= 18 for a, b in zip(after, baseline)) >= 17
    until("original desktop pixels after quit", restored)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disposable-mac", action="store_true", help="explicitly authorize an empty disposable Mac")
    parser.add_argument("mode", choices=("desktop", "upgrade"))
    parser.add_argument("--old-app", type=Path, help="already verified, unpacked published v2.3.0/107")
    parser.add_argument("--case", choices=("quit", "kill", "video", "empty", "damaged", "linked"))
    args = parser.parse_args()
    guard(args.disposable_mac)
    out = Path(tempfile.mkdtemp(prefix="livewall-e2e-", dir=os.environ.get("RUNNER_TEMP") or None))
    print("Private disposable test evidence:", out, flush=True)
    output = os.environ.get("GITHUB_OUTPUT")
    if output and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted":
        with open(output, "a", encoding="utf-8") as file:
            file.write(f"evidence={out}\n")
    fixtures = make_fixtures(out)
    if args.mode == "desktop":
        run_desktop(out, fixtures)
    else:
        need(args.old_app and args.case, "Supply --old-app and --case.")
        upgrade(out, fixtures, args.old_app, args.case)


def upgrade(out, fixtures, old, case):
    need(old.name == "LiveWall.app" and old.resolve(strict=True) == old, "Expected unpacked official old bundle.")
    info = plistlib.loads((old / "Contents/Info.plist").read_bytes())
    need((info["CFBundleShortVersionString"], str(info["CFBundleVersion"])) == ("2.3.0", "107"), "Wrong old version.")
    need(hashlib.sha256((old / "Contents/MacOS/LiveWall").read_bytes()).hexdigest() == OLD_SHA, "Wrong old binary.")
    run("codesign", "--verify", "--deep", "--strict", old)
    run("bash", ROOT / "scripts/build.sh", timeout=2400)
    run("ditto", old, APP)
    start()
    settings()
    ids = []
    chosen = 1 if case in ("video", "kill") else 0
    if case != "empty":
        ids = [add(path) for path, _ in fixtures[:2]]
        ctl("apply", "--item", ids[chosen], "--target", "default")
        # 2.3.0 never calls a still picture ready.
        visible(ids[chosen], out, fixtures[chosen][1], tells_ready=chosen == 1)
    files = {x["id"]: Path(x["path"]) for x in ctl("library", "list")["items"]}
    managed = {path: hashlib.sha256(path.read_bytes()).digest() for path in files.values()}
    stop(crash=case == "kill")
    if case == "damaged":
        # Preserve *the old app's actual manifest*, not an invented model of its layout.
        manifest = PROFILE / "library.json"
        original = manifest.read_bytes()
        (out / "library.before.json").write_bytes(original)
        manifest.write_bytes(original[:len(original) // 2])
        damaged = manifest.read_bytes()
    if case == "linked":
        target = PROFILE.with_name("LiveWall-disposable-" + out.name)
        need(not os.path.lexists(target) and not PROFILE.is_symlink(), "Unexpected linked test target.")
        PROFILE.rename(target)
        PROFILE.symlink_to(target, target_is_directory=True)
    old_copy = APP.with_name("LiveWall-2.3.0-" + out.name + ".app")
    need(not os.path.lexists(old_copy), "Old app evidence path is occupied.")
    APP.rename(old_copy)
    run("ditto", ROOT / "build/LiveWall.app", APP)
    start(damaged_notice=case == "damaged")
    items = ctl("library", "list")["items"]
    for path, digest in managed.items():
        need(path.is_file() and hashlib.sha256(path.read_bytes()).digest() == digest,
             "Existing wallpaper bytes changed before a post-upgrade edit.")
    if case == "damaged":
        # Recovery may use an earlier valid record. Never require lost metadata to be invented.
        need(any(p.read_bytes() == damaged for p in PROFILE.glob("library-damaged-*/library-damaged-*.json") if p.is_file()),
             "The damaged original was not preserved for recovery.")
        need(all(p.exists() for p, _ in fixtures[:2]), "Original media disappeared.")
    else:
        need({x["id"] for x in items} == set(ids), "v2.3.0 library changed during migration.")
        if ids:
            current, other = ids[chosen], ids[1 - chosen]
            visible(current, out, fixtures[chosen][1])
            folder = ctl("folder", "create", "Secret")["id"]
            ctl("library", "move", other, "--folder", folder)
            # Refused until the desktops have told what they show after the upgrade.
            until("a folder can be locked", lambda: ctl("folder", "lock", folder, "--locked", "true"))
            need(other not in {x["id"] for x in ctl("library", "list")["items"]}, "Locked item is visible.")
            ctl("library", "remove", current)
            need(current not in {x["id"] for x in ctl("library", "list")["items"]}, "Old item was not removed.")
            until("the removed wallpaper leaves the disk", lambda: not os.path.lexists(files[current]))
    fresh = add(fixtures[2][0])
    ctl("apply", "--item", fresh, "--target", "default")
    visible(fresh, out, fixtures[2][1])
    stop()
    print(f"PASS: published 2.3.0 -> candidate ({case})", flush=True)


if __name__ == "__main__":
    main()
