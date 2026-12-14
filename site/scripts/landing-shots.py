#!/usr/bin/env python3
"""Screenshots of the landing page at review sizes, light and dark, with the hero loop frozen at
a given second (?t=) so the shot is repeatable; plus a console-error and failed-request check.

Usage: python3 -I scripts/landing-shots.py [base_url] [out_dir]
Default base_url http://127.0.0.1:8788 (wrangler dev), out_dir ../design/landing-v3.
"""
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

base = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8788"
out = Path(sys.argv[2] if len(sys.argv) > 2 else Path(__file__).resolve().parents[2] / "design" / "landing-v3")
out.mkdir(parents=True, exist_ok=True)

viewports = {"1440x900": (1440, 900, False), "1920x1080": (1920, 1080, False), "390x844": (390, 844, True)}
schemes = ["light", "dark"]
moments = {"open": 0.2, "key": 9.2}

problems: list[str] = []
with sync_playwright() as p:
    browser = p.chromium.launch()
    for vp_name, (w, h, mobile) in viewports.items():
        for scheme in schemes:
            ctx = browser.new_context(
                viewport={"width": w, "height": h}, color_scheme=scheme, device_scale_factor=2,
                is_mobile=mobile, has_touch=mobile,
            )
            page = ctx.new_page()
            page.on("console", lambda m: problems.append(f"console {m.type}: {m.text}") if m.type in ("error", "warning") else None)
            page.on("pageerror", lambda e: problems.append(f"pageerror: {e}"))
            page.on("response", lambda r: problems.append(f"HTTP {r.status} {r.url}") if r.status >= 400 else None)
            for label, t in moments.items():
                page.goto(f"{base}/?t={t}", wait_until="networkidle")
                page.wait_for_function(
                    "(t) => { const v = document.getElementById('v'); return v.readyState >= 2 && v.paused && v.currentTime >= t; }",
                    arg=t, timeout=30000,
                )
                page.wait_for_timeout(200)
                path = out / f"landing-{vp_name}-{scheme}-{label}.png"
                page.screenshot(path=str(path))
                print(path)
            src = page.evaluate("() => document.getElementById('v').currentSrc")
            print(f"  {vp_name} {scheme} plays {src}")
            ctx.close()
    # reduced motion: nothing loads, the key-moment still shows
    ctx = browser.new_context(viewport={"width": 1440, "height": 900}, color_scheme="light", device_scale_factor=2, reduced_motion="reduce")
    page = ctx.new_page()
    page.goto(f"{base}/", wait_until="networkidle")
    page.wait_for_timeout(300)
    path = out / "landing-1440x900-light-reduced-motion.png"
    page.screenshot(path=str(path))
    print(path, "poster:", page.evaluate("() => document.getElementById('v').poster"), "sources:", page.evaluate("() => document.querySelectorAll('#v source').length"))
    ctx.close()
    browser.close()

print("\n".join(problems) if problems else "no console errors, no failed requests")
