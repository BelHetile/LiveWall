#!/usr/bin/env python3
"""Prepare disposable scale fixtures and measure an explicitly launched QA process.

This tool never starts, quits, applies wallpaper, imports media, changes settings
outside its newly-created fixture, or opens a real LiveWall profile.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import re
import stat
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import zlib
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
PREFIX = "lwscale."
MARKER = ".livewall-scale-fixture.json"
SCHEMA = 2
KINDS = ("reference", "managed")
MAX_COUNT = 1000
WIDTH, HEIGHT = 320, 180
MAX_FIXTURE_BYTES = 16 * 1024 * 1024
MAX_REPORT_BYTES = 128 * 1024
ART_COUNTS = (
    "demanded", "retained", "estimated-bytes", "peak-retained",
    "peak-estimated-bytes", "pending", "peak-pending", "completed",
    "cancelled", "evicted", "tiles", "viewport",
)
SAFE_LABEL = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,47}\Z")
SHA = re.compile(r"[0-9a-f]{64}\Z")


class Stop(RuntimeError):
    """A bounded refusal without any app or real-profile recovery action."""


def need(condition: bool, message: str) -> None:
    if not condition:
        raise Stop(message)


def json_bytes(value: object, limit: int = MAX_REPORT_BYTES) -> bytes:
    result = (json.dumps(value, indent=2, sort_keys=True, allow_nan=False) + "\n").encode()
    need(len(result) <= limit, "JSON output exceeds the bounded size")
    return result


def owned_file(path: Path, payload: bytes) -> os.stat_result:
    """Exclusive, no-follow creation inside the freshly owned fixture directory."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
    with os.fdopen(os.open(path, flags, 0o600), "wb") as handle:
        handle.write(payload)
        handle.flush()
        meta = os.fstat(handle.fileno())
    need(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1, "fixture is not a single-link regular file")
    need(meta.st_uid == os.getuid() and stat.S_IMODE(meta.st_mode) == 0o600, "unexpected fixture ownership or mode")
    return meta


def owned_directory(path: Path) -> bool:
    try:
        meta = path.lstat()
        return stat.S_ISDIR(meta.st_mode) and meta.st_uid == os.getuid() and stat.S_IMODE(meta.st_mode) == 0o700
    except OSError:
        return False


def png_chunk(kind: bytes, body: bytes) -> bytes:
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)


