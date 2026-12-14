#!/usr/bin/env python3
"""App Store screenshots from the raw simulator captures (see capture.sh).

Usage: compose.py <raw-dir>   (raw-dir holds the ASCaptureTests PNGs, 1320 x 2868)
Writes design/appstore/{6.9,6.5}/{raw,captioned}/0N-<name>.png (RGB, no alpha).
Look: shedbell.com. White paper, black SF Pro Display Semibold caption with tight tracking,
left-aligned over the screen, generous margins, no gradients, no device frame.
"""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

OUT = Path(__file__).resolve().parent.parent
FONT = "/Library/Fonts/SF-Pro-Display-Semibold.otf"

SHOTS = [  # (output name, raw capture, caption lines)
    ("01-inbox", "01-inbox-one", ["Your agent", "needs you"]),
    ("02-live-mac", "02-session", ["Your Mac,", "live"]),
    ("03-click-type-scroll", "03-authorize-zoomed", ["Click, type,", "scroll"]),
    ("04-use-copied-text", "04-chip", ["Codes come back", "with one tap"]),
    ("05-done", "05-done-undo", ["Done. The agent", "continues."]),
]

SIZES = {"6.9": (1320, 2868), "6.5": (1284, 2778)}


def rounded(img: Image.Image, radius: int) -> Image.Image:
    """The screen with the display's rounded corners, on white."""
    scale = 4  # supersampled mask for smooth corners
    mask = Image.new("L", (img.width * scale, img.height * scale), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        (0, 0, mask.width - 1, mask.height - 1), radius=radius * scale, fill=255)
    mask = mask.resize(img.size, Image.LANCZOS)
    paper = Image.new("RGB", img.size, "white")
    paper.paste(img, (0, 0), mask)
    return paper


def draw_tracked(draw: ImageDraw.ImageDraw, xy, text: str, font, tracking: float):
    """Draws text with letter-spacing; glyph positions keep the font's kerning via prefix widths."""
    x, y = xy
    for i, ch in enumerate(text):
        draw.text((x + font.getlength(text[:i]) + tracking * i, y), ch, font=font, fill="black")


def captioned(screen: Image.Image, lines, size) -> Image.Image:
    W, H = size
    u = W / 1320  # layout unit: everything scales with the canvas width
    canvas = Image.new("RGB", size, "white")
    # Screen: fixed slot at the bottom, full screen visible (the Done row must not be cut).
    bottom = round(118 * u)
    top = round(600 * u)
    sh = H - top - bottom
    sw = round(sh * screen.width / screen.height)
    shot = screen.resize((sw, sh), Image.LANCZOS)
    radius = round(55 * 3 * sh / 2868)  # ~55 pt display corner radius at 3x
    x0 = (W - sw) // 2
    canvas.paste(rounded(shot, radius), (x0, top))
    # Caption: two lines, left edge on the screen's left edge, bottom line a fixed gap above it.
    font_size = round(118 * u)
    font = ImageFont.truetype(FONT, font_size)
    tracking = -0.03 * font_size
    leading = round(font_size * 1.06)
    draw = ImageDraw.Draw(canvas)
    ascent, descent = font.getmetrics()
    block_top = top - round(96 * u) - leading * (len(lines) - 1) - ascent
    for i, line in enumerate(lines):
        draw_tracked(draw, (x0, block_top + i * leading), line, font, tracking)
    return canvas


def raw_for(screen: Image.Image, size) -> Image.Image:
    """Scale to the target width; trim the few rows of difference evenly (black margins)."""
    W, H = size
    if screen.size == size:
        return screen.copy()
    h = round(screen.height * W / screen.width)
    scaled = screen.resize((W, h), Image.LANCZOS)
    off = (h - H) // 2
    return scaled.crop((0, off, W, off + H))


def main(raw_dir: Path):
    for key, size in SIZES.items():
        for kind in ("raw", "captioned"):
            (OUT / key / kind).mkdir(parents=True, exist_ok=True)
        for name, source, lines in SHOTS:
            screen = Image.open(raw_dir / f"{source}.png").convert("RGB")
            assert screen.size == (1320, 2868), screen.size
            raw_for(screen, size).save(OUT / key / "raw" / f"{name}.png", optimize=True)
            captioned(screen, lines, size).save(OUT / key / "captioned" / f"{name}.png", optimize=True)
            print(key, name)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
