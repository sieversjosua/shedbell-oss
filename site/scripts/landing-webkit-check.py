#!/usr/bin/env python3
"""Safari-like check of the landing hero in Playwright WebKit: which source plays, whether it
autoplays and loops, and whether the video's background matches the page's (sampled at the video's
edge in both colour schemes). Usage: python3 -I scripts/landing-webkit-check.py [base_url] [out_dir]
"""
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

base = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8788"
out = Path(sys.argv[2] if len(sys.argv) > 2 else Path(__file__).resolve().parents[2] / "design" / "landing-v3")
out.mkdir(parents=True, exist_ok=True)

with sync_playwright() as p:
    browser = p.webkit.launch()
    for scheme in ("light", "dark"):
        ctx = browser.new_context(viewport={"width": 1440, "height": 900}, color_scheme=scheme, device_scale_factor=1)
        page = ctx.new_page()
        errors: list[str] = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        page.goto(f"{base}/", wait_until="networkidle")
        page.wait_for_timeout(3000)
        state = page.evaluate(
            "() => { const v = document.getElementById('v'); return {src: v.currentSrc, t: v.currentTime, paused: v.paused, ready: v.readyState, loop: v.loop}; }"
        )
        path = out / f"landing-1440x900-{scheme}-webkit.png"
        page.screenshot(path=str(path))
        # Sample the page background just outside the video and the video's own background just inside.
        box = page.evaluate("() => { const r = document.getElementById('v').getBoundingClientRect(); return [r.left, r.top, r.width, r.height]; }")
        from PIL import Image
        im = Image.open(path).convert("RGB")
        x, y, w, h = [int(round(v)) for v in box]
        outside = im.getpixel((x + 8, y - 6))
        inside = im.getpixel((x + 8, y + 6))
        inside_mid = im.getpixel((x + w // 2, y + 4))
        print(scheme, state, "errors:", errors, "page bg:", outside, "video bg:", inside, inside_mid)
        ctx.close()
    # A phone-sized WebKit (iOS Safari's engine) must actually play the portrait MP4: time advances.
    ctx = browser.new_context(viewport={"width": 390, "height": 844}, color_scheme="dark", device_scale_factor=2, has_touch=True)
    page = ctx.new_page()
    page.goto(f"{base}/", wait_until="networkidle")
    page.wait_for_timeout(2500)
    t1 = page.evaluate("() => document.getElementById('v').currentTime")
    page.wait_for_timeout(2000)
    state = page.evaluate("() => { const v = document.getElementById('v'); return {src: v.currentSrc, t: v.currentTime, paused: v.paused, ready: v.readyState, error: v.error && v.error.code}; }")
    page.screenshot(path=str(out / "landing-390x844-dark-webkit.png"))
    print("mobile dark webkit:", state, "advanced:", state["t"] > t1 + 1.0)
    browser.close()
