"""Render the real shots executable at each split and size, then index its full-size captures."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import os
import string
import subprocess
import sys

from PIL import Image, ImageDraw, ImageFont, ImageOps

SIZES = [(1024, 640), (1280, 800), (1440, 900), (1920, 1080), (2560, 1440), (900, 1200)]
PROFILES = {
    "narrow-tall": "Narrow sidebar · tall editor",
    "wide-short": "Wide sidebar · short editor",
    "narrow-short": "Narrow sidebar · short editor",
    "wide-tall": "Wide sidebar · tall editor",
}
CELL_W, CELL_H = 340, 224


def render(job):
    binary, root, width, height, profile = job
    folder = root / "windows" / f"{width}x{height}" / profile
    folder.mkdir(parents=True, exist_ok=True)
    subprocess.run([binary, "--layout-cell", folder, str(width), str(height), profile], check=True)


def sheets(root):
    directory = root / "sheets"
    directory.mkdir(exist_ok=True)
    first = root / "windows/1024x640/narrow-tall"
    scenes = sorted(p.name.removesuffix("-light-1x.png") for p in first.glob("*-light-1x.png"))
    assert scenes, "no windows captured"
    index = ["# Mallard window layouts", "", "Open a sheet, then select a cell for the original device-pixel capture.", "",
             "| Screen | Light | Dark |", "| --- | --- | --- |"]
    font = ImageFont.load_default(size=16)
    for scene in scenes:
        index.append(f"| {scene} | [Light](sheets/{scene}-light.md) | [Dark](sheets/{scene}-dark.md) |")
        for theme in ("light", "dark"):
            image = Image.new("RGB", (6 * CELL_W, 2 * len(PROFILES) * CELL_H + 40), "#26282b")
            draw = ImageDraw.Draw(image)
            title = f"{scene} · {theme}"
            draw.text((8, 9), title, font=font, fill="white")
            links = [f"# {title}", "", f"![{title}]({scene}-{theme}.png)", "",
                     "| Layout | " + " | ".join(f"{w} × {h}" for w, h in SIZES) + " |",
                     "| --- " * 7 + "|"]
            for i, (profile, description) in enumerate(PROFILES.items()):
                for scale in (1, 2):
                    row = i * 2 + scale
                    cells = [f"{description} · {scale}×"]
                    for col, (w, h) in enumerate(SIZES):
                        cell = f"{string.ascii_uppercase[col]}{row}"
                        path = root / "windows" / f"{w}x{h}" / profile / f"{scene}-{theme}-{scale}x.png"
                        with Image.open(path) as full:
                            assert full.size == (w * scale, h * scale), path
                            thumb = ImageOps.contain(full.convert("RGB"), (CELL_W - 12, CELL_H - 33))
                        x, y = col * CELL_W, (row - 1) * CELL_H + 40
                        draw.text((x + 6, y), f"{cell}   {w} x {h}   {profile}   {scale}x", font=font, fill="white")
                        image.paste(thumb, (x + (CELL_W - thumb.width) // 2, y + 24))
                        cells.append(f"[{cell}](../{path.relative_to(root).as_posix()})")
                    links.append("| " + " | ".join(cells) + " |")
            image.save(directory / f"{scene}-{theme}.png")
            (directory / f"{scene}-{theme}.md").write_text("\n".join(links) + "\n")
    (root / "README.md").write_text("\n".join(index) + "\n")


if __name__ == "__main__":
    binary, root = sys.argv[1], Path(sys.argv[2]).resolve()
    jobs = [(binary, root, w, h, profile) for w, h in SIZES for profile in PROFILES]
    with ThreadPoolExecutor(max_workers=min(4, os.cpu_count() or 1)) as executor:
        list(executor.map(render, jobs))
    sheets(root)
