#!/usr/bin/env python3
"""Checks that the landing page fetches only the posters its visitor sees: the right width, colour
scheme and reduced-motion variant, with and without JavaScript. The variants are named in
public/index.html and in public/assets/home.js; this fails when the two drift apart.

Usage: python3 -I scripts/landing-posters-check.py [base_url]
Default base_url http://127.0.0.1:8788 (wrangler dev).
"""
import sys
from itertools import product

from playwright.sync_api import sync_playwright

base = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8788"
failed = False

with sync_playwright() as p:
    for engine in (p.chromium, p.webkit):
        browser = engine.launch()
        # 700 and 701 are the two sides of the breakpoint.
        for width, scheme, motion, script in product((390, 700, 701, 1440), ("light", "dark"), ("no-preference", "reduce"), (True, False)):
            ctx = browser.new_context(
                viewport={"width": width, "height": 844}, color_scheme=scheme, reduced_motion=motion, java_script_enabled=script,
            )
            page = ctx.new_page()
            fetched: set[str] = set()
            page.on("request", lambda r: fetched.add(r.url.removeprefix(base)) if "/media/" in r.url and ".webp" in r.url else None)
            page.goto(f"{base}/", wait_until="load")
            page.wait_for_timeout(300)
            variant = f"{'mobile' if width <= 700 else 'desktop'}-{scheme}{'-still' if motion == 'reduce' else ''}"
            expected = {f"/media/{story}-{variant}.webp?v=4" for story in ("hero", "code")}
            if fetched != expected:
                failed = True
                print(f"FAIL {engine.name} {width} {scheme} motion={motion} script={script}: fetched {sorted(fetched)}")
            ctx.close()
        browser.close()

print("wrong posters fetched" if failed else "every visitor fetches only the two posters they see")
sys.exit(failed)
