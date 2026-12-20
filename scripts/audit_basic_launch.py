"""Measure ARAL basic windups from timed VGRs, independently of the host.

Use a single uninterrupted delivery per input. Count a launch only once,
matching the last eligible play to its declared source, target, muzzle and
operand. A missing launch alone does not establish why a swing ended.
"""

import argparse
from bisect import bisect_left
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from enum import StrEnum
from functools import cache
import json
import math
from pathlib import Path
import struct

from audit_vgr_matrix import read_framed_records
from verify_hero_shots import (
    FIRE,
    LYRA_HEAVY,
    PAIRS,
    PLAY,
    QUEEN_T3,
    RESOURCE,
    RINGO_SHOTS,
    RINGO_SPLIT,
    SPAWN,
    WORD,
    Hero,
)
import verify_wire_contract as wire

# The extra observations are from full timed ARAL captures. Do not widen
# the set of accepted profiles for the separate Rise and preview validator.
PROFILES = {
    hero: {selector: {pair} for selector, pair in variants.items()}
    for hero, variants in PAIRS.items()
}
PROFILES[Hero.RINGO] = {
    selector: {(muzzle, operand) for operand, muzzle in variants.items()}
    for selector, variants in RINGO_SHOTS.items()
}
PROFILES[Hero.SKYE].update({9: {(0x77B4B72A, 108)}, 11: {(0xB1AB2985, 108)}})
PROFILES.update(
    {
        Hero.GWEN: {
            0: {(0xA489EF8E, 27)},
            8: {(0x8BCFC1EB, 25)},
            9: {(0x8BCFC1EB, 25)},
        },
        Hero.KARAS: {8: {(0xEC4DE3F1, 222)}, 9: {(0x33A4CE95, 223)}},
        Hero.MAGNUS: {8: {(0x84E975E6, 135)}, 9: {(0x84E975E6, 136)}},
        Hero.SAW: {9: {(0x97210B3E, 101)}, 10: {(0x97210B3E, 101)}},
        Hero.SKAARF: {
            9: {(0x4620047C, 106)},
            10: {(0x4620047C, 104)},
            11: {(0x4620047C, 104)},
        },
        Hero.VOX: {10: {(0x17F2CF05, 115)}, 11: {(0x17F2CF05, 115)}},
    }
)
OPERANDS = {
    hero: {operand for pairs in variants.values() for _, operand in pairs}
    for hero, variants in PROFILES.items()
}

SPEED_LAYERS = struct.Struct(">fff")
SPEED_OFFSET = 98
SPEED_DISPLAY = 15
STAMINA = 3
ATTRIBUTE = struct.Struct(">IIfBBB")
ACTOR_VALUE = struct.Struct(">II")
ABSENT = 0xFFFFFFFF
# Only compare arrivals within half a sample at the reference's 10 Hz.
SAMPLE_HZ = 10
HALF_SAMPLE = 0.5 / SAMPLE_HZ
MAX_WINDUP = 0.8


class Motion(StrEnum):
    STOP = "stop"
    FACE = "face"
    NONE = "none"


class Phase(StrEnum):
    BEFORE = "before"
    AFTER = "after"
    UNKNOWN = "unknown"


@cache
def growth():
    path = (
        Path(__file__).resolve().parents[1] / "crates/data/assets/extra/units_full.json"
    )
    return {
        int(unit["entity_type_id"]): unit["attack_speed_per_level"]
        for unit in json.loads(path.read_bytes())
        if unit.get("entity_type_id") is not None
    }


@dataclass
class Shooter:
    hero: Hero
    layers: list[float]
    stop: float = -math.inf
    face: float = -math.inf

    def motion(self, now):
        if now - self.stop < HALF_SAMPLE:
            return Motion.STOP
        if now - self.face < HALF_SAMPLE:
            return Motion.FACE
        return Motion.NONE

    def speed(self):
        base, flat, multiplier = self.layers
        return (base + flat) * (1 + multiplier)


@dataclass(frozen=True)
class Play:
    index: int
    time: float
    actor: int
    target: int
    hero: Hero
    selector: int
    speed: float
    motion: Motion


