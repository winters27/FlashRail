"""Makes every size of Flashrail's mark from its vector, the same bytes each run.

    python scripts/make-brand.py           write them
    python scripts/make-brand.py --check   fail if any written file differs from what it would write

The source is `crates/flashrail-native/res/brand/flashrail-mark.svg`: three paths in the brand
render's pixel coordinates. Rendered with resvg at the version
`scripts/requirements-brand.txt` pins (`pip install -r scripts/requirements-brand.txt`); the
script refuses any other, which would render other bytes. `npm run verify:brand` runs `--check`.

What it writes, under `crates/flashrail-native/res/`:

- `icons/icon.ico`, both exes' icon (resource 32512): the mark on a black rounded plate, flat
  silver up to 36 px (so the taskbar's 24, 30 and 36 wear one face), the metal gradient from
  40 px up. Sizes 16, 20, 24, 28, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256.
- `icons/tray-dark.ico` and `icons/tray-light.ico`: the tray's mark with no plate, flat white for
  a dark taskbar and flat near-black for a light one. Sizes 16, 20, 24, 28, 30, 32, 36, 40, 48,
  56, 64.
- `brand/mark.path` and `brand/mark-32.path`: the launcher's flat mark as one path on a 256-unit
  box, the `icons.mark` shape, inked by the theme where it is drawn: the footer's at 20 px, the
  empty list's at 32.
- `brand/png/<name>-<size>.png`: every image the icons hold, to look at.

and `docs/media/logo.png` (512 px, the metal mark on its plate) for the README, and
`packaging/art/setup-<percent>.png`, what stands behind the installer's words at each display
scale: the mark under a soft white light that falls from the top edge, grain only inside the light.

**The small sizes are fitted to the pixel grid.** At 16 px the strokes are about two pixels and
the gaps under one, which antialiasing smears into one gray block. So below 64 px each stroke's
top and foot are moved to whole pixels, every stroke at least two pixels and every gap two, and
the shapes between are stretched to meet them. Each launcher path carries the fitting for the
size it is drawn at, so it lands on whole pixels at 100 % and 200 %.
"""

import importlib.metadata
import io
import re
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# The renderer that wrote the committed bytes: another version renders other bytes.
REQUIREMENTS = ROOT / "scripts" / "requirements-brand.txt"


def pinned_renderer():
    """resvg_py at the version the requirements file pins, or a message naming that file."""
    want = re.search(r"^resvg_py==(\S+)$", REQUIREMENTS.read_text(encoding="utf-8"), re.M).group(1)
    try:
        have = importlib.metadata.version("resvg_py")
    except importlib.metadata.PackageNotFoundError:
        have = None
    if have != want:
        sys.exit(
            f"make-brand: needs resvg_py {want} (found {have or 'none'}): "
            f"pip install -r {REQUIREMENTS.relative_to(ROOT).as_posix()}"
        )
    import resvg_py

    return resvg_py


resvg_py = pinned_renderer()
RES = ROOT / "crates" / "flashrail-native" / "res"
SOURCE = RES / "brand" / "flashrail-mark.svg"

# Each stroke's top and foot, in the source's units, top to bottom.
EDGES = [386.0, 494.0, 534.5, 623.0, 662.5, 732.0]
TOP, BOTTOM, LEFT, RIGHT = 386.0, 912.0, 327.0, 987.0
WIDTH, HEIGHT = RIGHT - LEFT, BOTTOM - TOP

SILVER = "#d6d9de"
WHITE = "#ffffff"
INK = "#1c1c1e"
PLATE = "#050506"
PLATE_RIM = "#2a2b2f"

# Every size Windows asks for from 100 to 400 %: the taskbar's 24, 30, 36, 48, 60, 72 and 96,
# the Start menu's pins at 80 (250 %), the notification area's 16, 20, 24, 28, 32, 36, 40, 48,
# 56 (350 %) and 64, and the shell's others. With no exact match it scales the next size above
# down, which undoes the fitting.
ICON_SIZES = [16, 20, 24, 28, 30, 32, 36, 40, 48, 60, 64, 72, 80, 96, 256]
TRAY_SIZES = [16, 20, 24, 28, 30, 32, 36, 40, 48, 56, 64]
FLAT_BELOW = 40
SNAP_BELOW = 64