def synthetic_png(variant: int) -> bytes:
    """16 small deterministic checker/stripe images, no external assets or metadata."""
    base = ((variant * 47 + 50) % 206 + 25, (variant * 83 + 70) % 206 + 25, (variant * 113 + 90) % 206 + 25)
    gray = tuple(max(0, x - 40) for x in base)
    accent = tuple(255 - x for x in base)
    rows = bytearray()
    for y in range(HEIGHT):
        rows.append(0)  # PNG filter: None
        for x in range(WIDTH):
            color = accent if 5 <= ((x + variant * 11) % 97) < 14 else (base if (x // 32 + y // 30) % 2 else gray)
            rows.extend(color)
    header = struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", header) + png_chunk(b"IDAT", zlib.compress(bytes(rows), 6)) + png_chunk(b"IEND", b"")


def temp_base() -> Path:
    return Path("/tmp").resolve(strict=True)


def source_name(kind: str, index: int) -> str:
    need(kind in KINDS and 0 <= index < MAX_COUNT, "invalid synthetic source kind or index")
    prefix = "Reference" if kind == "reference" else "Managed-source"
    return f"sources/{prefix}-{index:04d}.png"


def fixture_settings(kind: str) -> dict:
    need(kind in KINDS, "invalid synthetic fixture kind")
    return {
        "open_library_at_launch": False,
        "dock_icon": True,
        "launch_at_login": False,
        "copy_added_files": kind == "managed",
        "auto_rotate": False,
        "optimize_on_import": False,
        "muted": True,
        "volume": 0,
        "pause_when_focused": False,
        "pause_when_fullscreen": False,
        "pause_when_maximized": False,
        "scenes": {"listen": False, "fps_limit": 15},
        "hotkeys": {key: None for key in ("next", "previous", "pause", "mute", "random", "volume_up", "volume_down", "lock")},
    }


def fixture_sources(count: int, kind: str, variants: list[bytes]):
    need(1 <= count <= MAX_COUNT and kind in KINDS and len(variants) == 16, "invalid synthetic fixture plan")
    need(max(map(len, variants)) * count <= MAX_FIXTURE_BYTES, "fixture bytes exceed the preparation limit")
    digests = [hashlib.sha256(payload).hexdigest() for payload in variants]
    for i in range(count):
        variant = i % len(variants)
        yield source_name(kind, i), variants[variant], digests[variant]


def fixture_manifest(kind: str, records: list[dict], total: int) -> bytes:
    return json_bytes({"schema": SCHEMA, "fixture_kind": kind, "dimensions": [WIDTH, HEIGHT],
                       "sources": records, "total_bytes": total}, limit=512 * 1024)


def prepare(count: int, kind: str) -> None:
    # The short, canonical root also leaves room for macOS Unix socket paths.
    root = Path(tempfile.mkdtemp(prefix=PREFIX, dir=temp_base())).resolve(strict=True)
    print(f"fixture_root={root}", flush=True)  # retain location even if a later step fails
    need(root.parent == temp_base() and owned_directory(root), "temp root is not the expected owner-only directory")
    for name in ("data", "sources", "measurements", "destination"):
        directory = root / name
        directory.mkdir(mode=0o700)
        need(owned_directory(directory), "unexpected fixture subdirectory permissions")
    # Explicit empty v1 manifest in this exclusive synthetic profile.
    owned_file(root / "data" / "library.json", json_bytes({"v": 1, "items": [], "folders": [], "placement": {}}))
    owned_file(root / "data" / "settings.json", json_bytes(fixture_settings(kind)))
    owned_file(root / "destination" / "sentinel.txt", b"Synthetic unrelated destination sentinel; keep unchanged.\n")
    variants = [synthetic_png(i) for i in range(16)]
    records, identities, total = [], set(), 0
    for rel, payload, digest in fixture_sources(count, kind, variants):
        meta = owned_file(root / rel, payload)
        identity = (meta.st_dev, meta.st_ino)
        need(identity not in identities, "fixture accidentally reused a file identity")
        identities.add(identity)
        total += len(payload)
        records.append({"file": rel, "bytes": len(payload), "sha256": digest, "device": meta.st_dev, "inode": meta.st_ino})
    manifest = fixture_manifest(kind, records, total)
    owned_file(root / "fixture-manifest.json", manifest)
    # Write the completed marker last. A partial set must never be measured.
    marker = {"schema": SCHEMA, "kind": "livewall-synthetic-library-scale", "owner": os.getuid(), "count": count, "fixture_kind": kind,
              "fixture_manifest_sha256": hashlib.sha256(manifest).hexdigest()}
    owned_file(root / MARKER, json_bytes(marker))
    print(json.dumps({"status": "prepared", "root": str(root), "count": count, "fixture_kind": kind, "fixture_bytes": total,
                      "distinct_regular_inodes": len(identities), "application_launched": False}, sort_keys=True))


def read_owned(path: Path, limit: int) -> bytes:
    """Read only a small, single-link file in the checked synthetic root."""
    with os.fdopen(os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)), "rb") as handle:
        meta = os.fstat(handle.fileno())
        need(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1 and meta.st_uid == os.getuid(), "unexpected synthetic file identity")
        need(stat.S_IMODE(meta.st_mode) == 0o600 and meta.st_size <= limit, "unexpected synthetic file mode or size")
        payload = handle.read(limit + 1)
    need(len(payload) <= limit, "synthetic file grew beyond the read bound")
    return payload


def fixture(root: Path) -> tuple[Path, int, str]:
    # No aliases, user-selected outside roots, or profile directories accepted.
    need(root.is_absolute() and root == root.resolve(strict=True), "supply the exact canonical prepared root")
    need(root.parent == temp_base() and root.name.startswith(PREFIX) and owned_directory(root), "not an owner-only scale-test root")
    for name in ("data", "sources", "measurements", "destination"):
        need(owned_directory(root / name), "missing or changed owner-only fixture subdirectory")
    marker = json.loads(read_owned(root / MARKER, MAX_REPORT_BYTES))
    need(marker.get("schema") == SCHEMA and marker.get("kind") == "livewall-synthetic-library-scale" and marker.get("owner") == os.getuid(), "wrong fixture marker")
    count = marker.get("count")
    kind = marker.get("fixture_kind")
    need(type(count) is int and 1 <= count <= MAX_COUNT and kind in KINDS, "fixture count or kind outside permitted bounds")
    # Verify the generated manifest, not the source files: checking sources
    # during measurement would mask the lazy-reference workload.
    raw_manifest = read_owned(root / "fixture-manifest.json", 512 * 1024)
    need(hashlib.sha256(raw_manifest).hexdigest() == marker.get("fixture_manifest_sha256"), "fixture manifest changed")
    manifest = json.loads(raw_manifest)
    records = manifest.get("sources")
    need(manifest.get("schema") == SCHEMA and manifest.get("fixture_kind") == kind and isinstance(records, list) and len(records) == count, "invalid fixture manifest")
    need(all(isinstance(record, dict) and record.get("file") == source_name(kind, index) for index, record in enumerate(records)), "fixture manifest paths differ")
    return root, count, kind


