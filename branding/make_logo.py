"""Draws the gachi logo (three mixer faders with round knobs, which also read as three people
standing side by side) as SVG, PNG and ICO, with no image libraries.

    python branding/make_logo.py

Writes, next to this file:
  gachi-logo.svg / gachi-logo-1024.png   the mark alone, black on a transparent background
  gachi-icon.svg / gachi-icon-1024.png   the app icon: the white mark on a black rounded tile
  gachi-icon-small.svg                   the same with heavier strokes, for 16 to 32 px
                                         (the site's tab icon, the in-app logo)
and the app's own icons in app/icons (32, 128, 256, 512 PNG and icon.ico with 16-256).

The mark is drawn on a 48-unit tile: three tracks, each with a knob at its own height and
the track below the knob filled. A thin ring of the tile's colour keeps each knob apart
from the track above it. Two weights: the regular one, and a heavier one for small sizes.
The 16 and 24 px icons have their parts put on whole pixels so they stay sharp.
Other colourings of the same mark are in logo-colors.html.
"""
import math
import os
import struct
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ICONS = os.path.join(HERE, '..', 'app', 'icons')
TILE = (17, 18, 21)     # the light theme's filled tile, near black
INK = (245, 246, 248)   # the mark on it, near white
DIM = (74, 77, 90)      # the empty part of a track
BLACK = (17, 18, 21)
DIM_ALPHA = 0.28        # the empty part of a track where there is no tile to mix with
CORNER = 6 / 22         # the tile's corner, as a share of its side

TOP, BOTTOM = 11.5, 36.5            # the tracks' ends (centres of their round caps)
KNOBS = (27.5, 16, 21.5)            # each knob's height, left to right
# x of the three tracks, stroke width, knob radius (to the middle of its ring), ring width
REGULAR = ((13.5, 24, 34.5), 3.4, 5.3, 1.6)
SMALL = ((12.5, 24, 35.5), 4.4, 6.0, 1.8)


def shows_track(knob: float, weight) -> bool:
    """Whether any of the empty track shows above a knob at this height (the top one hides it:
    drawing it anyway leaves a sliver over the knob's ring)."""
    _, sw, r, ring = weight
    return knob - r - ring / 2 - (TOP - sw / 2) > 1


def hexc(c) -> str:
    return '#%02x%02x%02x' % c


def svg(tile: bool, weight=REGULAR) -> str:
    xs, sw, r, ring = weight
    tracks = ''.join(f'M{x:g} {TOP}V{BOTTOM}' for x, k in zip(xs, KNOBS) if shows_track(k, weight))
    fills = ''.join(f'M{x:g} {k:g}V{BOTTOM}' for x, k in zip(xs, KNOBS))
    if tile:
        knobs = ''.join(f'<circle cx="{x:g}" cy="{k:g}" r="{r}"/>' for x, k in zip(xs, KNOBS))
        return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48">'
                f'<rect width="48" height="48" rx="{48 * CORNER:.2f}" fill="{hexc(TILE)}"/>'
                f'<g fill="none" stroke-width="{sw}" stroke-linecap="round">'
                f'<path d="{tracks}" stroke="{hexc(DIM)}"/>'
                f'<g fill="{hexc(INK)}" stroke="{hexc(TILE)}" stroke-width="{ring}">{knobs}</g>'
                f'<path d="{fills}" stroke="{hexc(INK)}"/></g></svg>\n')
    # no tile to draw the ring with: it is cut out of the tracks instead
    out, inn = r + ring / 2, r - ring / 2
    holes = ''.join(f'<circle cx="{x:g}" cy="{k:g}" r="{out:g}" fill="#000"/>' for x, k in zip(xs, KNOBS))
    knobs = ''.join(f'<circle cx="{x:g}" cy="{k:g}" r="{inn:g}"/>' for x, k in zip(xs, KNOBS))
    x0, y0 = xs[0] - out - 0.4, TOP - sw / 2 - 0.4
    w, h = xs[-1] + out + 0.4 - x0, BOTTOM + sw / 2 + 0.4 - y0
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{x0:g} {y0:g} {w:g} {h:g}">'
            f'<mask id="m"><rect x="0" y="0" width="48" height="48" fill="#fff"/>{holes}</mask>'
            f'<g fill="none" stroke="{hexc(BLACK)}" stroke-width="{sw}" stroke-linecap="round">'
            f'<path d="{tracks}" stroke-opacity="{DIM_ALPHA}" mask="url(#m)"/>'
            f'<path d="{fills}"/></g>'
            f'<g fill="{hexc(BLACK)}">{knobs}</g></svg>\n')