def read_source():
    text = SOURCE.read_text(encoding="utf-8")
    paths = re.findall(r'<path id="[a-z]+" d="([^"]+)"/>', text)
    if len(paths) != 3:
        sys.exit(f"{SOURCE} holds {len(paths)} paths, wanted the three strokes")
    stops = re.findall(r'<stop offset="([0-9.]+)" stop-color="(#[0-9a-f]{6})"/>', text)
    gradient = re.search(r'<linearGradient id="metal"[^>]*x1="([0-9.]+)" y1="([0-9.]+)" x2="([0-9.]+)" y2="([0-9.]+)"', text)
    return [parse(d) for d in paths], stops, [float(v) for v in gradient.groups()]


def parse(d):
    """`M`, `L`, `Q`, `C` and `Z` with absolute coordinates, as the source writes them."""
    out = []
    for command, numbers in re.findall(r"([MLQCZ])([^MLQCZ]*)", d):
        values = [float(v) for v in re.findall(r"-?[0-9.]+", numbers)]
        out.append((command, list(zip(values[0::2], values[1::2]))))
    return out


def fitted(size, box, left, top, snap):
    """The map from source units to pixels: the mark scaled to `box` wide at (`left`, `top`),
    each stroke edge on a whole pixel when `snap`."""
    k = box / WIDTH
    natural = [top + (y - TOP) * k for y in EDGES]
    if not snap:
        return lambda x, y: (left + (x - LEFT) * k, top + (y - TOP) * k)
    at = [round(v) for v in natural]
    # Every gap is two pixels: one pixel between the bars leaves the sweeps, which run at about 45
    # degrees, under a pixel apart, and they smear together.
    gap = 2
    for i in range(1, len(at)):
        least = 2 if i % 2 else gap
        at[i] = max(at[i], at[i - 1] + least)
    # Beyond the last foot the tips keep the natural scale; above the first top too.
    keys = [(TOP - 1000.0, at[0] - 1000.0 * k)] + list(zip(EDGES, at)) + [(BOTTOM + 1000.0, at[-1] + (BOTTOM + 1000.0 - EDGES[-1]) * k)]

    def y_of(y):
        for (y0, p0), (y1, p1) in zip(keys, keys[1:]):
            if y <= y1:
                return p0 + (y - y0) * (p1 - p0) / (y1 - y0)
        return keys[-1][1]

    return lambda x, y: (left + (x - LEFT) * k, y_of(y))


def path_data(strokes, at):
    parts = []
    for stroke in strokes:
        for command, points in stroke:
            moved = " ".join(f"{x:.2f},{y:.2f}" for x, y in (at(px, py) for px, py in points))
            parts.append(f"{command}{moved}")
    return "".join(parts).replace(" ", " ")


