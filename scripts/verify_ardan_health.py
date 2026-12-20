#!/usr/bin/env python3
"""Replay Julia's Gift against the original ARAL 04 server stream.

The grouping witnesses below are observations from this one seat. Arrival
times identify batches of messages. They do not expose the simulation tick.
All references to server records use zero-based ordinals, including gaps.
"""

import argparse
from collections import Counter
from dataclasses import dataclass, field, replace
from enum import Enum
import hashlib
from itertools import groupby
import math
from pathlib import Path
import struct

from hero_event_report import ARAL_FRAME_BYTES, ARAL_SCENE, OP_LEVEL_UP, SCENE_SETTINGS
from verify_hero_levels import (
    ACTOR,
    IDENTITY,
    ATTRIBUTE,
    LEVEL,
    LEVEL_INCREMENT,
    RESOURCE,
)
import verify_wire_contract as wire


ARDAN = 1500
ROSTER = {1500: 257, 1501: 260, 1502: 409, 1503: 243, 1504: 926, 1505: 280}
SERVER_RECORDS = 100_993
SERVER_INDEX = struct.Struct(">I")
SPAWN_HEALTH = struct.Struct(">42x2f")
IMPACT = struct.Struct(">IIf10s")
HEAL_TAIL = bytes.fromhex("00050000000000000000")
HEALTH, METER, BARRIER = 0, 3, 4
HEAL_MODIFIER = 33
WIDTHS = {
    op: ARAL_FRAME_BYTES[op] - 2
    for op in (
        wire.OP_MOD_ATTR,
        wire.OP_MOD_RES,
        wire.OP_APPLY_BUFF_COMPACT,
        wire.OP_ACTOR_DEATH,
        wire.OP_ACTOR_RESPAWN,
        OP_LEVEL_UP,
    )
}
WIDTHS[wire.OP_HEALTH_IMPACT] = IMPACT.size
# Independent fixture for the order, source, damage and other self-heals.
# For every Ardan 041E hash BE32(index) || body. Zero the amount of every
# predicted response, including both pulses after the single self-hit.
IMPACT_LAYOUT = "d4e5b115ee522f131dc9c2acab1f8dc831bfeaa03174ad8df41b8e72cb996b12"
FLOAT = struct.Struct(">f")


def f32(value):
    return FLOAT.unpack(FLOAT.pack(value))[0]


STARTING_HP = f32(1328.92)
GROWTH = f32(163.64)
MISSING_RATE = f32(0.008)


def julias_gift(missing, damage, modifier):
    amount = min(f32(missing * MISSING_RATE), f32(damage * 0.75))
    # Retain the product until rounding the sum, as with f32::mul_add.
    return f32(amount + amount * modifier)


class Model(Enum):
    REFERENCE = "staged sample and batch-start modifier"
    SINGLE = "one sample per arrival time"
    PER_HIT = "fresh sample per hit"
    CURRENT = "immediate modifier"
    FUSED = "fused level growth"
    RATIO = "health ratio times new maximum"
    DELTA = "growth from difference of maxima"
    HEAL_FIRST = "heal before damage"
    NET = "subtract net damage"


@dataclass
class Health:
    level: int = 4
    hp: float = STARTING_HP
    bonus: float = 0.0
    barrier: float = 0.0
    modifier: float = 0.0
    dead: bool = False
    sample: float = 0.0

    @property
    def maximum(self):
        return f32(f32(838 + GROWTH * (self.level - 1)) + self.bonus)

    def heal(self, amount):
        self.hp = min(self.maximum, f32(self.hp + amount))

    def level_up(self, model):
        old = self.maximum
        self.level += 1
        if self.dead:
            return
        fraction = f32(self.hp / old)
        if model == Model.RATIO:
            self.hp = f32(fraction * self.maximum)
        else:
            growth = f32(self.maximum - old) if model == Model.DELTA else GROWTH
            delta = fraction * growth
            self.heal(delta if model == Model.FUSED else f32(delta))

    def hit(self, model, damage, modifier, first, resample):
        if first or model == Model.PER_HIT or (resample and model != Model.SINGLE):
            self.sample = f32(self.maximum - self.hp)
        if model == Model.CURRENT:
            modifier = self.modifier
        gift = julias_gift(self.sample, damage, modifier)
        loss = max(0.0, f32(damage - self.barrier))
        self.barrier = max(0.0, f32(self.barrier - damage))
        if model == Model.HEAL_FIRST:
            self.heal(gift)
        elif model == Model.NET:
            loss = f32(loss - gift)
        # Lethal hits still have replies. The separate 0430 ends the life.
        self.hp = f32(self.hp - loss)
        return gift