def command(args: list[str], timeout: float = 4, env: dict[str, str] | None = None) -> str:
    """Capture only the small requested metadata, never dump argv/env of the app."""
    try:
        result = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout, env=env, check=False)
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise Stop(f"{Path(args[0]).name} unavailable or timed out") from exc
    need(result.returncode == 0 and len(result.stdout) <= MAX_REPORT_BYTES, f"{Path(args[0]).name} failed or returned oversized output")
    return result.stdout.decode("utf-8", errors="strict").strip()


def power(min_battery: int, allow_battery: bool) -> dict:
    raw = command(["/usr/bin/pmset", "-g", "batt"])
    if "'AC Power'" in raw:
        source = "ac"
    elif "'Battery Power'" in raw:
        source = "battery"
    else:
        raise Stop("unknown or UPS power source: scale measurement refused")
    match = re.search(r"\b(\d{1,3})%;", raw)
    percent = int(match.group(1)) if match else None
    if source == "battery":
        need(allow_battery and percent is not None and min_battery <= percent <= 100, "AC required or battery below explicit cutoff")
    return {"source": source, "battery_percent": percent}


def awake_console() -> None:
    # Read-only public session flags; never use UI automation/wake/unlock.
    user = command(["/usr/bin/stat", "-f", "%Su", "/dev/console"])
    need(user == command(["/usr/bin/id", "-un"]), "not the current console user")
    js = """ObjC.import('CoreGraphics');ObjC.import('AppKit');var r=$.CGSessionCopyCurrentDictionary();if(!r)throw Error('session');var d=ObjC.castRefToObject(r),g=k=>{var x=d.objectForKey(k);return x&&!x.isNil()?ObjC.unwrap(x):null};var m=$.CGMainDisplayID();if(!m||!g('kCGSSessionOnConsoleKey')||!g('kCGSessionLoginDoneKey')||g('CGSSessionScreenIsLocked')||$.CGDisplayIsAsleep(m)||Number($.NSScreen.screens.count)!==1)throw Error('console guard');'awake_current';"""
    need(command(["/usr/bin/osascript", "-l", "JavaScript", "-e", js]) == "awake_current", "console unavailable")


def digest_executable(path: Path) -> str:
    need(path.is_absolute() and path == path.resolve(strict=True) and path.is_relative_to(REPO), "candidate must be the exact canonical executable within this checkout")
    need(path.name == "LiveWall" and path.parent.name == "MacOS" and path.parent.parent.name == "Contents" and path.parent.parent.parent.suffix == ".app", "candidate is not an app-bundle executable")
    need(stat.S_ISREG(path.lstat().st_mode), "candidate executable is not regular")
    with path.open("rb") as handle:
        digest = hashlib.sha256()
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def process(pid: int, candidate: Path, started: str | None = None) -> str:
    raw = command(["/bin/ps", "-p", str(pid), "-o", "uid=", "-o", "lstart=", "-o", "comm="])
    fields = raw.split(maxsplit=6)
    need(len(fields) == 7 and fields[0] == str(os.getuid()) and fields[6] == str(candidate), "PID is not the exact candidate owned by this user")
    stamp = " ".join(fields[1:6])
    need(started is None or started == stamp, "PID was reused during measurement")
    return stamp


def socket_identity(sock: Path) -> tuple[int, int]:
    meta = sock.lstat()
    need(stat.S_ISSOCK(meta.st_mode) and meta.st_uid == os.getuid(), "expected owned isolated IPC socket is missing")
    return meta.st_dev, meta.st_ino


def socket_guard(root: Path, pid: int, expected: tuple[int, int] | None = None) -> tuple[Path, tuple[int, int]]:
    sock = root / "ipc.sock"
    identity = socket_identity(sock)
    need(expected is None or identity == expected, "isolated IPC socket was replaced")
    # Exact listening-socket ownership, without reading the process environment.
    results = command(["/usr/sbin/lsof", "-nP", "-a", "-p", str(pid), "-U", "-Fn"], timeout=6)
    need(f"n{sock}" in results.splitlines(), "candidate does not own the exact canonical fixture IPC socket")
    need(socket_identity(sock) == identity, "isolated IPC socket changed during ownership check")
    return sock, identity