def mark_svg(size, strokes, stops, gradient, fill, plate, snap):
    """The mark alone (`plate` False) filling the square, or on the black plate."""
    if plate:
        # Fitting makes the small marks taller than drawn, so they start narrower to keep a pixel
        # of plate under the tips; the mark's weight sits in its bars, high in its box, so it is
        # lowered by a twentieth of the plate to look centered.
        box = size * {16: 0.72, 20: 0.74}.get(size, 0.78 if size < FLAT_BELOW else 0.70)
        left = (size - box) / 2
        height = HEIGHT * box / WIDTH
        top = (size - height) / 2 + (size * 0.05 if size >= 32 else 0.0)
    else:
        box = size * (0.88 if size <= 16 else 0.94)
        left = (size - box) / 2
        height = HEIGHT * box / WIDTH
        top = (size - height) / 2
    if snap:
        # Centred on the height the fitting gives, which is more than the drawn one at 16 to 24.
        lowered = size * 0.05 if plate else 0.0
        fitted_height = fitted(size, box, 0, 0, True)(LEFT, BOTTOM)[1]
        left, top = round(left), round((size - fitted_height) / 2 + lowered)
    at = fitted(size, box, left, top, snap)
    d = path_data(strokes, at)
    defs = ""
    paint = fill
    if fill == "metal":
        x1, y1 = at(gradient[0], gradient[1])
        x2, y2 = at(gradient[2], gradient[3])
        stop_text = "".join(f'<stop offset="{o}" stop-color="{c}"/>' for o, c in stops)
        defs = (f'<linearGradient id="m" gradientUnits="userSpaceOnUse" x1="{x1:.2f}" y1="{y1:.2f}" '
                f'x2="{x2:.2f}" y2="{y2:.2f}">{stop_text}</linearGradient>')
        paint = "url(#m)"
    ground = ""
    if plate:
        radius = size * 0.18
        rim = max(1.0, size / 128)
        ground = (f'<rect x="0" y="0" width="{size}" height="{size}" rx="{radius:.2f}" fill="{PLATE}"/>'
                  f'<rect x="{rim / 2:.2f}" y="{rim / 2:.2f}" width="{size - rim:.2f}" height="{size - rim:.2f}" '
                  f'rx="{radius - rim / 2:.2f}" fill="none" stroke="{PLATE_RIM}" stroke-width="{rim:.2f}"/>'
                  if size >= FLAT_BELOW else
                  f'<rect x="0" y="0" width="{size}" height="{size}" rx="{radius:.2f}" fill="{PLATE}"/>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" '
            f'viewBox="0 0 {size} {size}"><defs>{defs}</defs>{ground}'
            f'<path fill="{paint}" d="{d}"/></svg>')


SETUP_SCALES = [100, 125, 150, 175, 200, 300]
SETUP_GROUND = "#111113"


def setup_svg(percent, strokes, stops, gradient):
    """The installer window's picture, 420 by 280 at 100 %. Below 140 it is the plain ground, the
    color `packaging/installer.nsi` draws its words on."""
    s = percent / 100
    width, height = round(420 * s), round(280 * s)
    box = round(76 * s)
    left, top = round((width - box) / 2), round(56 * s)
    at = fitted(width, box, left, top, False)
    x1, y1 = at(gradient[0], gradient[1])
    x2, y2 = at(gradient[2], gradient[3])
    metal = "".join(f'<stop offset="{o}" stop-color="{c}"/>' for o, c in stops)
    fall = "".join(
        f'<stop offset="{step / 10:.1f}" stop-color="#fff" stop-opacity="{(1 - step / 10) ** 2.2:.4f}"/>'
        for step in range(11)
    )
    edge = "".join(
        f'<stop offset="{o}" stop-color="#fff" stop-opacity="{a}"/>'
        for o, a in ((0, 0.05), (0.2, 0.10), (0.5, 0.85), (0.8, 0.10), (1, 0.05))
    )
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"><defs>'
        f'<linearGradient id="m" gradientUnits="userSpaceOnUse" x1="{x1:.2f}" y1="{y1:.2f}" x2="{x2:.2f}" y2="{y2:.2f}">{metal}</linearGradient>'
        f'<radialGradient id="f" gradientUnits="userSpaceOnUse" cx="0" cy="0" r="1" '
        f'gradientTransform="translate({width / 2:.2f} {-14 * s:.2f}) scale({200 * s:.2f} {140 * s:.2f})">{fall}</radialGradient>'
        f'<linearGradient id="e" x1="0" y1="0" x2="1" y2="0">{edge}</linearGradient>'
        f'<filter id="g" x="0" y="0" width="1" height="1" color-interpolation-filters="sRGB">'
        f'<feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="2" seed="7"/>'
        f'<feColorMatrix type="matrix" values="0 0 0 0 1  0 0 0 0 1  0 0 0 0 1  0 0 0 0 0  2.6 0 0 0 -1.05"/></filter>'
        f'<mask id="lit"><rect width="{width}" height="{height}" fill="url(#f)"/></mask></defs>'
        f'<rect width="{width}" height="{height}" fill="{SETUP_GROUND}"/>'
        f'<rect width="{width}" height="{height}" fill="url(#f)" opacity="0.30"/>'
        f'<g mask="url(#lit)"><rect width="{width}" height="{height}" filter="url(#g)" opacity="0.30"/></g>'
        f'<rect width="{width}" height="{max(1, round(s))}" fill="url(#e)"/>'
        f'<path fill="url(#m)" d="{path_data(strokes, at)}"/></svg>'
    )


