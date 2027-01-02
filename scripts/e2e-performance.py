#!/usr/bin/env python3
"""Measure one build on a Mac; compare two completed, matching captures. No privilege elevation."""
import argparse
import csv
import json
import math
import os
from pathlib import Path
import platform
import plistlib
import statistics
import subprocess as sp
import time


def power():
    sample = sp.run(["ioreg", "-r", "-c", "AppleSmartBattery", "-a"], capture_output=True, timeout=4, check=True)
    records = plistlib.loads(sample.stdout)
    if not records:
        return None
    battery = records[0]
    if battery.get("ExternalConnected") is not False:
        return None
    current = battery.get("InstantAmperage")
    voltage = battery.get("Voltage")
    if type(current) is not int or type(voltage) is not int:
        return None
    if current >= 1 << 63:
        current -= 1 << 64
    if current >= 0 or current < -25000 or not 1000 <= voltage <= 30000:
        return None
    return -current * voltage / 1000000


def measure(path):
    if platform.system() != "Darwin":
        raise ValueError("Measurement requires a Mac; comparison does not.")
    path = path.absolute()
    sidecar = Path(str(path) + ".power.json")
    if os.path.lexists(path) or os.path.lexists(sidecar):
        raise ValueError("Choose new output paths.")
    model = sp.check_output(["sysctl", "-n", "hw.model"], text=True).strip()
    script = Path(__file__).with_name("qa-performance.sh").resolve()
    readings = []
    with open(sidecar, "x", encoding="utf-8", opener=lambda n, flags: os.open(n, flags, 0o600)) as evidence:
        child = sp.Popen(["bash", script, "--run", "--extended", "--samples", "8", "--output", path])
        try:
            while child.poll() is None:
                try:
                    value = power()
                except (sp.SubprocessError, OSError, ValueError):
                    value = None
                readings.append([int(time.time() * 1000), value])
                time.sleep(1)
        finally:
            # The native harness owns its rollback. Never forcibly terminate it.
            rc = child.wait()
            json.dump({"model": model, "result": rc, "samples": readings}, evidence)
        if rc:
            raise SystemExit(rc)


def parse(path):
    with path.open(encoding="utf-8") as file:
        rows = list(csv.reader(file, delimiter="\t"))
    meta = {r[2]: r[3] for r in rows if len(r) >= 4 and r[0] == "meta"}
    if not meta.get("result", "").startswith("completed") or not meta.get("binary-sha256"):
        raise ValueError(f"{path.name}: incomplete capture")
    with Path(str(path) + ".power.json").open() as file:
        energy = json.load(file)
    if energy["result"]:
        raise ValueError(f"{path.name}: native harness failed")
    start = {r[2][:-6]: (int(r[1]), r[3].split()[0]) for r in rows if r[0] == "state" and r[2].endswith("-start")}
    end = {r[2][:-4]: (int(r[1]), r[3].split()[0]) for r in rows if r[0] == "state" and r[2].endswith("-end")}
    mixed = {r[2] for r in rows if r[0] == "evidence"}
    result = {}
    for r in rows:
        if r[0] != "summary":
            continue
        name = r[2]
        lo, source = start[name]
        hi, other = end[name]
        readings = [v for ms, v in energy["samples"] if lo <= ms <= hi and v is not None and math.isfinite(v)]
        result[name] = (float(r[4]), float(r[7]), statistics.median(readings) if len(readings) >= 3 else None,
                        source if source == other and name not in mixed else None)
    if not result:
        raise ValueError("No complete state summaries.")
    return (energy["model"], meta["platform"], meta.get("sample-count")), meta["binary-sha256"], result


def compare(first, second):
    host, h1, a = parse(first)
    other, h2, b = parse(second)
    if host != other:
        raise ValueError("Hardware, OS or sample count changed; capture both builds with matching conditions.")
    print("before:", h1, "after:", h2)
    print("state\tcpu % before/after\tRSS MiB before/after\twhole-Mac battery W before/after")
    for name in sorted(a.keys() | b.keys()):
        if name not in a or name not in b or not a[name][3] or a[name][3] != b[name][3]:
            print(name + "\tNOT MATCHED")
            continue
        def pair(i):
            return " / ".join("n/a" if v is None else f"{v:.2f}" for v in (a[name][i], b[name][i]))
        print(name, pair(0), pair(1), pair(2), sep="\t")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--measure", type=Path, help="perform the guarded native run on this build; new TSV required")
    modes.add_argument("--compare", nargs=2, type=Path, metavar=("BEFORE", "AFTER"))
    args = parser.parse_args()
    if args.measure:
        measure(args.measure)
    else:
        compare(*args.compare)