def counters(tool: Path, sock: Path, root: Path) -> dict:
    need(tool.is_file() and not tool.is_symlink(), "candidate lwctl is missing or aliased")
    # Exact private socket only. Status artwork counters are opt-in and read-only;
    # do not request LibraryList, availability checks or any modifying routes.
    env = dict(os.environ, LIVEWALL_SOCKET=str(sock), LIVEWALL_DATA_DIR=str(root / "data"))
    reply = json.loads(command([str(tool), "--json", "status"], timeout=6, env=env))
    artwork = reply.get("data", {}).get("artwork")
    need(reply.get("status") == "ok" and isinstance(artwork, dict), "opt-in read-only artwork counters unavailable")
    result = {}
    for key in ART_COUNTS:
        value = artwork.get(key)
        need(type(value) is int and 0 <= value <= 2**64 - 1, f"invalid or absent aggregate counter: {key}")
        result[key] = value
    need(type(artwork.get("visible")) is bool, "invalid visible counter")
    result["visible"] = artwork["visible"]
    return result


def guarded_counters(candidate: Path, root: Path, pid: int, stamp: str, socket_stamp: tuple[int, int]) -> dict:
    # Never carry a socket authorization across settling, sampling or a restart.
    process(pid, candidate, stamp)
    fixture(root)
    sock, _ = socket_guard(root, pid, socket_stamp)
    result = counters(candidate.with_name("lwctl"), sock, root)
    socket_guard(root, pid, socket_stamp)
    process(pid, candidate, stamp)
    return result


def summary(samples: list[dict]) -> dict:
    result = {}
    for key in ("cpu_percent", "rss_mib"):
        values = [sample[key] for sample in samples]
        if values:
            result[key] = {"median": statistics.median(values), "min": min(values), "max": max(values)}
    return result