@dataclass
class Report:
    hits: int = 0
    silent: int = 0
    replies: int = 0
    other: int = 0
    wounded: int = 0
    rounded_factor: int = 0
    rounded_product: int = 0
    resampled: list[int] = field(default_factory=list)
    errors: Counter = field(default_factory=Counter)
    isolated: Counter = field(default_factory=Counter)
    first_error: dict[Model, int] = field(default_factory=dict)

    def compare(self, index, gifts, isolated, raw, modifier):
        self.hits += 1
        gift = gifts[Model.REFERENCE]
        if modifier:
            self.wounded += 1
            self.rounded_factor += f32(raw * f32(0.67)) != gift
            self.rounded_product += f32(raw + f32(raw * modifier)) != gift
        for model, predicted in gifts.items():
            if predicted != gift:
                self.errors[model] += 1
                self.first_error.setdefault(model, index)
        for model, predicted in isolated.items():
            self.isolated[model] += predicted != gift


def read_records(path):
    """Accept an ordered server-only VGR or the original gameplay TSV export."""
    if path.is_dir():
        path = path / "game4.tsv"
    if path.suffix == ".tsv":
        # The redacted export retains an ordinal for every message, exact
        # arrival times and the first 12 declaration bytes. No header.
        with path.open(encoding="utf-8") as stream:
            for line in stream:
                time, op, body = line.split()
                yield float(time), int(op), b"" if body == "-" else bytes.fromhex(body)
        return
    records = wire.read_all_records([path])
    if not records or sum(10 + len(b) for _, _, _, b in records) != path.stat().st_size:
        raise ValueError("incomplete server recording")
    for _, time, op, body in records:
        yield time, op, body


def select(records, *, redacted=False):
    heroes = {}
    scene = False
    previous = -math.inf
    count = 0
    for index, (time, op, body) in enumerate(records):
        count += 1
        if not math.isfinite(time) or time < previous:
            raise ValueError(f"invalid server time at #{index}")
        previous = time
        if op == SCENE_SETTINGS:
            expected = (
                b"" if redacted else ARAL_SCENE.ljust(ARAL_FRAME_BYTES[op] - 2, b"\0")
            )
            if scene or body != expected:
                raise ValueError("invalid ARAL scene")
            scene = True
        elif op == wire.OP_HERO_SPAWN:
            size = IDENTITY.size if redacted else ARAL_FRAME_BYTES[op] - 2
            if not scene or len(body) != size:
                raise ValueError(f"invalid hero declaration at #{index}")
            template, actor = IDENTITY.unpack_from(body)
            if actor in heroes or ROSTER.get(actor) != template:
                raise ValueError("expected ARAL 04 hero roster")
            heroes[actor] = template
            if actor == ARDAN and not redacted:
                pools = SPAWN_HEALTH.unpack_from(body)
                if pools != (STARTING_HP, STARTING_HP) or LEVEL.unpack_from(body) != (
                    4.0,
                ):
                    raise ValueError("unexpected Ardan spawn health or level")
        elif op in WIDTHS:
            if len(body) != WIDTHS[op]:
                raise ValueError(f"invalid {op:04X} width at #{index}")
            if op != wire.OP_APPLY_BUFF_COMPACT and ACTOR.unpack_from(body)[0] != ARDAN:
                continue
            if not scene or (op != wire.OP_APPLY_BUFF_COMPACT and ARDAN not in heroes):
                raise ValueError(f"gameplay before declaration at #{index}")
            yield time, index, op, body
    if heroes != ROSTER or count != SERVER_RECORDS:
        raise ValueError(f"incomplete ARAL 04 server stream ({count} records)")


