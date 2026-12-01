"""Makes the editor's icon from its emblem, assets/emblem.svg: the emblem in black on a white tile with
rounded corners, so that it shows on a dark taskbar as well as on a light one.

    python scripts/make_icon.py [--preview <file.png>]

writes assets/icon.ico, sizes 16 to 256; assets/icon.res, the same as a Windows resource, which the
build links into dicing_splicing.exe (build.rs); and assets/icon-64.png, the window's icon.
--preview also draws every size on a light and a dark ground. Needs Python 3 and numpy.

It draws what the emblem uses, and nothing else: rect (x, y, width, height, rx), polygon, a transform
of translate and rotate, a group's fill, and a mask whose white keeps and black cuts away.
"""
import argparse
import math
import re
import struct
import xml.etree.ElementTree as ET
import zlib
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
SVG = "{http://www.w3.org/2000/svg}"
SIZES = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
# Smaller than this, a size is stored as a bitmap, larger as PNG: both as Windows reads icons.
PNG_FROM = 64
SAMPLES = 8
# The tile, in units of a 256 px icon: its margin, its corners, how large the emblem is on it, and the
# least area of what the mask cuts away that is still cut. Small icons have the emblem larger, and no
# perforation: a few pixels can't show it.
LAYOUTS = [
    (24, dict(margin=0, radius=48, scale=0.94, least_cut=400)),
    (40, dict(margin=4, radius=46, scale=0.84, least_cut=0)),
    (256, dict(margin=8, radius=44, scale=0.72, least_cut=0)),
]
TILE_FILL = (250, 250, 250)
TILE_EDGE = (190, 190, 190)
TILE_EDGE_WIDTH = 3.0


def transform_of(text):
    """`translate(a b) rotate(d)`, either or both, as (a, b, d)."""
    tx = ty = angle = 0.0
    for name, args in re.findall(r"(\w+)\(([^)]*)\)", text or ""):
        numbers = [float(n) for n in re.split(r"[\s,]+", args.strip()) if n]
        if name == "translate":
            tx, ty = numbers[0], numbers[1] if len(numbers) > 1 else 0.0
        elif name == "rotate":
            angle = numbers[0]
        else:
            raise ValueError(f"the transform {name} is not drawn")
    return tx, ty, angle


def local(x, y, transform):
    """Points of the drawing as the shape's own: the transform undone."""
    tx, ty, angle = transform
    a = math.radians(angle)
    dx, dy = x - tx, y - ty
    return dx * math.cos(a) + dy * math.sin(a), -dx * math.sin(a) + dy * math.cos(a)


def inside(element, x, y):
    """Which of the points the shape covers."""
    x, y = local(x, y, transform_of(element.get("transform")))
    tag = element.tag.replace(SVG, "")
    if tag == "rect":
        left, top = float(element.get("x", 0)), float(element.get("y", 0))
        width, height = float(element.get("width")), float(element.get("height"))
        r = min(float(element.get("rx", 0)), width / 2, height / 2)
        cx, cy = left + width / 2, top + height / 2
        dx = np.maximum(np.abs(x - cx) - (width / 2 - r), 0)
        dy = np.maximum(np.abs(y - cy) - (height / 2 - r), 0)
        within = (np.abs(x - cx) <= width / 2) & (np.abs(y - cy) <= height / 2)
        return within & (dx * dx + dy * dy <= r * r)
    if tag == "polygon":
        numbers = [float(n) for n in re.split(r"[\s,]+", element.get("points").strip())]
        points = list(zip(numbers[0::2], numbers[1::2]))
        result = np.zeros(x.shape, bool)
        for (x1, y1), (x2, y2) in zip(points, points[1:] + points[:1]):
            if y1 == y2:
                continue
            crosses = (y1 > y) != (y2 > y)
            result ^= crosses & (x < (x2 - x1) * (y - y1) / (y2 - y1) + x1)
        return result
    raise ValueError(f"the element {tag} is not drawn")


def shapes(node, fill=None):
    """The shapes under `node`, each with its fill."""
    for child in node:
        tag = child.tag.replace(SVG, "")
        own = child.get("fill", fill)
        if tag == "g":
            yield from shapes(child, own)
        elif tag in ("rect", "polygon"):
            yield child, own


def is_white(fill):
    return (fill or "#000").lower() in ("#fff", "#ffffff", "white")


def area(element):
    return float(element.get("width", 0)) * float(element.get("height", 0)) if element.tag == SVG + "rect" else math.inf


def emblem_ink(svg, x, y, least_cut):
    """Which points of the drawing are black. Cuts of a mask smaller than `least_cut` are left out."""
    masks = {mask.get("id"): mask for mask in svg.iter(SVG + "mask")}
    ink = np.zeros(x.shape, bool)
    for element, fill in shapes([child for child in svg if child.tag != SVG + "defs"]):
        covered = inside(element, x, y)
        mask = re.fullmatch(r"url\(#(.+)\)", element.get("mask", ""))
        if mask:
            kept = np.zeros(x.shape, bool)
            for cut, cut_fill in shapes(masks[mask.group(1)]):
                if not is_white(cut_fill) and area(cut) < least_cut:
                    continue
                part = inside(cut, x, y)
                kept = (kept & ~part) | (part & is_white(cut_fill))
            covered &= kept
        ink |= covered
    return ink