def measure(args: argparse.Namespace) -> None:
    need(platform.system() == "Darwin" and platform.machine() == "arm64", "read-only scale measurement requires Apple Silicon macOS")
    need(args.confirm_isolated, "explicit --confirm-isolated is required after the operator's guarded synthetic launch")
    root, count, kind = fixture(args.profile)
    need(SAFE_LABEL.fullmatch(args.state) is not None, "invalid measurement state label")
    need(SHA.fullmatch(args.candidate_sha) is not None, "supply the exact signed candidate SHA-256")
    candidate = args.candidate
    need(digest_executable(candidate) == args.candidate_sha, "candidate checksum mismatch")
    bundle = candidate.parent.parent.parent
    command(["/usr/bin/codesign", "--verify", "--deep", "--strict", str(bundle)], timeout=15)
    awake_console()
    before_power = power(args.min_battery, args.allow_battery)
    stamp = process(args.pid, candidate)
    _, socket_stamp = socket_guard(root, args.pid)
    report_dir = root / "measurements"
    label = args.state
    filename = f"{label}-{time.time_ns()}.json"
    report = {"schema": SCHEMA, "candidate_sha256": args.candidate_sha, "fixture_count": count, "fixture_kind": kind, "state": label,
              "utc": datetime.now(timezone.utc).isoformat(), "method": "ps %cpu and rss (KiB), one exact process; not device watts or FPS",
              "requested_samples": args.samples, "interval_seconds": args.interval, "settle_seconds": args.settle,
              "power_before": before_power, "status": "aborted", "samples": []}
    samples = report["samples"]
    session_start = time.monotonic()
    try:
        time.sleep(args.settle)
        process(args.pid, candidate, stamp)
        if args.artwork_counters:
            report["artwork_before"] = guarded_counters(candidate, root, args.pid, stamp, socket_stamp)
        start = time.monotonic()
        # The requested dwell is bounded separately in main(). Also refuse an
        # overrun caused by slow process checks during the actual sample series.
        for i in range(args.samples):
            need(time.monotonic() - start <= 60, "process sample series exceeded 60 seconds")
            process(args.pid, candidate, stamp)
            values = command(["/bin/ps", "-p", str(args.pid), "-o", "%cpu=", "-o", "rss="]).split()
            need(len(values) == 2, "invalid process sample")
            cpu, rss = float(values[0]), int(values[1])
            need(math.isfinite(cpu) and cpu >= 0 and rss > 0, "invalid CPU/RSS sample")
            elapsed = time.monotonic() - start
            samples.append({"elapsed_s": round(elapsed, 3), "cpu_percent": cpu, "rss_mib": rss / 1024})
            need(elapsed <= 60, "process sample series exceeded 60 seconds")
            if i + 1 < args.samples:
                time.sleep(min(args.interval, max(0.0, 60 - elapsed)))
        # Fail closed if the profile/process/socket or console/power changed.
        fixture(root)
        process(args.pid, candidate, stamp)
        socket_guard(root, args.pid, socket_stamp)
        awake_console()
        report["power_after"] = power(args.min_battery, args.allow_battery)
        need(report["power_after"]["source"] == before_power["source"], "power source changed during sample")
        if args.artwork_counters:
            report["artwork_after"] = guarded_counters(candidate, root, args.pid, stamp, socket_stamp)
        report["status"] = "complete"
    except (Stop, ValueError, OSError, TypeError, KeyError) as exc:
        report["reason"] = str(exc) if isinstance(exc, Stop) else "a bounded process/counter/fixture check failed"
    report["summary"] = summary(samples)
    report["sample_series_seconds"] = samples[-1]["elapsed_s"] if samples else None
    report["settle_sample_and_guard_seconds"] = round(time.monotonic() - session_start, 3)
    # A fresh report in the already verified synthetic root only; no overwrite.
    need(owned_directory(report_dir), "measurement directory changed")
    owned_file(report_dir / filename, json_bytes(report))
    print(json.dumps({"status": report["status"], "samples": len(samples), "summary": report["summary"],
                      "report": str(report_dir / filename)}, sort_keys=True))
    need(report["status"] == "complete", "measurement aborted; partial report retained, no app actions taken")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--dry-run", action="store_true", help="print bounded plan; no files, app access or measurements")
    mode.add_argument("--prepare", action="store_true", help="generate local owner-only PNG fixtures; no app launch or import")
    mode.add_argument("--measure", action="store_true", help="sample an independently guarded and launched synthetic process only")
    parser.add_argument("--count", type=int, default=128, help="1..1000 synthetic local originals; normal tiers 128, 512, 1000")
    parser.add_argument("--kind", choices=KINDS, help="prepare/dry-run only: reference (default) or managed via later legitimate copy import")
    parser.add_argument("--profile", type=Path, help="canonical root printed by --prepare")
    parser.add_argument("--pid", type=int, help="exact independently launched candidate PID")
    parser.add_argument("--candidate", type=Path, default=REPO / "build/LiveWall.app/Contents/MacOS/LiveWall")
    parser.add_argument("--candidate-sha", help="exact signed candidate executable SHA-256")
    parser.add_argument("--state", help="short state label, such as grid-visible or library-hidden")
    parser.add_argument("--samples", type=int, default=10)
    parser.add_argument("--interval", type=float, default=1.0, help="seconds between process samples")
    parser.add_argument("--settle", type=float, default=3.0, help="additional settle seconds before measuring")
    parser.add_argument("--min-battery", type=int, default=60)
    parser.add_argument("--allow-battery", action="store_true", help="explicitly allow measurement on battery above cutoff; AC default")
    parser.add_argument("--confirm-isolated", action="store_true", help="operator has authorized and verified an isolated process; never launches it")
    parser.add_argument("--artwork-counters", action="store_true", help="optional opt-in Status.artwork snapshots; no LibraryList or modifying IPC")
    args = parser.parse_args()
    try:
        need(1 <= args.count <= MAX_COUNT, "--count must be 1..1000")
        need(3 <= args.samples <= 30, "--samples must be 3..30")
        need(0.25 <= args.interval <= 5.0 and 0 <= args.settle <= 10 and args.samples * args.interval + args.settle <= 60, "sample interval, settle or total duration outside bound")
        need(25 <= args.min_battery <= 100, "--min-battery must be 25..100")
        if args.measure:
            need(args.kind is None, "--kind applies only to dry-run/prepare; measurement obtains kind from the fixture marker")
            need(args.profile is not None and args.pid is not None and args.pid > 0 and args.candidate_sha is not None and args.state is not None, "--measure requires --profile, --pid, --candidate-sha and --state")
            measure(args)
        else:
            need(args.profile is None and args.pid is None and args.candidate_sha is None and args.state is None and not args.confirm_isolated and not args.artwork_counters, "measurement-only flags cannot be used with dry-run/prepare")
            kind = args.kind or "reference"
            if args.dry_run:
                print(json.dumps({"status": "dry-run", "count": args.count, "fixture_kind": kind, "dimensions": [WIDTH, HEIGHT],
                                  "root_template": "/tmp/lwscale.*", "max_fixture_bytes": MAX_FIXTURE_BYTES,
                                  "creates_files": False, "launches_app": False, "touches_real_profile": False}, sort_keys=True))
            else:
                prepare(args.count, kind)
    except (Stop, OSError, ValueError, TypeError, KeyError, UnicodeError) as exc:
        print(f"Refused or incomplete: {exc if isinstance(exc, Stop) else 'bounded operation failed'}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
