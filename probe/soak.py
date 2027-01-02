#!/usr/bin/env python3
"""Hundreds of random actions in the running app, with a look at its memory, threads, files and answers in between."""
import glob
import json
import os
import random
import re
import signal
import subprocess
import sys
import time

minutes = float(sys.argv[1])
media = sys.argv[2].split(",")
seed = int(sys.argv[3]) if len(sys.argv) > 3 else int(time.time())
heavy = len(sys.argv) > 4 and sys.argv[4] == "heavy"
app = "/Applications/LiveWall.app"
lwctl = app + "/Contents/MacOS/lwctl"
reports = os.path.expanduser("~/Library/Logs/DiagnosticReports")
known = set(glob.glob(reports + "/*"))
random.seed(seed)
history, slow, errors, counts = [], [], {}, {}


def text(*command, limit=60):
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=limit)
        return done.stdout + done.stderr
    except subprocess.TimeoutExpired:
        return "TIMEOUT"


def ctl(*arguments, limit=90):
    began = time.time()
    answer = text(lwctl, "--json", *arguments, limit=limit)
    took = time.time() - began
    if took > 2:
        slow.append((round(took, 1), " ".join(arguments)[:90]))
    try:
        data = json.loads(answer.splitlines()[0])
        return data.get("data") if data.get("status") == "ok" else None
    except (ValueError, IndexError):
        reason = re.sub(r"[0-9a-f]{8}-[0-9a-f-]{27}", "ID", answer.strip())[:160]
        errors.setdefault(reason, []).append(arguments[0] + " " + (arguments[1] if len(arguments) > 1 else ""))
        return None


def pid():
    found = text("pgrep", "-x", "LiveWall").split()
    return found[0] if found else ""


def script(line):
    return text("osascript", "-e", "with timeout of 8 seconds", "-e", 'tell application "System Events" to ' + line, "-e", "end timeout")


def items():
    return (ctl("library", "list") or {}).get("items", [])


def some(kind=None):
    fitting = [one for one in library if kind is None or one["kind"] == kind]
    return random.choice(fitting)["id"] if fitting else None


def transition():
    kind = random.choice("none simple fade left right top bottom wipe wave grow center any outer random".split())
    return ["-t", kind, "--duration", str(random.choice([0.1, 0.3, 0.8, 1.5]))]


def apply(): ctl("apply", "--item", some(), *transition())
def both(): ctl("apply-both", some(), *(["--time", str(random.randint(0, 3))] if random.random() < 0.5 else []))
def clear(): ctl("apply")
def step(): ctl(random.choice(["next", "previous", "random"]), *transition())
def pause(): ctl(random.choice(["pause", "resume", "toggle-pause"]))
def mute(): ctl(random.choice(["mute", "unmute"]))
def volume(): ctl("set-item", some(), "--volume", str(round(random.random(), 2)), "--speed", str(random.choice([0.5, 1, 1, 2])))
def geometry():
    mode = random.choice(["fill", "fit", "stretch", "center", "custom"])
    place = ["--x", str(round(random.uniform(-0.5, 0.5), 2)), "--y=" + str(round(random.uniform(-0.5, 0.5), 2)), "--zoom", str(random.choice([0.5, 1, 2]))]
    ctl("set-geometry", some(), "--mode", mode, *([place[0] + "=" + place[1], place[2], place[3], place[4]] if mode == "custom" else []))
def still(): ctl("set-item", some("video") or some(), "--still-time", str(round(random.uniform(0, 3), 1)))
def follow(): ctl("lock-follow-desktop")
def rotate():
    one = some(random.choice(["video", "image"]))
    if one: ctl("rotate", one, "--turns", str(random.randint(1, 3)))
def add():
    global library
    ctl("library", "add", random.choice(media)); library = items()
def remove():
    global library
    added = [one["id"] for one in library if one["id"] not in kept]
    if added: ctl("library", "remove", random.choice(added)); library = items()
def folder():
    made = (ctl("folder", "create", "Soak %d" % random.randint(0, 99)) or {}).get("id")
    if made:
        for _ in range(2): ctl("library", "move", "--folder", made, some())
        ctl("folder", "rename", made, "Renamed"); ctl("folder", "delete", made)
def playlist():
    chosen = [one["id"] for one in random.sample(library, min(4, len(library)))]
    made = ctl("playlist", "create", "Soak %d" % random.randint(0, 9999), *[part for one in chosen for part in ("--item", one)], "--shuffle", *transition())
    made = (made or {}).get("id")
    if made:
        ctl("playlist", "assign", made); ctl("next"); ctl("playlist", "update", made, "--interval-minutes", "1"); ctl("previous")
        ctl("playlist", "unassign") if random.random() < 0.5 else None
        ctl("playlist", "delete", made)
def settings():
    ctl("settings", "set", json.dumps(random.choice([
        {"language": "ru"}, {"language": "en"}, {"appearance": {"mode": "dark"}}, {"appearance": {"mode": "light"}}, {"appearance": {"mode": "system"}},
        {"appearance": {"list": True}}, {"appearance": {"list": False}}, {"volume": round(random.random(), 2)}, {"adaptive_fps": True}, {"adaptive_fps": False},
        {"transition": {"kind": "wave"}}, {"transition": {"kind": "none"}}, {"stop_after_seconds": 10}, {"stop_after_seconds": 0}, {"scenes": {"fps_limit": 60}}, {"scenes": {"fps_limit": 30}},
        {"dock_icon": False}, {"dock_icon": True}])))