@dataclass
class Batch:
    """Track boundaries between successive hits in one arrival batch."""

    modifier: float
    source: int | None = None
    missing: float = 0.0
    meter: bool = False
    areas: set[int] = field(default_factory=set)

    def predict(self, index, attacker, damage, states, result):
        main = states[Model.REFERENCE]
        first = self.source is None
        split = not first and (
            attacker in self.areas or (self.meter and self.source != attacker)
        )
        if split:
            result.resampled.append(index)
        missing = f32(main.maximum - main.hp)
        if first:
            self.missing = missing
        # Hold the validated HP path fixed for one-hit comparisons.
        isolated = {
            Model.SINGLE: julias_gift(self.missing, damage, self.modifier),
            Model.PER_HIT: julias_gift(missing, damage, self.modifier),
            Model.CURRENT: julias_gift(
                missing if first or split else main.sample,
                damage,
                main.modifier,
            ),
        }
        self.source, self.meter = attacker, False
        self.areas.clear()
        gifts = {
            model: state.hit(model, damage, self.modifier, first, split)
            for model, state in states.items()
        }
        raw = julias_gift(main.sample, damage, 0.0)
        result.compare(index, gifts, isolated, raw, self.modifier)
        return gifts


def audit(events, *, initial=None, reference=False):
    """Replay each hypothesis with its own predictions, never observed gift amounts."""
    states = {model: replace(initial or Health()) for model in Model}
    main = states[Model.REFERENCE]
    result = Report()
    layout = hashlib.sha256()
    for _, records in groupby(events, key=lambda row: row[0]):
        batch = Batch(main.modifier)
        pending = []
        for _, index, op, body in records:
            if op == wire.OP_APPLY_BUFF_COMPACT:
                target, caster, *_ = wire.BUFF_PREFIX.unpack_from(body)
                if target not in (ARDAN, caster):
                    batch.areas.add(caster)
            elif op == wire.OP_MOD_RES:
                _, value, resource, mode, *_ = RESOURCE.unpack(body)
                if resource == METER:
                    batch.meter = True
                elif resource in (HEALTH, BARRIER):
                    if mode or not math.isfinite(value):
                        raise ValueError(f"invalid resource delta at #{index}")
                    for state in states.values():
                        if resource == BARRIER:
                            state.barrier = max(0.0, f32(state.barrier + value))
                        elif not state.dead:
                            state.heal(value)
            elif op == wire.OP_MOD_ATTR:
                _, _, value, attribute, *_ = ATTRIBUTE.unpack(body)
                if not math.isfinite(value):
                    raise ValueError(f"invalid attribute at #{index}")
                for state in states.values():
                    if attribute == HEALTH:
                        state.bonus = f32(state.bonus + value)
                        if not state.dead:
                            state.heal(value)
                    elif attribute == HEAL_MODIFIER:
                        state.modifier = f32(state.modifier + value)
            elif op == OP_LEVEL_UP:
                if body[ACTOR.size :] != LEVEL_INCREMENT or main.level >= 12:
                    raise ValueError(f"invalid level at #{index}")
                for model, state in states.items():
                    state.level_up(model)
            elif op in (wire.OP_ACTOR_DEATH, wire.OP_ACTOR_RESPAWN):
                dead = op == wire.OP_ACTOR_DEATH
                if dead == main.dead or pending:
                    raise ValueError(f"invalid death or respawn at #{index}")
                for state in states.values():
                    state.dead = dead
                    state.barrier = 0.0
                    state.hp = 0.0 if dead else state.maximum
            elif op == wire.OP_HEALTH_IMPACT:
                _, attacker, value, tail = IMPACT.unpack(body)
                if main.dead or not math.isfinite(value) or value == 0:
                    raise ValueError(f"invalid impact at #{index}")
                layout.update(SERVER_INDEX.pack(index))
                if value < 0:
                    layout.update(body)
                    gifts = batch.predict(index, attacker, -value, states, result)
                    gift = gifts[Model.REFERENCE]
                    if gift:
                        # Two pairs of nested same-source hits have identical replies.
                        # Only the single self-hit has two matching 041E responses.
                        if attacker == ARDAN:
                            pending.append((index, attacker, gifts, True))
                        pending.append((index, attacker, gifts, False))
                    else:
                        result.silent += 1
                        # A counterfactual may predict healing for a silent hit.
                        for model, state in states.items():
                            if model not in (Model.HEAL_FIRST, Model.NET):
                                state.heal(gifts[model])
                    continue
                if tail != HEAL_TAIL:
                    raise ValueError(f"invalid healing fields at #{index}")
                if not pending:
                    if attacker != ARDAN or not reference:
                        raise ValueError(f"unexpected heal at #{index}")
                    # Only the full recording can supply external self-heals.
                    # Their positions and values must pass the fixture below.
                    layout.update(body)
                    result.other += 1
                    for state in states.values():
                        state.heal(value)
                    continue
                hit, expected, gifts, extra = pending.pop()
                if attacker != expected or value != gifts[Model.REFERENCE]:
                    raise ValueError(
                        f"heal #{index} for hit #{hit} expected source {expected} "
                        f"and {gifts[Model.REFERENCE]}, got {attacker} and {value}"
                    )
                result.replies += 1
                layout.update(IMPACT.pack(ARDAN, attacker, 0.0, tail))
                for model, state in states.items():
                    if extra or model not in (Model.HEAL_FIRST, Model.NET):
                        state.heal(gifts[model])
        if pending:
            raise ValueError(f"missing heal for hit #{pending[-1][0]}")
    if not result.hits:
        raise ValueError("no Ardan impacts")
    if reference and layout.hexdigest() != IMPACT_LAYOUT:
        raise ValueError("ARAL 04 impact order, inputs or other self-heals changed")
    return result


