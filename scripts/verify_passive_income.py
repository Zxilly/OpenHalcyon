"""Compare observed passive income pairs in Solo Rise VGR and ARAL previews."""

import argparse
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
import struct

from hero_event_report import SCENE_SETTINGS, aral_events, vgr_events
from verify_wire_contract import OP_HERO_SPAWN, OP_MOD_ATTR, OP_MOD_RES, RISE_SOLO_MODE

VARYA_TEMPLATE = 413
HERO_IDENTITY = struct.Struct(">I4xI")
ACTOR = struct.Struct(">I")
RESOURCE_SIZE = 14
BOUNTY_FLAGS = bytes.fromhex("0001000000")
ASSIST_INCREMENT = bytes.fromhex("3f8000000b0001000000")
KILL_INCREMENT = bytes.fromhex("ffffffff3f80000029000000000000000000")


@dataclass(frozen=True)
class Payment:
    gold: bytes
    xp: bytes


# Observed 041D bodies following the actor. Keep the original float words,
# delta mode, flags and padding. In particular, 0.06 rounds differently
# from the experience word in c65272bb.
RISE = (
    Payment(
        bytes.fromhex("40400000060000000000"), bytes.fromhex("3f19999a080001000000")
    ),
    Payment(
        bytes.fromhex("3e99999a060000000000"), bytes.fromhex("3d75c290080001000000")
    ),
)
ARAL = (
    Payment(
        bytes.fromhex("41700000060000000000"), bytes.fromhex("3fe66666080001000000")
    ),
    Payment(
        bytes.fromhex("3fc00000060000000000"), bytes.fromhex("3e3851eb080001000000")
    ),
)


def check(events, *, aral):
    """Match gold and the next resource record. Never pair across players."""
    ordinary, fractional = ARAL if aral else RISE
    # Match value and resource first so damaged delta flags are still tested.
    gold_keys = {ordinary.gold[:5], fractional.gold[:5]}
    xp_keys = {ordinary.xp[:5], fractional.xp[:5]}
    heroes = {}
    pairs = Counter()
    pending = None
    possible_bounty = None
    scene = aral  # aral_events validates the preview scene before yielding.
    for op, body in events:
        if possible_bounty is not None:
            # A split bounty can equal a passive gold pulse (e.g. 15 in
            # ARAL). Require the adjacent credit for that exact hero.
            owner = ACTOR.pack(possible_bounty)
            if (op, body) not in (
                (OP_MOD_RES, owner + ASSIST_INCREMENT),
                (OP_MOD_ATTR, owner + KILL_INCREMENT),
            ):
                raise ValueError(f"incorrect gold for actor {possible_bounty}")
            possible_bounty = None
            continue
        if op == SCENE_SETTINGS:
            if body[:64].rstrip(b"\0") != RISE_SOLO_MODE or pending:
                raise ValueError("unexpected scene or incomplete payment at checkpoint")
            scene = True
        elif op == OP_HERO_SPAWN:
            template, actor = HERO_IDENTITY.unpack_from(body)
            template &= 0xFFFF
            if not scene or heroes.setdefault(actor, template) != template:
                raise ValueError("missing scene or changed hero identity")
        elif op == OP_MOD_RES:
            if len(body) != RESOURCE_SIZE:
                raise ValueError("incorrect 041D width")
            actor = ACTOR.unpack_from(body)[0]
            value = body[ACTOR.size :]
            if pending:
                if (actor, value) != pending:
                    raise ValueError(f"incorrect XP after gold for actor {pending[0]}")
                pairs[actor] += 1
                pending = None
            elif actor in heroes and value[:5] in gold_keys:
                if value[5:] == BOUNTY_FLAGS:
                    possible_bounty = actor
                    continue
                expected = fractional if heroes[actor] == VARYA_TEMPLATE else ordinary
                if value != expected.gold:
                    raise ValueError(f"incorrect gold for actor {actor}")
                pending = actor, expected.xp
            elif actor in heroes and value[:5] in xp_keys:
                raise ValueError(f"unpaired XP for actor {actor}")
    if possible_bounty is not None:
        raise ValueError(f"incorrect gold for actor {possible_bounty}")
    if pending:
        raise ValueError(f"missing XP for actor {pending[0]}")
    if not heroes or heroes.keys() != pairs.keys():
        raise ValueError("no matching payment for one or more heroes")
    pulses = sum(n for actor, n in pairs.items() if heroes[actor] == VARYA_TEMPLATE)
    return len(heroes), pulses, pairs.total() - pulses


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
                heroes, pulses, ordinary = check(events, aral=aral)
            except ValueError as error:
                parser.exit(1, f"{kind} {i} failed: {error}\n")
            print(
                f"{kind} {i}, {heroes} heroes, {pulses} Varya and {ordinary} ordinary pairs"
            )


if __name__ == "__main__":
    main()