def window():
    subprocess.run(["open", app])
    time.sleep(1)
def shut():
    script('tell process "LiveWall" to click (first button of (first window whose name starts with "LiveWall") whose subrole is "AXCloseButton")')
def space(): script("key code %d using control down" % random.choice([123, 124]))
def optimize():
    one = some("video") if heavy else None
    if one: ctl("optimize", one)
def looks():
    for one in ("status", "current", "windows", "menu", "rules", "spaces", "desktop"): ctl(one)
def restart():
    global running
    before = [one["id"] for one in items()]
    ctl("quit")
    for _ in range(60):
        if not pid(): break
        time.sleep(0.25)
    else: print("!! did not quit in 15 s"); os.kill(int(pid()), signal.SIGKILL)
    subprocess.run(["open", app])
    for _ in range(80):
        if ctl("status", limit=10): break
        time.sleep(0.25)
    errors.pop("lwctl: LiveWall is not running", None)
    running = pid()
    after = [one["id"] for one in items()]
    if before != after: print("!! the library changed at a restart:", len(before), len(after))


actions = {apply: 30, step: 14, both: 3, clear: 1, pause: 6, mute: 3, volume: 5, geometry: 6, still: 3, follow: 2, rotate: 2, add: 2, remove: 2, folder: 1,
           playlist: 3, settings: 5, window: 3, shut: 3, space: 4, looks: 4, optimize: 1}


def measure(label):
    one = pid()
    size = re.search(r"Footprint: ([0-9.]+) ([KMG])B", text("sudo", "-n", "footprint", "-p", one) + text("footprint", "-p", one))
    size = float(size[1]) * {"K": 1 / 1024, "M": 1, "G": 1024}[size[2]] if size else 0
    threads = len(text("ps", "-M", one).splitlines()) - 1
    files = len(text("lsof", "-p", one).splitlines())
    ports = re.search(r"^\S+\s+(\d+)", text("sudo", "-n", "lsmp", "-p", one).splitlines()[-1]) if heavy else None
    helpers = len(text("pgrep", "-f", "com.apple.WebKit|VTDecoderXPC").split())
    used = text("ps", "-o", "cputime=", "-p", one).strip()
    print("%6.1f min  %4d actions  %-22s %6.0f MB  %3d threads  %4d files  %2d helpers  CPU %s  %d wallpapers%s" % (
        (time.time() - start) / 60, sum(counts.values()), label, size, threads, files, helpers, used, len(library), "  " + ports[0] if ports else ""), flush=True)
    return size, threads, files


def calm(label):
    shut(); ctl("resume"); ctl("apply", "--item", next(one["id"] for one in library if one["kind"] == "image")); time.sleep(25)
    return measure(label)


def ended():
    fresh = [one for one in glob.glob(reports + "/*") if one not in known and "LiveWall" in one]
    known.update(fresh)
    for one in fresh: print("!! crash report:", one); os.makedirs("out", exist_ok=True); subprocess.run(["cp", one, "out/"])
    return pid() != running


start = time.time()
library = items()
kept = {one["id"] for one in library}
running = pid()
print("seed %d, LiveWall %s, %d wallpapers: %s" % (seed, running, len(library), ", ".join("%s %s" % (one["kind"], one["title"]) for one in library)))
for one in library: ctl("apply", "--item", one["id"]); time.sleep(3)
window(); time.sleep(3); first = calm("calm at the start")
ends, last = start + minutes * 60, time.time()
pool, weights = list(actions), list(actions.values())
while time.time() < ends:
    action = random.choices(pool, weights)[0]
    history.append("%.0f %s" % (time.time() - start, action.__name__))
    counts[action.__name__] = counts.get(action.__name__, 0) + 1
    action()
    if ended():
        print("!! LiveWall is gone after:", history[-12:]); subprocess.run(["open", app]); time.sleep(8); running = pid(); library = items()
    time.sleep(random.choice([0, 0.05, 0.2, 0.5, 1, 2]))
    if time.time() - last > 240:
        last = time.time(); measure("in between"); library = items()
    if random.random() < 0.002: restart(); history.append("restart")
end = calm("calm at the end")
time.sleep(60); measure("a minute later")
print("actions:", counts)
print("slow answers (over 2 s): %d, the longest: %s" % (len(slow), sorted(slow, reverse=True)[:12]))
for reason, where in sorted(errors.items(), key=lambda one: -len(one[1])): print("%5d x %s  (%s)" % (len(where), reason, ", ".join(sorted(set(where)))[:160]))
found = text("sudo", "-n", "leaks", pid(), limit=180)
if "leaks for" not in found: found = text("leaks", pid(), limit=180)
os.makedirs("out", exist_ok=True)
with open("out/leaks.txt", "w") as file: file.write(found)
print("leaks:", [line.strip() for line in found.splitlines() if "leaks for" in line or "total leaked" in line])
kinds = {}
for line in found.splitlines():
    if "ROOT " in line: kind = re.sub(r"0x[0-9a-f]+", "", line.split("ROOT ", 1)[1])[:110]; kinds[kind] = kinds.get(kind, 0) + 1
for kind, count in sorted(kinds.items(), key=lambda one: -one[1])[:15]: print("%6d x %s" % (count, kind))
restart(); print("restarted, windows:", [(one["item"][:8] if one["item"] else None, one["ready"]) for one in (ctl("windows") or {}).get("windows", [])])
ended()