def check(records, *, redacted=False):
    return audit(select(records, redacted=redacted), reference=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--aral",
        type=Path,
        required=True,
        help="game4.tsv, its directory or a server-only VGR",
    )
    args = parser.parse_args()
    try:
        result = check(
            read_records(args.aral),
            redacted=args.aral.is_dir() or args.aral.suffix == ".tsv",
        )
    except (OSError, ValueError, OverflowError, struct.error) as error:
        parser.exit(1, f"ARAL 04 failed: {error}\n")
    print(
        f"ARAL 04, {result.hits} hits, {result.silent} silent, {result.replies} "
        f"predicted pulses (one self-hit pair), {result.other} other self-heals, "
        f"{result.wounded} wounded hits"
    )
    print("Fresh samples within arrival batches (zero-based)", *result.resampled)
    print(
        f"Wounded hits differing by rounding, {result.rounded_factor} with 0.67f "
        f"and {result.rounded_product} with a rounded penalty before adding"
    )
    print(
        "Each model carries its own predictions forward. Isolated counts hold prior HP fixed."
    )
    for model in Model:
        first = (
            f", first difference #{result.first_error[model]}"
            if result.errors[model]
            else ""
        )
        isolated = (
            f", isolated {result.hits - result.isolated[model]}/{result.hits}"
            if model in result.isolated
            else ""
        )
        print(
            f"{result.hits - result.errors[model]}/{result.hits} exact, {model.value}{first}{isolated}"
        )


if __name__ == "__main__":
    main()
