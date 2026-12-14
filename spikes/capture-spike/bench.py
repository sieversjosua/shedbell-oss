"""Runs the spike under several configurations and summarizes steady-state numbers.

Expects the source and viewer Chrome windows to be open already (the viewer reconnects on restart).
Usage: python3 -I bench.py [seconds_per_run]
"""
import json
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
BIN = HERE / "target" / "release" / "capture-spike"
SECONDS = int(sys.argv[1]) if len(sys.argv) > 1 else 14
WARMUP = 9

CONFIGS = {
    "60fps 2x": [],
    "60fps 2x speed": ["--speed", "1"],
    "120fps 2x": ["--fps", "120"],
    "60fps 1x": ["--scale", "1"],
}


def run(args):
    proc = subprocess.Popen([BIN, *args], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    lines = []
    start = time.time()
    try:
        for line in proc.stdout:
            lines.append((time.time() - start, line.rstrip()))
            if time.time() - start > SECONDS:
                break
    finally:
        proc.terminate()
        proc.wait()
    return lines


def summarize(lines):
    views = [json.loads(l[7:]) for t, l in lines if l.startswith("[view] ") and t > WARMUP]
    sends = [l for t, l in lines if l.startswith("[send] ") and t > WARMUP]
    errors = [l for _, l in lines if "rejected" in l or "error" in l]
    def med(key):
        vals = [v[key] for v in views if v.get(key) is not None]
        return round(statistics.median(vals), 1) if vals else None
    enc = [float(m.group(1)) for s in sends if (m := re.search(r"encode_ms avg=([\d.]+)", s))]
    sent = [int(m.group(1)) for s in sends if (m := re.search(r"sent=(\d+)", s))]
    return {
        "samples": len(views),
        "sent_fps": statistics.median(sent) if sent else None,
        "shown_fps": med("fps"),
        "lat_p50": med("lat_p50"),
        "lat_p95": med("lat_p95"),
        "rx_to_display": med("rx_to_display_p50"),
        "jitter_ms": med("jitter_ms"),
        "decode_ms": med("decode_ms"),
        "encode_ms": round(statistics.median(enc), 2) if enc else None,
        "kbps": med("kbps"),
        "dropped": sum(v.get("dropped", 0) for v in views),
        "freezes": sum(v.get("freezes", 0) for v in views),
        "errors": errors[:3],
    }


for name, args in CONFIGS.items():
    print(name, json.dumps(summarize(run(args))), flush=True)
    time.sleep(1.5)
