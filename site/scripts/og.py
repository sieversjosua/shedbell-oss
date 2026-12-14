"""Renders assets/img/og.png (1200x630) from an inline HTML template. Usage: python3 -I scripts/og.py"""
from pathlib import Path
from playwright.sync_api import sync_playwright

out = Path(__file__).resolve().parents[1] / "public" / "assets" / "img" / "og.png"
html = """<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;width:1200px;height:630px;background:#000;color:#fff;
font-family:-apple-system,BlinkMacSystemFont,"SF Pro Display","Segoe UI",Roboto,Helvetica,Arial,sans-serif}
.w{position:absolute;inset:0;padding:80px 96px;display:flex;flex-direction:column;justify-content:space-between}
.brand{display:flex;align-items:center;gap:22px;font-size:40px;font-weight:600;letter-spacing:-0.01em}
svg{width:64px;height:64px}
h1{margin:0;font-size:84px;line-height:1.05;letter-spacing:-0.035em;font-weight:600;max-width:11em}
p{margin:0;font-size:30px;color:#9d9d9d;letter-spacing:-0.01em}
</style></head><body><div class="w">
<div class="brand"><svg viewBox="0 0 100 100"><path d="M18 50 L68 34 L68 80 L18 80 Z" fill="#fff" stroke="#fff" stroke-width="8" stroke-linejoin="round"/><circle cx="72" cy="27" r="10.5" fill="#fff"/></svg>Shedbell</div>
<div><h1>When the agent gets stuck, your phone rings.</h1></div>
<p>macOS and iPhone · Runs inside your Tailscale tailnet</p>
</div></body></html>"""
with sync_playwright() as p:
    b = p.chromium.launch()
    page = b.new_page(viewport={"width": 1200, "height": 630})
    page.set_content(html)
    page.screenshot(path=str(out))
    b.close()
print("wrote", out, out.stat().st_size // 1024, "KB")
