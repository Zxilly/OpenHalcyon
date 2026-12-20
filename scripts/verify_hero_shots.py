"""Check targeted hero shots and secondary launches in ARAL previews and VGRs."""

import argparse
import hashlib
import json
import math
from collections import Counter
from dataclasses import dataclass, field
from enum import IntEnum
from pathlib import Path
import struct

from hero_event_report import OP_LEVEL_UP, OP_MODIFY_COOLDOWN, aral_events, vgr_events
from verify_wire_contract import (
    OP_FIRE_PROJ,
    OP_HERO_SPAWN,
    OP_MOD_RES,
    OP_PLAY_TGT_ABILITY,
)


class Hero(IntEnum):
    RINGO = 243
    SAW = 250
    SKAARF = 255
    VOX = 258
    SKYE = 265
    LYRA = 269
    IDRIS = 273
    CELESTE = 285
    GWEN = 395
    MAGNUS = 418
    YLVA = 436
    CAINE = 915
    KARAS = 926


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
UNRELATED = {Hero.LYRA: {36}, Hero.IDRIS: {126}, Hero.RINGO: {93, 94}}
# b98d3255. A split shot immediately precedes its Twirling Silver primary.
RINGO_SHOTS = {
    8: {89: 0x97210B3E, 91: 0x0BA95D6B},
    9: {89: 0xC9C38069, 91: 0xE5B8DAAA},
    10: {90: 0xED964C1A, 92: 0x4F803393},
    3: {90: 0xED964C1A, 92: 0x4F803393},
}
RINGO_SPLIT = (0x3E3270A0, 89)
LYRA_HEAVY = (0x4A1DB8D6, 64)
LYRA_TIMER = 0xD60C580B
# Energy delta bits in ff8a37e1, from the level 4 spawn to level 12.
LYRA_ARAL_DEBITS = (
    0xC182CCCD,
    0xC1866666,
    0xC18A0000,
    0xC18D999A,
    0xC1913333,
    0xC194CCCD,
    0xC1986666,
    0xC19C0000,
    0xC19F999A,
)
WORD = struct.Struct(">I")
FLOAT = struct.Struct(">f")
TIMER = struct.Struct(">IIfBB")
RESOURCE = struct.Struct(">IfBBBB")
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
    extra: Counter = field(default_factory=Counter)
    first_error: str = ""

    def fail(self, index, actor, reason):
        self.issues[reason] += 1
        if not self.first_error:
            self.first_error = f"event {index}, actor {actor}, {reason}"


def audit_live_aral(path):
    """Use pre-debit simulation evidence only for its exact offline VGR."""
    proof = path.with_name("lyra-energy.json")
    events = vgr_events(path, include_partial=True)
    if not proof.is_file():
        return audit(events, aral=True)
    data = json.loads(proof.read_text(encoding="utf-8"))
    if (
        not isinstance(data, dict)
        or data.get("live_sha256") != hashlib.sha256(path.read_bytes()).hexdigest()
    ):
        raise ValueError("Lyra evidence does not match live VGR")
    if not isinstance(data.get("shots"), list) or not data["shots"]:
        raise ValueError("missing Lyra evidence rows")
    balances = {}
    for row in data["shots"]:
        if (
            not isinstance(row, dict)
            or row.keys() != {"record", "actor", "projectile", "energy_bits"}
            or any(type(v) is not int or not 0 <= v <= 0xFFFFFFFF for v in row.values())
        ):
            raise ValueError("invalid Lyra evidence row")
        index = row["record"]
        balance = FLOAT.unpack(WORD.pack(row["energy_bits"]))[0]
        if index == 0 or index in balances or not 0 <= balance < math.inf:
            raise ValueError("invalid Lyra record or balance")
        balances[index] = row["actor"], row["projectile"], balance
    # Keep every record, including the scene setup. The witness counts from
    # the first VGR record, before any filtering for a particular validator.
    return audit(events, aral=True, _balances=balances)