@dataclass(frozen=True)
class Fire:
    play: Play
    index: int
    time: float
    projectile: int
    operand: int
    target_died: bool

    @property
    def samples(self):
        return round((self.time - self.play.time) * SAMPLE_HZ)


@dataclass
class Audit:
    launches: list[Fire] = field(default_factory=list)
    missing: Counter = field(default_factory=Counter)
    extra: Counter = field(default_factory=Counter)
    markers: dict[int, list[tuple[float, int]]] = field(
        default_factory=lambda: defaultdict(list)
    )

    def phase(self, play):
        """Use only unambiguous, nearby stamina records. A clock may pause."""
        seen = set()
        for markers in self.markers.values():
            i = bisect_left(markers, (play.time - HALF_SAMPLE, -1))
            while i < len(markers) and markers[i][0] < play.time + HALF_SAMPLE:
                seen.add(Phase.BEFORE if play.index < markers[i][1] else Phase.AFTER)
                i += 1
        return seen.pop() if len(seen) == 1 else Phase.UNKNOWN


def regular_markers(rows):
    # Isolated grants and charges can fall anywhere in the update. Keep
    # only the middle of three equal, consecutive 10 Hz regen samples.
    for prev, now, following in zip(rows, rows[1:], rows[2:]):
        if (
            prev[2] == now[2] == following[2]
            and round((now[0] - prev[0]) * SAMPLE_HZ) == 1
            and round((following[0] - now[0]) * SAMPLE_HZ) == 1
        ):
            yield now[:2]


