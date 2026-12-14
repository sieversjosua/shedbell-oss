"""Summarizes a spike sender log that contains iOS [view] reports.

Usage: python3 -I summarize.py LOG LABEL [warmup_seconds]
"""
import json
import re
import statistics as st
import sys

log, label = sys.argv[1], sys.argv[2]
warmup = int(sys.argv[3]) if len(sys.argv) > 3 else 6
lines = open(log).read().splitlines()
views = [json.loads(l[7:]) for l in lines if l.startswith("[view] ")]
views = [v for v in views if v.get("fps")][warmup:]
sends = [l for l in lines if l.startswith("[send] ") and " sent=0 " not in l][warmup:]
if not views:
    print(f"{label}: no data")
    sys.exit()


def med(key):
    vals = [v[key] for v in views if v.get(key) is not None]
    return round(st.median(vals), 1) if vals else None


def send_med(key):
    vals = [float(m.group(1)) for l in sends if (m := re.search(rf"{key}=([\d.]+)", l))]
    return round(st.median(vals), 1) if vals else None


frames = sum(v["fps"] for v in views)
hitches = sum(v.get("hitches", 0) for v in views)
print(
    f"{label}: {len(views)}s fps={med('fps')} lat p50={med('lat_p50')} p95={med('lat_p95')} "
    f"worst-second p95={max(v.get('lat_p95') or 0 for v in views)} | delay={med('playout_delay_ms')} "
    f"hitches={hitches} ({100 * hitches / max(frames, 1):.1f}% of frames) "
    f"smooth_seconds={sum(1 for v in views if not v.get('hitches'))}/{len(views)} display_sd={med('display_sd_ms')} "
    f"net_gaps={sum(v.get('stutters', 0) for v in views)} skipped={sum(v.get('skipped', 0) for v in views)} | "
    f"send kbps={send_med('kbps')} target={send_med('target_kbps')} loss%={send_med('loss')} rtt={send_med('rtt_ms')} "
    f"keyframes={sum(int(m.group(1)) for l in sends if (m := re.search(r' key=(\d+)', l)))}"
)