def rounded_square(x, y, edge, radius):
    """Which points the tile from `edge` to 256 - `edge` covers, with corners of `radius`."""
    half = 128 - edge
    dx = np.maximum(np.abs(x - 128) - (half - radius), 0)
    dy = np.maximum(np.abs(y - 128) - (half - radius), 0)
    return (np.abs(x - 128) <= half) & (np.abs(y - 128) <= half) & (dx * dx + dy * dy <= radius * radius)


def draw(svg, size):
    """The icon of `size` px: RGBA, rows from the top."""
    layout = next(layout for largest, layout in LAYOUTS if size <= largest)
    n = size * SAMPLES
    # The centres of the samples, in units of a 256 px icon.
    coords = (np.arange(n) + 0.5) / n * 256
    x, y = np.meshgrid(coords, coords)
    tile = rounded_square(x, y, layout["margin"], layout["radius"])
    inner = rounded_square(x, y, layout["margin"] + TILE_EDGE_WIDTH, layout["radius"] - TILE_EDGE_WIDTH)
    scale = layout["scale"]
    ink = tile & emblem_ink(svg, (x - 128) / scale + 128, (y - 128) / scale + 128, layout["least_cut"])
    color = np.zeros((n, n, 3))
    color[inner] = TILE_FILL
    color[tile & ~inner] = TILE_EDGE
    color[ink] = (0, 0, 0)
    alpha = tile.astype(float)
    # Each pixel is the mean of its samples, the colours weighed by how much of it they cover.
    blocks = lambda a: a.reshape(size, SAMPLES, size, SAMPLES, *a.shape[2:]).mean(axis=(1, 3))
    alpha_mean = blocks(alpha)
    premultiplied = blocks(color * alpha[..., None])
    rgb = np.where(alpha_mean[..., None] > 0, premultiplied / np.maximum(alpha_mean[..., None], 1e-9), 0)
    rgba = np.concatenate([rgb, alpha_mean[..., None] * 255], axis=2)
    return np.clip(np.rint(rgba), 0, 255).astype(np.uint8)


def png(rgba):
    height, width = rgba.shape[:2]
    rows = b"".join(b"\0" + rgba[row].tobytes() for row in range(height))
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def bitmap(rgba):
    """A size as an icon's bitmap: the header, BGRA rows from the bottom, then the mask."""
    size = rgba.shape[0]
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = rgba[::-1][..., [2, 1, 0, 3]].tobytes()
    row_bytes = (size + 31) // 32 * 4
    mask = bytearray()
    for row in rgba[::-1]:
        bits = np.packbits(row[:, 3] == 0)
        mask += bits.tobytes().ljust(row_bytes, b"\0")
    return header + pixels + bytes(mask)


def entry_size(size):
    return 0 if size >= 256 else size


def ico(images):
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    for size, data in images:
        entries += struct.pack("<BBBBHHII", entry_size(size), entry_size(size), 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return header + entries + b"".join(data for _, data in images)


def resource(kind, name, data, flags):
    """One entry of a .res file: its header, then the data, to a whole number of four bytes."""
    header = struct.pack("<II", len(data), 32) + struct.pack("<HHHH", 0xFFFF, kind, 0xFFFF, name)
    header += struct.pack("<IHHII", 0, flags, 0x0409, 0, 0)
    return header + data + b"\0" * (-len(data) % 4)


def res(images):
    """RT_ICON for each size, then RT_GROUP_ICON 1, which the file manager shows as the program's."""
    out = resource(0, 0, b"", 0)
    group = struct.pack("<HHH", 0, 1, len(images))
    for number, (size, data) in enumerate(images, start=1):
        out += resource(3, number, data, 0x1010)
        group += struct.pack("<BBBBHHIH", entry_size(size), entry_size(size), 0, 0, 1, 32, len(data), number)
    return out + resource(14, 1, group, 0x1030)


def preview(drawn, path):
    """Every size, on a light and on a dark ground, side by side."""
    gap = 12
    width = sum(SIZES) + gap * (len(SIZES) + 1)
    height = max(SIZES) + 2 * gap
    sheet = np.zeros((height * 2, width, 3))
    for row, ground in enumerate([(255, 255, 255), (32, 32, 32)]):
        sheet[row * height:(row + 1) * height] = ground
        left = gap
        for size in SIZES:
            rgba = drawn[size].astype(float)
            top = row * height + gap + (max(SIZES) - size) // 2
            area = sheet[top:top + size, left:left + size]
            a = rgba[..., 3:4] / 255
            area[:] = rgba[..., :3] * a + area * (1 - a)
            left += size + gap
    alpha = np.full(sheet.shape[:2] + (1,), 255)
    path.write_bytes(png(np.concatenate([np.rint(sheet), alpha], axis=2).astype(np.uint8)))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--preview", type=Path)
    args = parser.parse_args()
    svg = ET.parse(ROOT / "assets" / "emblem.svg").getroot()
    drawn = {size: draw(svg, size) for size in SIZES}
    images = [(size, png(drawn[size]) if size >= PNG_FROM else bitmap(drawn[size])) for size in SIZES]
    (ROOT / "assets" / "icon.ico").write_bytes(ico(images))
    (ROOT / "assets" / "icon.res").write_bytes(res(images))
    (ROOT / "assets" / "icon-64.png").write_bytes(png(drawn[64]))
    if args.preview:
        preview(drawn, args.preview)
    print("assets/icon.ico, assets/icon.res, assets/icon-64.png")


if __name__ == "__main__":
    main()