def audit(events, *, aral=False, _balances=None):
    result = Audit()
    slots, heroes, pending = {}, {}, {}
    lyra_targets = {}
    lyra_levels_gained = {}
    due_timer = split = prev = None
    for index, (op, body) in enumerate(events, 1):
        previous, prev = prev, (op, body)
        if due_timer is not None:
            timer = TIMER.unpack_from(body) if op == OP_MODIFY_COOLDOWN else None
            if (
                not timer
                or timer[:2] != (due_timer, LYRA_TIMER)
                or timer[3:] != (1, 0)
                or not 0 < timer[2] < math.inf
            ):
                result.fail(index, due_timer, "Lyra follow-up cooldown")
            due_timer = None
        if split and op != OP_FIRE_PROJ:
            result.fail(index, split[0], "missing Ringo primary")
            split = None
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
            if aral and template == Hero.RINGO:
                heroes[actor] = Hero.RINGO
            if aral and template == Hero.LYRA:
                lyra_levels_gained.setdefault(actor, 0)
        elif op == OP_LEVEL_UP and aral:
            actor = WORD.unpack_from(body)[0]
            if actor in lyra_levels_gained:
                lyra_levels_gained[actor] += 1
        elif op == OP_PLAY_TGT_ABILITY:
            actor, target, selector = PLAY.unpack_from(body)
            if actor in heroes and target != 0xFFFFFFFF:
                # A windup may be cancelled without emitting 040D. Only
                # completed launches are required to have a matching play.
                pending[actor] = (selector, target)
        elif op == OP_FIRE_PROJ:
            projectile, muzzle, scalar, operand, owner, source, target_slot = (
                FIRE.unpack_from(body)
            )
            actor = slots.get(owner)
            hero = heroes.get(actor)
            if split:
                shooter, first, secondary = split
                if (
                    actor != shooter
                    or projectile != first + 1
                    or operand not in (91, 92)
                    or target_slot == secondary
                ):
                    result.fail(index, shooter, "Ringo split order or target")
                split = None
            if hero is None or operand in UNRELATED.get(hero, ()):
                continue
            if owner != source or scalar or any(body[FIRE.size :]):
                result.fail(index, actor, "tracked fields")
                continue
            if hero == Hero.RINGO and (muzzle, operand) == RINGO_SPLIT:
                split = (actor, projectile, target_slot)
                result.extra["Ringo split"] += 1
                continue
            if hero == Hero.LYRA and operand == LYRA_HEAVY[1]:
                if (muzzle, operand) != LYRA_HEAVY or lyra_targets.pop(
                    actor, None
                ) != target_slot:
                    result.fail(index, actor, "Lyra follow-up muzzle or target")
                balance = None
                if _balances is not None:
                    evidence = _balances.pop(index, None)
                    if evidence is None or evidence[:2] != (actor, projectile):
                        raise ValueError(f"unpaired Lyra evidence at record {index}")
                    balance = evidence[2]
                payment = (
                    RESOURCE.unpack_from(previous[1])
                    if previous and previous[0] == OP_MOD_RES
                    else None
                )
                if payment and payment[0] == actor and payment[2] == 2:
                    if not -math.inf < payment[1] < 0 or payment[3:] != (0, 1, 0):
                        result.fail(index, actor, "Lyra energy fields")
                    elif aral:
                        gained = lyra_levels_gained[actor]
                        if gained >= len(LYRA_ARAL_DEBITS):
                            result.fail(index, actor, "Lyra energy cost at level")
                        else:
                            full = FLOAT.unpack(WORD.pack(LYRA_ARAL_DEBITS[gained]))[0]
                            expected = full if balance is None else max(full, -balance)
                            # Both operands are exact wire f32s. Even a one-bit
                            # difference in a partial debit must remain a failure.
                            if payment[1] != expected:
                                result.fail(index, actor, "Lyra energy cost at level")
                            elif expected != full:
                                result.extra["Lyra balance-limited debit"] += 1
                    result.extra["Lyra energy debit"] += 1
                elif aral and balance != 0:
                    result.fail(index, actor, "missing Lyra energy debit")
                # At zero energy a local shot may have no payable debit.
                result.extra["Lyra heavy"] += 1
                due_timer = actor
                continue
            selector, target = pending.pop(actor, (None, None))
            if selector is None:
                result.fail(index, actor, "unpaired launch")
            elif hero == Hero.RINGO:
                if RINGO_SHOTS.get(selector, {}).get(operand) != muzzle:
                    result.fail(index, actor, "Ringo selector or projectile")
                elif target_slot in slots and slots[target_slot] != target:
                    result.fail(index, actor, "wrong hero target")
                else:
                    result.extra[f"Ringo 0415/{selector} -> 040D/{operand}"] += 1
            elif PAIRS[hero].get(selector) != (muzzle, operand):
                result.fail(index, actor, "selector or projectile")
            elif target_slot in slots and slots[target_slot] != target:
                result.fail(index, actor, "wrong hero target")
            else:
                result.pairs[hero, selector] += 1
                if hero == Hero.LYRA:
                    lyra_targets[actor] = target_slot
    if due_timer is not None:
        result.fail("end", due_timer, "Lyra follow-up cooldown")
    if split:
        result.fail("end", split[0], "missing Ringo primary")
    if _balances:
        raise ValueError("unused Lyra evidence")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--aral", type=Path, action="append", default=[])
    parser.add_argument("--vgr", type=Path, action="append", default=[])
    args = parser.parse_args()
    if not args.aral and not args.vgr:
        parser.error("provide --aral or --vgr")
    total = Counter()
    extra = Counter()
    failed = False
    for is_aral, paths in [(True, args.aral), (False, args.vgr)]:
        for path in paths:
            events = (
                aral_events(path, preserve_gaps=True)
                if is_aral
                else vgr_events(path, include_partial=True)
            )
            try:
                result = audit(events, aral=is_aral)
            except (OSError, ValueError, IndexError, struct.error) as exc:
                parser.exit(1, f"{path.name}: {exc}\n")
            total.update(result.pairs)
            extra.update(result.extra)
            if result.issues:
                failed = True
                print(path.name, dict(result.issues), result.first_error)
    for (hero, selector), n in sorted(total.items()):
        print(f"{hero.name} 0415/{selector} -> 040D/{PAIRS[hero][selector][1]}  {n}")
    for label, n in sorted(extra.items()):
        print(f"{label}  {n}")
    if not total and not extra:
        parser.exit(1, "no comparable tracked hero shots\n")
    print(
        f"Paired {sum(total.values())} single-shot launches across {len(total)} selectors"
    )
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
