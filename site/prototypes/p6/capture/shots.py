#!/usr/bin/env python3
"""Screenshots of the prototype at frozen moments (?t=seconds) at 2x, light and dark, desktop and mobile.
Serve site/prototypes first:  python3 -m http.server 8787 --bind 127.0.0.1   (from site/prototypes)
Usage: shots.py <out-dir>  -> p6-{desktop,mobile}-{light,dark}-{start,open,tap,final}.png"""
import asyncio, sys
from playwright.async_api import async_playwright
URL = "http://127.0.0.1:8787/p6/"
MOMENTS = {"start": 1.5, "open": 4.0, "tap": 9.3, "final": 18.0}
SIZES = {"desktop": (1440, 900, False), "mobile": (390, 844, True)}
async def main(out):
    async with async_playwright() as p:
        b = await p.chromium.launch()
        for scheme in ("light", "dark"):
            for name, (w, h, mobile) in SIZES.items():
                ctx = await b.new_context(viewport={"width": w, "height": h}, device_scale_factor=2, is_mobile=mobile, has_touch=mobile, color_scheme=scheme)
                pg = await ctx.new_page()
                for label, t in MOMENTS.items():
                    await pg.goto(f"{URL}?t={t}")
                    await pg.wait_for_function("(t) => { const v = document.getElementById('v'); return v.readyState >= 2 && Math.abs(v.currentTime - t) < 0.05; }", arg=t, timeout=15000)
                    await pg.wait_for_timeout(150)
                    path = f"{out}/p6-{name}-{scheme}-{label}.png"
                    await pg.screenshot(path=path); print(path)
                await ctx.close()
        await b.close()
asyncio.run(main(sys.argv[1] if len(sys.argv) > 1 else "/tmp/p6-shots"))