def audit(rows):
    result = Audit()
    shooters, slots, pending, deaths = {}, {}, {}, {}
    fired = set()
    stamina = defaultdict(list)

    def discard(actor, reason):
        if (play := pending.pop(actor, None)) is not None:
            result.missing["expired" if last - play.time > MAX_WINDUP else reason] += 1

    def forget(actor):
        discard(actor, "source removed")
        shooters.pop(actor, None)
        deaths.pop(actor, None)
        for source, play in list(pending.items()):
            if play.target == actor:
                discard(source, "target removed")

    last = -math.inf
    for index, (t, op, body) in enumerate(rows):
        if not math.isfinite(t) or t < last:
            raise ValueError(f"invalid record time at {index}")
        last = t
        if op in (wire.OP_ENTITY_SPAWN, wire.OP_HERO_SPAWN):
            template, skin, actor = SPAWN.unpack_from(body)
            hero = op == wire.OP_HERO_SPAWN
            slot = body[wire.HERO_SLOT_OFFSET if hero else wire.ENTITY_SLOT_OFFSET]
            if slot in slots and slots[slot] != actor:
                forget(slots[slot])
            forget(actor)
            slots = {s: a for s, a in slots.items() if a != actor}
            slots[slot] = actor
            if (
                hero
                and template in PROFILES
                and (template != Hero.CELESTE or skin == QUEEN_T3)
            ):
                layers = SPEED_LAYERS.unpack_from(body, SPEED_OFFSET)
                shooters[actor] = Shooter(Hero(template), list(layers))
        elif op == wire.OP_DESTROY_ENTITY:
            (actor,) = WORD.unpack_from(body)
            slots = {s: a for s, a in slots.items() if a != actor}
            forget(actor)
        elif op in (wire.OP_ACTOR_DEATH, wire.OP_ACTOR_RESPAWN):
            (actor,) = WORD.unpack_from(body)
            if op == wire.OP_ACTOR_DEATH:
                deaths[actor] = index
                discard(actor, "source died")
            else:
                deaths.pop(actor, None)
                discard(actor, "respawn")
        elif op == wire.OP_MOD_RES:
            actor, delta, stat, mode, *_ = RESOURCE.unpack_from(body)
            if stat == STAMINA and delta > 0 and not mode:
                stamina[actor].append((t, index, delta))
        elif op == wire.OP_LEVEL_UP:
            actor, levels = ACTOR_VALUE.unpack_from(body)
            if shooter := shooters.get(actor):
                shooter.layers[0] += growth()[shooter.hero] * levels
        elif op == wire.OP_MOD_ATTR:
            actor, _, delta, stat, layer, mode = ATTRIBUTE.unpack_from(body)
            if stat == SPEED_DISPLAY and (shooter := shooters.get(actor)):
                if layer >= len(shooter.layers) or mode not in (0, 1):
                    raise ValueError(f"unknown speed change at {index}")
                shooter.layers[layer] = delta if mode else shooter.layers[layer] + delta
        elif op in (wire.OP_STOP_ACTOR, wire.OP_MOVE_AND_FACE):
            (actor,) = WORD.unpack_from(body)
            if shooter := shooters.get(actor):
                if op == wire.OP_STOP_ACTOR:
                    shooter.stop = t
                else:
                    shooter.face = t
        elif op == wire.OP_CANCEL_ABILITY:
            actor, selector = ACTOR_VALUE.unpack_from(body)
            if actor in pending and pending[actor].selector == selector:
                discard(actor, "cancelled")
        elif op == wire.OP_PLAY_TGT_ABILITY:
            actor, target, selector = PLAY.unpack_from(body)
            shooter = shooters.get(actor)
            if shooter and target != ABSENT and selector in PROFILES[shooter.hero]:
                discard(actor, "superseded")
                pending[actor] = Play(
                    index,
                    t,
                    actor,
                    target,
                    shooter.hero,
                    selector,
                    shooter.speed(),
                    shooter.motion(t),
                )
        elif op == wire.OP_FIRE_PROJ:
            projectile, muzzle, scalar, operand, owner, source, dest = FIRE.unpack_from(
                body
            )
            actor = slots.get(owner)
            shooter = shooters.get(actor)
            if shooter is None:
                if owner not in slots:
                    result.extra["unknown owner"] += 1
                continue
            pair = muzzle, operand
            if shooter.hero == Hero.RINGO and pair == RINGO_SPLIT:
                result.extra["Ringo secondary"] += 1
                continue
            if shooter.hero == Hero.LYRA and pair == LYRA_HEAVY:
                result.extra["Lyra secondary"] += 1
                continue
            if operand not in OPERANDS[shooter.hero]:
                continue
            play = pending.get(actor)
            if owner != source or scalar or any(body[FIRE.size :]):
                result.extra["invalid fields"] += 1
            elif projectile in fired:
                result.extra["reused projectile"] += 1
            elif dest not in slots:
                result.extra["unknown target"] += 1
            elif not play:
                result.extra["unpaired"] += 1
            elif t - play.time > MAX_WINDUP:
                discard(actor, "expired")
                result.extra["late"] += 1
            elif (
                slots[dest] != play.target
                or pair not in PROFILES[play.hero][play.selector]
            ):
                result.extra["mismatch"] += 1
            else:
                del pending[actor]
                fired.add(projectile)
                died = deaths.get(play.target, -1) > play.index
                result.launches.append(Fire(play, index, t, projectile, operand, died))
    for actor in list(pending):
        discard(actor, "end of stream")
    for actor, records in stamina.items():
        result.markers[actor].extend(regular_markers(records))
    return result


def summary(result):
    groups = defaultdict(Counter)
    for fire in result.launches:
        play = fire.play
        key = play.hero.name, play.motion, result.phase(play), play.speed >= 1.5
        groups[key][fire.samples] += 1
    for (hero, motion, phase, fast), counts in sorted(groups.items()):
        speed = ">=1.5" if fast else "<1.5"
        delays = " ".join(f"{n * 100}ms={count}" for n, count in sorted(counts.items()))
        print(f"{hero} {motion} {phase} AS{speed}  {delays}")
    dead = sum(fire.target_died for fire in result.launches)
    print(f"paired={len(result.launches)} target-died-in-windup={dead}")
    print("plays without paired fire", dict(+result.missing))
    print("other records", dict(result.extra))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path, nargs="+")
    args = parser.parse_args(argv)
    for path in args.path:
        rows = read_framed_records(path, strict=True)
        result = audit((t, op, body) for _, _, t, op, body in rows)
        print(path.name)
        summary(result)


if __name__ == "__main__":
    main()
