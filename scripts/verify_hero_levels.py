"""Verify the ordered level events in Solo Rise recordings and ARAL previews."""

import argparse
from dataclasses import dataclass
from pathlib import Path
import struct

from hero_event_report import OP_LEVEL_UP, SCENE_SETTINGS, aral_events, vgr_events
from verify_wire_contract import OP_HERO_SPAWN, OP_MOD_ATTR, OP_MOD_RES, RISE_SOLO_MODE

IDENTITY = struct.Struct(">I4xI")
ACTOR = struct.Struct(">I")
REBOOT_POOL = struct.Struct(">58x2f")
LEVEL = struct.Struct(">294xf")
LEVEL_INCREMENT = bytes.fromhex("00000001000000000000")
ATTRIBUTE = struct.Struct(">IIfBBB7x")
RESOURCE = struct.Struct(">IfBBBB2x")
ALPHA = 268
MAX_ALT_HP = 44
XP_REQUIRED = 39
ALT_HP = 1
MAX_LEVEL = 12
NO_SOURCE = 0xFFFFFFFF


@dataclass
class Hero:
    template: int
    level: int


def capacity(level):
    # A single precision subtraction of two rounded capacities explains
    # all nine observed deltas. This audit covers base capacity only.
    return struct.unpack(">f", struct.pack(">f", 600 + (level - 1) * 2000 / 11))[0]


def check(events, *, aral):
    heroes = {}
    stream = iter(events)
    scene = aral
    levels = alpha = 0

    def expect(op, body, label):
        if next(stream, None) != (op, body):
            raise ValueError(f"incorrect or missing {label} for hero {actor}")

    for op, body in stream:
        if op == SCENE_SETTINGS:
            if body[:64].rstrip(b"\0") != RISE_SOLO_MODE:
                raise ValueError("expected Solo Rise scene")
            scene = True
        elif op == OP_HERO_SPAWN:
            template, actor = IDENTITY.unpack_from(body)
            template &= 0xFFFF
            # The ARAL preview ends before level. All six heroes start at 4.
            level = 4 if aral else LEVEL.unpack_from(body)[0]
            if not scene or level not in range(1, MAX_LEVEL + 1):
                raise ValueError("missing scene or invalid hero level")
            if actor in heroes and heroes[actor].template != template:
                raise ValueError("hero identity changed")
            if not aral and template == ALPHA:
                # c65272bb retains the level-two pool through the cooldown.
                maximum = capacity(level)
                current = 0.0 if level == 1 else maximum
                if REBOOT_POOL.unpack_from(body) != (current, maximum):
                    raise ValueError(
                        f"incorrect base Reboot declaration for hero {actor}"
                    )
            heroes[actor] = Hero(template, int(level))
        elif op == OP_LEVEL_UP:
            (actor,) = ACTOR.unpack_from(body)
            if actor not in heroes:
                # ARAL also levels static towers in groups without XP setters.
                continue
            hero = heroes[actor]
            if body[ACTOR.size :] != LEVEL_INCREMENT or hero.level >= MAX_LEVEL:
                raise ValueError(f"unexpected level increment for hero {actor}")
            hero.level += 1
            if hero.template == ALPHA:
                current = capacity(hero.level)
                growth = current - capacity(hero.level - 1)
                expect(
                    OP_MOD_ATTR,
                    ATTRIBUTE.pack(actor, NO_SOURCE, growth, MAX_ALT_HP, 0, 0),
                    "Reboot growth",
                )
                expect(
                    OP_MOD_RES,
                    RESOURCE.pack(actor, current, ALT_HP, 1, 1, 0),
                    "base Reboot pool",
                )
                alpha += 1
            xp = 130 + (hero.level - 5) * 10 if aral else 68 + (hero.level - 1) * 16
            expect(
                OP_MOD_ATTR,
                ATTRIBUTE.pack(actor, NO_SOURCE, xp, XP_REQUIRED, 0, 1),
                "XP threshold",
            )
            levels += 1
        elif op == OP_MOD_ATTR and len(body) >= ATTRIBUTE.size:
            actor, _, _, index, _, _ = ATTRIBUTE.unpack_from(body)
            if actor in heroes and index == XP_REQUIRED:
                raise ValueError(f"unpaired XP threshold for hero {actor}")
    if not levels:
        raise ValueError("no hero level increments")
    return levels, alpha


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--solo", action="append", type=Path, default=[])
    parser.add_argument("--aral", action="append", type=Path, default=[])
    args = parser.parse_args()
    if not (args.solo or args.aral):
        parser.error("provide a Solo recording or an ARAL preview")
    for aral, paths in ((False, args.solo), (True, args.aral)):
        for i, path in enumerate(paths, 1):
            kind = "ARAL" if aral else "Solo"
            events = (
                aral_events(path) if aral else vgr_events(path, include_partial=True)
            )
            try:
                levels, alpha = check(events, aral=aral)
            except (ValueError, struct.error) as error:
                parser.exit(1, f"{kind} {i} failed: {error}\n")
            print(f"{kind} {i}, {levels} level increments including {alpha} for Alpha")


if __name__ == "__main__":
    main()
