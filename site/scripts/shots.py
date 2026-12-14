"""Screenshots of the site at desktop and phone widths, light and dark, plus a console-error check.

Usage: python3 -I scripts/shots.py [base_url] [out_dir]
Default base_url http://127.0.0.1:8788 (wrangler dev), out_dir ../design/site-screens.
"""
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

base = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:8788"
out = Path(sys.argv[2] if len(sys.argv) > 2 else Path(__file__).resolve().parents[2] / "design" / "site-screens")
out.mkdir(parents=True, exist_ok=True)

pages = {"index": "/", "download": "/download", "privacy": "/privacy", "imprint": "/imprint"}
viewports = {"desktop": (1440, 900), "mobile": (390, 844)}
schemes = ["light", "dark"]

problems: list[str] = []
with sync_playwright() as p:
    browser = p.chromium.launch()
    for vp_name, (w, h) in viewports.items():
        for scheme in schemes:
            ctx = browser.new_context(viewport={"width": w, "height": h}, color_scheme=scheme, device_scale_factor=2)
            page = ctx.new_page()
            page.on("console", lambda m: problems.append(f"console {m.type}: {m.text}") if m.type in ("error", "warning") else None)
            page.on("pageerror", lambda e: problems.append(f"pageerror: {e}"))
            page.on("response", lambda r: problems.append(f"HTTP {r.status} {r.url}") if r.status >= 400 else None)
            for name, path in pages.items():
                page.goto(base + path, wait_until="networkidle")
                # Full-page captures don't scroll, so make lazy images load now.
                page.evaluate("() => document.querySelectorAll('img[loading=lazy]').forEach(i => { i.loading = 'eager'; })")
                page.wait_for_function("() => [...document.images].every(i => i.complete && i.naturalWidth > 0)")
                page.wait_for_timeout(300)
                # Full page at desktop; the phone gets a full page too so the whole flow is visible.
                page.screenshot(path=str(out / f"{name}-{vp_name}-{scheme}.png"), full_page=True)
                if vp_name == "desktop" and name == "index":
                    page.screenshot(path=str(out / f"{name}-{vp_name}-{scheme}-fold.png"), full_page=False)
            ctx.close()
    browser.close()

print(f"wrote screenshots to {out}")
if problems:
    print("PROBLEMS:")
    for line in dict.fromkeys(problems):
        print(" ", line)
    sys.exit(1)
print("no console errors, no failed requests")