def parts_px(size: int, tile: bool):
    """The mark as layers of (kind, x, y0, y1, radius) in pixels, bottom layer first.
    kind: 'dim' the empty track, 'ring' the gap around a knob, 'ink' a knob or a filled track."""
    if tile and size <= 24:
        # whole pixels: an even stroke width and knob size, tracks a whole number of pixels apart
        u = size / 48
        w = 2
        knob = 4 if size <= 16 else 6
        step = knob + 1
        cx = size // 2
        top, bottom = round((TOP - 2.2) * u), round((BOTTOM + 2.2) * u)
        out = []
        cols = [(cx + (i - 1) * step, round(k * u)) for i, k in enumerate(KNOBS)]
        for x, k in cols:
            if k - knob / 2 - 1 - top >= 1:
                out.append(('dim', x, top + w / 2, bottom - w / 2, w / 2))
        for x, k in cols:
            out.append(('ring', x, k, k, knob / 2 + 1))
            out.append(('ink', x, k, k, knob / 2))
        for x, k in cols:
            out.append(('ink', x, k, bottom - w / 2, w / 2))
        return out
    weight = SMALL if tile and size <= 32 else REGULAR
    xs, sw, r, ring = weight
    if tile:
        u, ox, oy = size / 48, 0.0, 0.0
    else:
        # the mark alone fills the picture, centred
        left, right = xs[0] - r - ring / 2, xs[-1] + r + ring / 2
        up, down = TOP - sw / 2, BOTTOM + sw / 2
        u = size * 0.94 / max(right - left, down - up)
        ox = (size - (right - left) * u) / 2 - left * u
        oy = (size - (down - up) * u) / 2 - up * u
    out = [('dim', ox + x * u, oy + TOP * u, oy + BOTTOM * u, sw / 2 * u)
           for x, k in zip(xs, KNOBS) if shows_track(k, weight)]
    for x, k in zip(xs, KNOBS):
        out.append(('ring', ox + x * u, oy + k * u, oy + k * u, (r + ring / 2) * u))
        out.append(('ink', ox + x * u, oy + k * u, oy + k * u, (r - ring / 2) * u))
    for x, k in zip(xs, KNOBS):
        out.append(('ink', ox + x * u, oy + k * u, oy + BOTTOM * u, sw / 2 * u))
    return out


def png_bytes(size: int, tile: bool) -> bytes:
    parts = parts_px(size, tile)
    corner = size * CORNER
    rows = []
    for y in range(size):
        row = bytearray([0])  # PNG filter: none
        py = y + 0.5
        near = [p for p in parts if p[2] - p[4] - 1 <= py <= p[3] + p[4] + 1]
        for x in range(size):
            px = x + 0.5
            col, a = (list(TILE), 1.0) if tile else (list(BLACK), 0.0)
            for kind, bx, top, bot, r in near:
                if abs(px - bx) > r + 1:
                    continue
                # anti-aliased coverage from the signed distance (in pixels) to the part
                cov = min(1.0, max(0.0, 0.5 - (math.hypot(px - bx, py - min(max(py, top), bot)) - r)))
                if cov <= 0:
                    continue
                if tile:
                    paint = {'dim': DIM, 'ring': TILE, 'ink': INK}[kind]
                    col = [c * (1 - cov) + p * cov for c, p in zip(col, paint)]
                elif kind == 'ring':
                    a *= 1 - cov
                else:
                    cov *= DIM_ALPHA if kind == 'dim' else 1.0
                    a += (1 - a) * cov
            if tile:
                qx = max(abs(px - size / 2) - (size / 2 - corner), 0)
                qy = max(abs(py - size / 2) - (size / 2 - corner), 0)
                a = min(1.0, max(0.0, 0.5 - (math.hypot(qx, qy) - corner)))
            row += bytes([max(0, min(255, round(c))) for c in col] + [round(a * 255)])
        rows.append(bytes(row))

    def chunk(t, data):
        return struct.pack('>I', len(data)) + t + data + struct.pack('>I', zlib.crc32(t + data) & 0xFFFFFFFF)

    out = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0))
    return out + chunk(b'IDAT', zlib.compress(b''.join(rows), 9)) + chunk(b'IEND', b'')


def ico_bytes(sizes) -> bytes:
    """An .ico holding one PNG per size (Windows Vista and later read these)."""
    pngs = [png_bytes(s, True) for s in sizes]
    head = struct.pack('<HHH', 0, 1, len(sizes))
    offset = 6 + 16 * len(sizes)
    entries = b''
    for s, p in zip(sizes, pngs):
        entries += struct.pack('<BBBBHHII', s % 256, s % 256, 0, 0, 1, 32, len(p), offset)
        offset += len(p)
    return head + entries + b''.join(pngs)


def write(path: str, data: bytes) -> None:
    with open(path, 'wb') as f:
        f.write(data)
    print('wrote', os.path.relpath(path, os.path.join(HERE, '..')))


if __name__ == '__main__':
    for name, tile in (('gachi-logo', False), ('gachi-icon', True)):
        write(os.path.join(HERE, name + '.svg'), svg(tile).encode())
        write(os.path.join(HERE, name + '-1024.png'), png_bytes(1024, tile))
    write(os.path.join(HERE, 'gachi-icon-small.svg'), svg(True, SMALL).encode())
    for file, size in (('32x32.png', 32), ('128x128.png', 128), ('128x128@2x.png', 256), ('icon.png', 512)):
        write(os.path.join(ICONS, file), png_bytes(size, True))
    write(os.path.join(ICONS, 'icon.ico'), ico_bytes([16, 24, 32, 48, 64, 256]))