def render(svg):
    return bytes(resvg_py.svg_to_bytes(svg_string=svg))


def ico(images):
    """An .ico holding each (size, PNG bytes), smallest first."""
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries, blobs = b"", b""
    for size, png in images:
        side = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(png), offset)
        blobs += png
        offset += len(png)
    return header + entries + blobs


def outputs():
    strokes, stops, gradient = read_source()
    files = {}
    icon, tray_dark, tray_light = [], [], []
    for size in ICON_SIZES:
        flat = size < FLAT_BELOW
        snap = size < SNAP_BELOW
        png = render(mark_svg(size, strokes, stops, gradient, SILVER if flat else "metal", True, snap))
        icon.append((size, png))
        files[f"crates/flashrail-native/res/brand/png/icon-{size}.png"] = png
    for size in TRAY_SIZES:
        for name, color, into in (("tray-dark", WHITE, tray_dark), ("tray-light", INK, tray_light)):
            png = render(mark_svg(size, strokes, stops, gradient, color, False, True))
            into.append((size, png))
            files[f"crates/flashrail-native/res/brand/png/{name}-{size}.png"] = png
    files["crates/flashrail-native/res/icons/icon.ico"] = ico(icon)
    files["crates/flashrail-native/res/icons/tray-dark.ico"] = ico(tray_dark)
    files["crates/flashrail-native/res/icons/tray-light.ico"] = ico(tray_light)

    # The launcher's paths, each fitted at the size it is drawn at (the footer's 20 px, the empty
    # list's 32), then written on the 256-unit box `icons.mark` draws.
    for nominal, name in ((20, "mark.path"), (32, "mark-32.path")):
        box = nominal * 0.94
        left, top = round((nominal - box) / 2), round((nominal - HEIGHT * box / WIDTH) / 2)
        at = fitted(nominal, box, left, top, True)
        scale = 256 / nominal
        path = path_data(strokes, lambda x, y, at=at, scale=scale: tuple(v * scale for v in at(x, y)))
        files[f"crates/flashrail-native/res/brand/{name}"] = path.encode("ascii")

    files["docs/media/logo.png"] = render(mark_svg(512, strokes, stops, gradient, "metal", True, False))
    for percent in SETUP_SCALES:
        files[f"packaging/art/setup-{percent}.png"] = render(setup_svg(percent, strokes, stops, gradient))
    return files


def main():
    check = "--check" in sys.argv
    stale = []
    written = outputs()
    if check:
        # A size dropped from the lists leaves its picture behind, out of step with the icons.
        pictures = ROOT / "crates/flashrail-native/res/brand/png"
        for path in sorted(pictures.glob("*")):
            relative = path.relative_to(ROOT).as_posix()
            if relative not in written:
                print(f"make-brand: {relative} is not one this script writes", file=sys.stderr)
                stale.append(relative)
    for relative, data in written.items():
        path = ROOT / relative
        if check:
            if not path.exists() or path.read_bytes() != data:
                stale.append(relative)
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists() or path.read_bytes() != data:
            path.write_bytes(data)
            print(f"wrote {relative} ({len(data)} bytes)")
    if stale:
        for one in stale:
            if one in written:
                print(f"make-brand: {one} is not what the vector makes", file=sys.stderr)
        sys.exit(1)
    if check:
        print("make-brand: every file is what the vector makes")


if __name__ == "__main__":
    main()
