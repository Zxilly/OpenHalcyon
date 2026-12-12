"""Check observed single-projectile basic attacks in ARAL previews and local VGRs."""

import argparse
from collections import Counter
from dataclasses import dataclass, field
from enum import IntEnum
from pathlib import Path
import struct

from hero_event_report import aral_events, vgr_events
from verify_wire_contract import OP_FIRE_PROJ, OP_HERO_SPAWN, OP_PLAY_TGT_ABILITY


class Hero(IntEnum):
    SKYE = 265
    LYRA = 269
    IDRIS = 273
    CELESTE = 285
    YLVA = 436
    CAINE = 915


# Numeric observations independent of the Rust attack catalog. Match the
# particular skin for Celeste. Other skins are absent from the sample.
QUEEN_T3 = 0xC860F103
PAIRS = {
    # c65272bb
    Hero.SKYE: {13: (0x77B4B72A, 108), 14: (0xB1AB2985, 108)},
    # ff8a37e1. Lyra's secondary missile and Idris's C have separate rules.
    Hero.LYRA: {8: (0x4A1DB8D6, 63), 9: (0x4A1DB8D6, 63)},
    Hero.IDRIS: {10: (0x3E3270A0, 123), 11: (0x3E3270A0, 122), 12: (0x3E3270A0, 122)},
    # 8033dd36
    Hero.CELESTE: {7: (0x4620047C, 16), 8: (0x4620047C, 16)},
    Hero.YLVA: {
        9: (0x40EFDD57, 192),
        10: (0x9E459846, 191),
        11: (0xE3A0D5BA, 188),
        12: (0xBF31A0F8, 189),
    },
    Hero.CAINE: {8: (0x95982642, 193), 9: (0x95982642, 193)},
}
UNRELATED = {Hero.LYRA: {36, 64}, Hero.IDRIS: {126}}
SPAWN = struct.Struct(">III")
PLAY = struct.Struct(">IIB")
FIRE = struct.Struct(">IIIHBBB")
SCENE_SLOT = 745
ARAL_FIRST_HERO = 1500
ARAL_FIRST_SLOT = 16


@dataclass
class Audit:
    pairs: Counter = field(default_factory=Counter)
    issues: Counter = field(default_factory=Counter)
    first_error: str = ""

    def fail(self, index, actor, reason):
        self.issues[reason] += 1
        if not self.first_error:
            self.first_error = f"event {index}, actor {actor}, {reason}"


def audit(events, *, aral=False):
    result = Audit()
    slots, heroes, pending = {}, {}, {}
    for index, (op, body) in enumerate(events, 1):
        if op == OP_HERO_SPAWN:
            template, skin, actor = SPAWN.unpack_from(body)
            template &= 0xFFFF
            if aral:
                # These previews stop before the slot field. The six-seat
                # ARAL captures use consecutive hero actors and slots.
                slot = ARAL_FIRST_SLOT + actor - ARAL_FIRST_HERO
                if not ARAL_FIRST_SLOT <= slot < ARAL_FIRST_SLOT + 6:
                    raise ValueError("unexpected ARAL hero ID")
            else:
                slot = body[SCENE_SLOT]
            if slots.setdefault(slot, actor) != actor:
                raise ValueError("conflicting hero slot")
            if template in PAIRS and (template != Hero.CELESTE or skin == QUEEN_T3):
                heroes[actor] = Hero(template)
        elif op == OP_PLAY_TGT_ABILITY:
            actor, target, selector = PLAY.unpack_from(body)
            if actor in heroes and target != 0xFFFFFFFF:
                # A windup may be cancelled without emitting 040D. Only
                # completed launches are required to have a matching play.
                pending[actor] = (selector, target)
        elif op == OP_FIRE_PROJ:
            _, muzzle, scalar, operand, owner, source, target_slot = FIRE.unpack_from(
                body
            )
            actor = slots.get(owner)
            hero = heroes.get(actor)
            if hero is None or operand in UNRELATED.get(hero, ()):
                continue
            if owner != source or scalar or any(body[FIRE.size :]):
                result.fail(index, actor, "tracked fields")
            selector, target = pending.pop(actor, (None, None))
            if selector is None:
                result.fail(index, actor, "unpaired launch")
            elif PAIRS[hero].get(selector) != (muzzle, operand):
                result.fail(index, actor, "selector or projectile")
            elif target_slot in slots and slots[target_slot] != target:
                result.fail(index, actor, "wrong hero target")
            else:
                result.pairs[hero, selector] += 1
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--aral", type=Path, action="append", default=[])
    parser.add_argument("--vgr", type=Path, action="append", default=[])
    args = parser.parse_args()
    if not args.aral and not args.vgr:
        parser.error("provide --aral or --vgr")
    total = Counter()
    failed = False
    for is_aral, paths in [(True, args.aral), (False, args.vgr)]:
        for path in paths:
            events = (
                aral_events(path) if is_aral else vgr_events(path, include_partial=True)
            )
            try:
                result = audit(events, aral=is_aral)
            except (OSError, ValueError, IndexError, struct.error) as exc:
                parser.exit(1, f"{path.name}: {exc}\n")
            total.update(result.pairs)
            if result.issues:
                failed = True
                print(path.name, dict(result.issues), result.first_error)
    for (hero, selector), n in sorted(total.items()):
        print(f"{hero.name} 0415/{selector} -> 040D/{PAIRS[hero][selector][1]}  {n}")
    if not total:
        parser.exit(1, "no comparable tracked hero shots\n")
    print(f"Paired {sum(total.values())} launches across {len(total)} selectors")
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
