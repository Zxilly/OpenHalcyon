"""Independently compare native replay HUD and a camera-follow hero health bar with World data."""
from collections import defaultdict
from functools import lru_cache
import hashlib
import json
from math import dist, floor, isfinite
from pathlib import Path
import re

from check_native_playback import time_of
from native_replay_visuals import glyphs, profile, replay_clock, screen

TICKS_PER_SECOND = 20
HUD_HEALTH_X = (80, 367, 647, 1477, 1765, 2055)
OWNER = 1500
HEALTH_TEXT = re.compile(r"([0-9]{1,5})/([1-9][0-9]{2,4})")


@lru_cache(maxsize=1)
def templates():
    local = json.loads(Path(__file__).with_name("native_replay_health_digits.json").read_text(encoding="ascii"))
    result = {digit: [(width, int(bits, 2)) for width, bits in variants]
              for digit, variants in profile()["digits"].items()}
    for digit, variants in local.items():
        result.setdefault(digit, []).extend((width, int(bits, 16)) for width, bits in variants)
    return result


def health_text(image, panel):
    x = HUD_HEALTH_X[panel]
    y = 876 if panel == 0 else 891
    glyph_box = (x - 75, y - 13, x + 75, y + 13)
    outcomes = []
    for threshold in (133, 143, 153):
        text = ""
        for _, (width, bits) in glyphs(image, glyph_box, "white", threshold, 12):
            observed = int(bits, 2)
            ranks = sorted((min((observed ^ expected).bit_count() / 384 + min(abs(width - ratio), .5) * .3
                                for ratio, expected in variants), label)
                           for label, variants in templates().items())
            if ranks[0][0] > .22 or ranks[1][0] - ranks[0][0] < .026:
                break
            text += ranks[0][1]
        else:
            if match := HEALTH_TEXT.fullmatch(text):
                outcomes.append((int(match[1]), match[2]))
    return outcomes[0] if len(outcomes) >= 2 and len(set(outcomes)) == 1 else None


