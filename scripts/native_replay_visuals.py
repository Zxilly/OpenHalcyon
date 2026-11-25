"""Conservative digits and equipment reader for the witnessed 147219 LAN UI."""
import json
from functools import lru_cache
from pathlib import Path

from PIL import Image

from native_replay_viewport import align, native_inset, open_rgb
GLYPH_SIZE = (16, 24)
PROFILE = Path(__file__).with_name("native_replay_digits.json")


@lru_cache(maxsize=1)
def profile():
    return json.loads(PROFILE.read_text(encoding="ascii"))


def screen(path):
    image = open_rgb(path)
    return align(image, native_inset(image))


def bright(pixel, tone, level):
    r, g, b = pixel
    if tone == "blue":
        return g >= level and g > r * 1.12 and b > r * 1.18
    if tone == "red":
        return r >= level and r > g * 1.08 and r > b * 1.17
    return min(pixel) >= level and max(pixel) - min(pixel) < 34


def glyph_feature(mask):
    box = mask.getbbox()
    glyph = mask.crop(box)
    square = glyph.resize(GLYPH_SIZE, Image.Resampling.BOX)
    return [round(glyph.width / glyph.height, 3), "".join("1" if x >= 128 else "0" for x in square.getdata())]


def glyphs(image, box, tone, level, min_height):
    region = image.crop(box)
    mask = Image.new("L", region.size)
    mask.putdata([255 if bright(pixel, tone, level) else 0 for pixel in region.getdata()])
    columns = [sum(mask.getpixel((x, y)) != 0 for y in range(mask.height)) for x in range(mask.width)]
    start = None
    parts = []
    for n, count in enumerate([*columns, 0]):
        if count >= 2:
            if start is None:
                start = n
        elif start is not None:
            glyph = mask.crop((start, 0, n, mask.height))
            _, top, _, bottom = glyph.getbbox()
            if bottom - top >= min_height:
                parts.append((bottom - top, glyph_feature(glyph)))
            start = None
    return parts


def recognize(image, box, tone, levels, min_height, colon=False, max_height=None):
    templates = profile()["digits"]
    results = set()
    for level in levels:
        parts = [part for part in glyphs(image, box, tone, level, min_height)
                 if max_height is None or part[0] <= max_height]
        tallest = max((height for height, _ in parts), default=0)
        value = ""
        for height, (width, bits) in parts:
            if width >= .78:
                continue
            if colon and width <= .24 and height < tallest * .83:
                value += ":"
                continue
            distances = sorted((min(sum(a != b for a, b in zip(bits, other_bits, strict=True)) / len(bits)
                                    + min(abs(width - other_width), .5) * .3
                                    for other_width, other_bits in variants), digit)
                               for digit, variants in templates.items())
            if distances[0][0] > .24 or distances[1][0] - distances[0][0] < .032:
                break
            value += distances[0][1]
        else:
            if value and (timer(value) is not None if colon else number(value) is not None):
                results.add(value)
    return results.pop() if len(results) == 1 else None


def timer(value):
    if value and len(parts := value.split(":")) == 2 and len(parts[1]) == 2:
        if all(part.isdecimal() for part in parts) and int(parts[1]) < 60:
            return int(parts[0]) * 60 + int(parts[1])
    return None


def number(value):
    return int(value) if value and value.isdecimal() and len(value) <= 2 else None


def equipment(image, x, y):
    # The black disc at the center of a vacant slot is absent from equipped slots.
    center = image.crop((x - 13, y - 13, x + 14, y + 14))
    pixels = list(center.getdata())
    light = sum(max(pixel) >= 38 for pixel in pixels) / len(pixels)
    if light < .025:
        return 0
    if light > .35:
        return 1
    return None


def board(path, include_seats=True):
    image = screen(path)
    scores = [number(recognize(image, box, tone, levels, 44, max_height=55))
              for box, tone, levels in (((1004, 191, 1110, 255), "blue", (95, 105, 115)),
                                         ((1147, 191, 1234, 255), "red", (150, 160, 170)))]
    clock_box = (1077, 263, 1178, 297)
    duration = timer(recognize(image, clock_box, "white", (125, 135, 145), 12, colon=True))
    dim_clock = duration is None
    if dim_clock:
        # Terrain can dim the clock on either native results screen.
        # Require two separate masks to yield the same complete value.
        dimmed = [timer(recognize(image, clock_box, "white", (level,), 12, colon=True))
                  for level in (105, 115)]
        if dimmed[0] == dimmed[1]:
            duration = dimmed[0]
    # A native results board has a wide bottom confirmation control and this fixed numeric layout.
    if not results_control(image) or any(n is None for n in (*scores, duration)):
        return None
    rows = [[], []]
    if include_seats:
        for team in (0, 1):
            for y in (407, 574, 742):
                x, point_x = (452, 673) if team == 0 else (1350, 1952)
                # A replay may position points above an absent name and use
                # seat tint independently of the column's team score.
                top, bottom = {407: (271, 323), 574: (440, 490), 742: (625, 657)}[y]
                if team == 0 and y == 742:
                    # In the owner row the blank player name can lift its point label.
                    top = 605
                box = (point_x, top, point_x + 41, bottom)
                readings = [number(recognize(image, box, tone, levels, 17, max_height=32))
                            for tone, levels in (("blue", (95, 105, 115)), ("red", (150, 160, 170)))]
                visible = [reading for reading in readings if reading is not None]
                points = visible[0] if len(visible) == 1 else None
                items = [equipment(image, x + 90 * i, y) for i in range(6)]
                rows[team].append([points, sum(items) if None not in items else None])
        if dim_clock and any(None in row for team in rows for row in team):
            return None
    return dict(team_points=scores, seconds=duration, rows=rows)


def results_control(image):
    # Once enabled, the native Finish button has a bright horizontal outline.
    if any(sum(min(image.getpixel((x, y))) >= 140 for x in range(1900, 2110, 6)) >= 29
           for y in range(805, 896)):
        return True
    # The first settled frame may still have Finish disabled. The independent
    # Share rectangle is already fully drawn and bounded on all four sides.
    def bright(x, y):
        return min(image.getpixel((x, y))) >= 140

    top = any(sum(bright(x, y) for x in range(2115, 2205, 3)) >= 27 for y in range(182, 189))
    bottom = any(sum(bright(x, y) for x in range(2115, 2205, 3)) >= 27 for y in range(264, 272))
    left = any(sum(bright(x, y) for y in range(197, 255, 3)) >= 17 for x in range(2098, 2105))
    right = any(sum(bright(x, y) for y in range(197, 255, 3)) >= 17 for x in range(2223, 2230))
    return top and bottom and left and right


def replay_clock(path):
    image = screen(path)
    controls = profile()["replay_controls"]
    crop = image.crop(tuple(controls["box"])).convert("L").resize(GLYPH_SIZE, Image.Resampling.BOX)
    feature = list(crop.getdata())
    bright_spots = controls["bright"]
    if sum(feature[i] >= 95 for i in bright_spots) < len(bright_spots) * .78:
        return None
    return timer(recognize(image, (1084, 50, 1162, 74), "white", (148, 170, 193), 8, colon=True))