def owner_head(image):
    """Find one wide, thin, blue secondary strip with a separate HP track above it."""
    p = image.load()

    def resource(x, y):
        red, green, blue = p[x, y]
        return blue >= 105 and blue >= red + 70 and blue >= green + 22

    candidates = []
    for y in range(155, 380):
        start = None
        for x in range(900, 1291):
            if x < 1290 and resource(x, y):
                if start is None:
                    start = x
            elif start is not None:
                if 130 <= x - start <= 205 and 960 <= start <= 1100:
                    if not resource((start + x) // 2, y - 4) and not resource((start + x) // 2, y + 7):
                        columns = [[p[ix, iy] for iy in range(y - 17, y - 5, 2)] for ix in range(start, x, 2)]
                        def bright(rgb):
                            return min(rgb) >= 115 or (rgb[1] >= 105 and rgb[2] >= 92 and rgb[0] + 29 < rgb[1])
                        recognized = sum(any(bright(rgb) for rgb in col) or sum(max(rgb) < 49 for rgb in col) >= 4
                                         for col in columns)
                        fill = sum(sum(bright(rgb) for rgb in col) >= 2 for col in columns)
                        if recognized / len(columns) >= .86:
                            candidate = {"box": [start, y - 17, x, y + 1], "fill": round(fill / len(columns), 3)}
                            if not candidates or y - candidates[-1]["box"][3] > 7:
                                candidates.append(candidate)
                start = None
    return candidates[0] if len(candidates) == 1 else None


def read_witness(path, expected_sha, actors, duration):
    if path.stat().st_size > 15_000_000:
        raise ValueError("health witness is too large")
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != expected_sha:
            raise ValueError("health witness digest differs from sealed job")
    frames = []
    last = -5
    with path.open(encoding="utf-8") as handle:
        for line in handle:
            frame = json.loads(line)
            tick = frame["tick"]
            if type(tick) is not int or tick != last + 5 or tick > duration:
                raise ValueError("health witness cadence/time differs from sealed job")
            last = tick
            rows = frame["actors"]
            if len(rows) != len(actors) or {a["actor"] for a in rows} != actors.keys():
                raise ValueError("health witness roster differs from typed settlement")
            for row in rows:
                hp, maximum = row["hp"], row["max_hp"]
                if (row["team"] != actors[row["actor"]] or type(row["visible"]) is not bool
                        or not isfinite(hp) or not isfinite(maximum) or not 0 <= hp <= maximum + .05
                        or maximum <= 0 or len(row["position"]) != 2 or not all(map(isfinite, row["position"]))):
                    raise ValueError("invalid health witness actor")
            frames.append(rows)
    if last < duration - 5:
        raise ValueError("health witness lacks completed timeline")
    return frames


def maximum_matches(observed, maximum):
    text = str(observed)
    for candidate in (str(floor(maximum)), str(round(maximum))):
        if candidate == text:
            return True
        # The stock font's thin 1 can disappear over a bright filled bar.
        # Demand 3 remaining digits and remove only that glyph, never an arbitrary digit.
        if len(candidate) >= 4 and len(text) == len(candidate) - 1:
            if any(value == "1" and candidate[:index] + candidate[index + 1:] == text
                   for index, value in enumerate(candidate)):
                return True
    return False


def associate(frames, seconds, team, maximum):
    # Native clock shows integer seconds. Verify across that entire time bucket.
    begin = seconds * TICKS_PER_SECOND // 5
    nearby = frames[begin:begin + TICKS_PER_SECOND // 5]
    if len(nearby) < 3:
        return None
    by_actor = defaultdict(list)
    for rows in nearby:
        for row in rows:
            if row["team"] == team and maximum_matches(maximum, row["max_hp"]):
                by_actor[row["actor"]].append(row)
    if len(by_actor) != 1:
        return None
    observations, = by_actor.values()
    if len(observations) != len(nearby) or not all(row["visible"] for row in observations):
        return None
    solo = all(not any(other["visible"] and other["actor"] != row["actor"]
                       and dist(row["position"], other["position"]) < 12
                       for other in frame) for row, frame in zip(observations, nearby, strict=True))
    return observations, solo


def check_health(images, witness, expected_sha, host):
    actors = {row["actor"]: row["team"] for row in host["actors"]}
    frames = read_witness(witness, expected_sha, actors, host["terminal_tick"])
    checked = set()
    head = []
    disagreements = []
    sampled = -5
    clocked = []
    for row, path in images:
        seconds = replay_clock(path)
        if seconds is not None:
            elapsed = time_of(row).timestamp() - seconds
            clocked.append((elapsed, seconds, row, path))
    if not clocked:
        return dict(status="unverified", reason="native replay clock unreadable")
    origin = max(clocked, key=lambda point: sum(abs(other[0] - point[0]) <= 4 for other in clocked))[0]
    for elapsed, seconds, row, path in clocked:
        if abs(elapsed - origin) > 4 or seconds < 10 or seconds < sampled + 4:
            continue
        sampled = seconds
        image = screen(path)
        for panel in range(len(HUD_HEALTH_X)):
            reading = health_text(image, panel)
            if reading is None:
                continue
            current, maximum_text = reading
            found = associate(frames, seconds, 1 if panel < 3 else 2, maximum_text)
            if found is None:
                continue
            observations, solo = found
            actor = observations[0]["actor"]
            maximum = observations[0]["max_hp"]
            before = min(point["hp"] for point in observations)
            after = max(point["hp"] for point in observations)
            sample = dict(seconds=seconds, actor=actor, panel=panel, displayed_hp=current,
                          displayed_max_hp_digits=maximum_text, world_max_hp=maximum,
                          world_hp_range=[before, after], image=row["image"])
            bar = owner_head(image) if panel == 0 and actor == OWNER and solo else None
            if before >= maximum * .30:
                problem = None
                if current == 0:
                    problem = "hud_zero"
                elif bar is not None and bar["fill"] <= .02 and current >= maximum * .30:
                    problem = "world_bar_empty"
                if problem is not None:
                    sample["mismatch"] = problem
                    if bar is not None:
                        sample["overhead"] = bar
                    disagreements.append(sample)
                    continue
            ratio = current / maximum
            if current <= 0 or not before / maximum - .15 <= ratio <= after / maximum + .15:
                continue
            checked.add(actor)
            if bar is None or not .18 <= ratio <= .88 or abs(bar["fill"] - ratio) > .23:
                continue
            head.append(dict(sample, overhead=bar))
        for actor in {point["actor"] for point in disagreements}:
            if len({point["seconds"] for point in disagreements if point["actor"] == actor}) >= 2:
                return dict(status="failed", reason="empty native health display for a healthy visible hero on multiple aligned frames",
                            contradictions=disagreements)
    if len(head) >= 2 and checked == actors.keys():
        return dict(status="verified", hero_ids=sorted(checked), overhead_hero_ids=[OWNER], head_samples=head)
    return dict(status="unverified", reason="insufficient unambiguous native world-bar and HUD observations",
                hero_ids=sorted(checked), head_samples=head, contradictions=disagreements)
