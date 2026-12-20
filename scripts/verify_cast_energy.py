"""Audit negative energy deltas immediately preceding ARAL hero casts.

The three reference streams establish a debit for 27 primary cast forms.
Unseen forms, ranks and talents are coverage gaps, never evidence of a cost.
Run on the full ordered S->C stream. Filtering movement destroys adjacency.
"""

import argparse
from collections import Counter, deque
from dataclasses import dataclass, field, fields
import math
from pathlib import Path
import struct

from hero_event_report import ARAL_SCENE, SCENE_SETTINGS
from protocol_parity import MATCH_SETTINGS, SPAWN, VIEWER, previews
from protocol_parity_heroes import Op
from verify_hero_levels import LEVEL, LEVEL_INCREMENT
from verify_wire_contract import (
    HERO_TEMPLATE_NAMES,
    OP_APPLY_BUFF_COMPACT,
    OP_FIRE_PROJ,
    OP_HERO_SPAWN,
    OP_MOD_RES,
    OP_MOVE_CORR,
    OP_PLAY_PT_ABILITY as POINT,
    OP_PLAY_TGT_ABILITY as TARGET,
    OP_STOP_ACTOR,
    live_vgr_records,
    resolve_vgr_files,
)

# Every form below had a debit on *every* occurrence in the three original
# recordings. Preserve the observed fees for reporting, not as a rank table.
# Slot order is A, B, C. Values are (play opcode, selector, observed costs).
REFERENCE = {
    # ff8a37e1
    269: (
        (POINT, 0, (80, 100, 120, 140)),
        (TARGET, 2, (80, 90, 100)),
        (POINT, 3, (150, 175)),
    ),
    413: ((POINT, 0, (375, 475)), (TARGET, 4, (200,)), (TARGET, 8, (300, 450))),
    # 8033dd36, including Amael in b98d3255 as well
    266: ((POINT, 0, (40, 45, 50)), (TARGET, 1, (60, 65, 70)), (POINT, 2, (100,))),
    285: ((POINT, 0, (40, 45, 50)), (POINT, 1, (100,)), (POINT, 2, (150,))),
    436: ((TARGET, 0, (30, 35, 40, 45)), (TARGET, 2, (30,)), (POINT, 3, (50,))),
    925: ((TARGET, 0, (50, 55, 60)), (POINT, 1, (50, 60)), (TARGET, 2, (80,))),
    # b98d3255
    243: ((TARGET, 0, (40, 45)), (TARGET, 1, (50, 55)), (TARGET, 2, (100,))),
    249: ((POINT, 0, (130, 140)), (TARGET, 2, (20, 25)), (TARGET, 3, (20,))),
    440: ((TARGET, 0, (40, 45)), (POINT, 1, (60,)), (TARGET, 2, (100,))),
}
# Neither Kinetic nor Lorelai played a skill in the reference streams. Other
# meters (e.g. Stamina) cannot establish any requirement for index 2.
OTHER_METERS = {
    260: "Bloodrage",
    268: "Reboot",
    273: "Stamina",
    275: "Stamina",
    915: "ammo",
}
UNOBSERVED = {409, 420}
# The auxiliary variants that appeared without a debit (or for which a
# talent is required) are not additional representatives of their base cast.
SPECIAL = {
    243: {3: ("perk", "Double Down attack")},
    249: {1: ("A", "knockback attack"), 4: ("A", "talent")},
    260: {3: ("B", "empowered attack"), 4: ("B", "follow-up"), 5: ("C", "cancel")},
    268: {3: ("A", "dash"), 4: ("C", "detonation")},
    269: {1: ("A", "sigil detonation")},
    273: {1: ("A", "dash"), 2: ("A", "blink"), 5: ("C", "leap off")},
    275: {3: ("perk", "empowered attack")},
    413: {
        1: ("A", "release"),
        2: ("A", "quick release"),
        3: ("A", "queued"),
        5: ("B", "move"),
        6: ("B", "move"),
        7: ("B", "charged move"),
    },
    436: {1: ("A", "cancel"), 4: ("perk", "Shattered Fang talent")},
    440: {3: ("C", "follow-up"), 4: ("perk", "jungle attack")},
    915: {3: ("perk", "out of ammunition")},
    925: {3: ("A", "second press")},
}

ENERGY = 2
LYRA = 269
VARYA = 413
AMAEL = 925
CELESTE, INARA = 285, 440
# Windows 102405 Core Collapse and Dance of Leaves display zero cost on
# overdrive. Neither rank-five cast occurs in the original ARAL recordings.
FREE_RANK = {(CELESTE, POINT, 1): 5, (INARA, TARGET, 0): 5}
BASIC_MARK = 63
HEAVY_MISSILE = 64
FIRST_ACTOR, FIRST_SLOT = 1500, 16
ARAL_OPENING_LEVEL = 4
GRANT = struct.Struct(">II")
PADDED_GRANT_BYTES = GRANT.size + 6
TALENT = struct.Struct(">IBB")
DEBIT_DISTANCE = {"direct": 1, "stop": 2, "stop+correction": 3}
NO_DEBIT = "missing cast energy debit"
RESOURCE = struct.Struct(">IfBBBB2s")
STOP = struct.Struct(">I4s4x4s6s")
CORRECTION = struct.Struct(">I4s4s2s")
PLAY = {POINT: struct.Struct(">I12xB5s"), TARGET: struct.Struct(">I4xB5s")}
TRACKED = struct.Struct(">12xHBB")
BUFF = struct.Struct(">4xIH4xH")


@dataclass
class Coverage:
    """Paired means the form and envelope match, independent of the fee.

    Observed counts fees seen for the exact hero, play opcode and selector.
    Unverified counts debit pairs for a form without a reference charge.
    Free counts separately verified zero-cost casts with no debit.
    """

    actor: int
    template: int
    slot: str
    play: str
    casts: int = 0
    paired: int = 0
    observed: int = 0
    novel: int = 0
    unverified: int = 0
    free: int = 0
    reason: str = ""
    first: int | None = None


@dataclass(frozen=True)
class Cast:
    """A primary cast or an unverified debit pair, indexed from one in S→C order.

    Fee evidence compares the exact template, play opcode and selector only.
    Rank counts prior grants of this selector, not an inference from the fee.
    A partial stream can understate it. Missing evidence stays absent.
    """

    ordinal: int
    timestamp: float | None
    debit_ordinal: int | None
    actor: int
    template: int
    slot: str
    op: str
    selector: int
    cost: float | None
    variant: str
    evidence: str
    reference_costs: tuple[int, ...]
    hero_level: int
    rank: int | None
    grant_ordinals: tuple[int, ...]
    total_grants: int
    talent: int | None
    talent_level: int | None
    talent_ordinal: int | None
    viewer: int | None
    role: str
    reason: str


CAST_COLUMNS = tuple(f.name for f in fields(Cast))


def cast_rows(result):
    """Yield flat rows for CAST_COLUMNS. Empty cells distinguish unknown from zero."""

    def cell(value):
        if isinstance(value, tuple):
            return ",".join(map(str, value))
        return "" if value is None else value

    for cast in result.casts:
        yield tuple(cell(getattr(cast, key)) for key in CAST_COLUMNS)


@dataclass
class _Progress:
    team: int
    level: int
    grants: dict[int, list[int]] = field(default_factory=dict)
    talent: int | None = None
    talent_level: int | None = None
    talent_ordinal: int | None = None

    def observe(self, op, body, index):
        if op == Op.LEVEL and body[VIEWER.size :] == LEVEL_INCREMENT:
            self.level += 1
        elif (
            op == Op.GRANT
            and len(body) in (GRANT.size, PADDED_GRANT_BYTES)
            and not any(body[GRANT.size :])
        ):
            _, selector = GRANT.unpack_from(body)
            self.grants.setdefault(selector, []).append(index)
        elif op == Op.TALENT and len(body) == TALENT.size:
            _, self.talent, self.talent_level = TALENT.unpack(body)
            self.talent_ordinal = index


@dataclass
class Audit:
    pairs: Counter = field(default_factory=Counter)
    issues: Counter = field(default_factory=Counter)
    uncovered: Counter = field(default_factory=Counter)
    excluded: Counter = field(default_factory=Counter)
    coverage: list[Coverage] = field(default_factory=list)
    casts: list[Cast] = field(default_factory=list)
    first_error: str = ""

    def fail(self, index, row, reason):
        self.issues[reason] += 1
        if not self.first_error:
            self.first_error = f"event {index}, actor {row.actor}, {HERO_TEMPLATE_NAMES[row.template]} {row.slot} {row.play}, {reason}"
        if row.first is None:
            row.reason = reason
            row.first = index


def _name(op, selector):
    return ("Point" if op == POINT else "Target") + f"/{selector}"


def _debit(history, actor, corrected, *, free=False):
    """Only 041D, 041D→03FB and Amael A's 041D→03FB→042E qualify."""
    rev = iter(reversed(history))
    op, body = next(rev, (None, None))
    variant = "direct"
    correction = None
    if op == OP_MOVE_CORR and corrected:
        if len(body) != CORRECTION.size:
            return None, "invalid cast correction"
        who, x, z, padding = CORRECTION.unpack(body)
        if who != actor or any(padding):
            return None, "invalid cast correction"
        correction = (x, z)
        op, body = next(rev, (None, None))
    if op == OP_STOP_ACTOR:
        if len(body) != STOP.size:
            return None, "invalid intervening stop"
        who, x, z, flags = STOP.unpack(body)
        if who != actor or any(flags):
            return None, "invalid intervening stop"
        if correction and (x, z) != correction:
            return None, "inconsistent cast correction"
        variant = "stop+correction" if correction else "stop"
        op, body = next(rev, (None, None))
    elif correction:
        return None, "correction without stop"
    if op != OP_MOD_RES:
        return None, NO_DEBIT
    if len(body) != RESOURCE.size:
        return None, "invalid debit width"
    who, value, kind, mode, flag, aux, padding = RESOURCE.unpack(body)
    if kind != ENERGY:
        return None, NO_DEBIT
    if who != actor:
        return None, "wrong debit actor"
    if (mode, flag, aux) != (0, 1, 0) or any(padding):
        return None, "invalid debit mode or flags"
    # A regeneration tick can be the last packet before a free overdrive.
    # It cannot satisfy a paid cast. Zero and non-finite deltas remain invalid.
    if free and math.isfinite(value) and value > 0:
        return None, NO_DEBIT
    if not math.isfinite(value) or value >= 0:
        return None, "invalid debit amount"
    return -value, variant


def _attack(history, actor, template, cost):
    if template != VARYA or cost != 170 or not history:
        return False
    op, body = history[-1]
    # ff8a37e1, all 25 -170 charges immediately follow this one-second
    # compact buff from Varya. None is the cost of a 0415/0416 cast.
    return (
        op == OP_APPLY_BUFF_COMPACT
        and len(body) >= BUFF.size
        and BUFF.unpack_from(body) == (actor, 0x3C00, BASIC_MARK)
    )


def audit(events):
    """Count the observed evidence and gaps for one ordered ARAL server stream."""
    return _audit((op, body, None) for op, body in events)


def _audit(events):
    result = Audit()
    heroes, rows, slots = {}, {}, {}
    progress = {}
    viewer = None
    unpaired = Counter()
    history = deque(maxlen=3)

    def record_cast(row, prices, op, selector, tail, index, timestamp):
        row.casts += 1
        actor, template = row.actor, row.template
        state = progress[actor]
        grants = tuple(state.grants.get(selector, ()))
        free = len(grants) == FREE_RANK.get((template, op, selector))
        cost, variant = _debit(
            history,
            actor,
            bool(prices) and template == AMAEL and selector == 0,
            free=free,
        )
        if not prices and (any(tail) or cost is None):
            # Auxiliary forms and other resources stay in aggregate coverage.
            return
        reason = ""
        if any(tail):
            reason = "invalid cast padding"
        elif free and cost is not None:
            reason = "unexpected debit on free cast"
        elif free and variant == NO_DEBIT:
            row.free += 1
            cost, variant, evidence = 0, "free", "free"
        elif cost is None:
            reason = variant
        elif not prices:
            evidence = "unverified"
            row.unverified += 1
            unpaired[actor] -= 1
        else:
            row.paired += 1
            result.pairs[template, row.play, variant] += 1
            unpaired[actor] -= 1
            if cost in prices:
                evidence = "observed"
                row.observed += 1
            else:
                evidence = "novel"
                row.novel += 1
                result.uncovered[f"{actor} {row.play} unobserved fee {cost:g}"] += 1
        if reason:
            result.fail(index, row, reason)
            evidence = "invalid"
        if actor == viewer:
            role = "self"
        elif viewer in progress and {progress[viewer].team, state.team} <= {1, 2}:
            role = "ally" if progress[viewer].team == state.team else "enemy"
        else:
            role = "unknown"
        distance = DEBIT_DISTANCE.get(variant)
        result.casts.append(
            Cast(
                ordinal=index,
                timestamp=timestamp,
                debit_ordinal=index - distance if distance else None,
                actor=actor,
                template=template,
                slot=row.slot,
                op=f"{op:04X}",
                selector=selector,
                cost=cost,
                variant=variant if cost is not None else "",
                evidence=evidence,
                reference_costs=prices,
                hero_level=state.level,
                rank=len(grants) or None,
                grant_ordinals=grants,
                total_grants=sum(map(len, state.grants.values())),
                talent=state.talent,
                talent_level=state.talent_level,
                talent_ordinal=state.talent_ordinal,
                viewer=viewer,
                role=role,
                reason=reason if prices else row.reason,
            )
        )

    frame_time = None
    for index, (op, body, timestamp) in enumerate(events, 1):
        # A live VGR flushes a cast and its payment together. Never borrow
        # an adjacent packet from the previous step. Original previews have
        # no frame clock, so they still use uninterrupted record adjacency.
        if timestamp != frame_time:
            history.clear()
            frame_time = timestamp
        packet = op, body
        if op == MATCH_SETTINGS:
            (viewer,) = VIEWER.unpack_from(body)
        elif op == OP_HERO_SPAWN:
            template, _, actor, team = SPAWN.unpack_from(body)
            template &= 0xFFFF
            if actor in heroes:
                raise ValueError("duplicate ARAL declaration")
            heroes[actor] = template
            # The ARAL previews stop before the level field, as in verify_hero_levels.
            level = (
                int(LEVEL.unpack_from(body)[0])
                if len(body) >= LEVEL.size
                else ARAL_OPENING_LEVEL
            )
            progress[actor] = _Progress(team, level)
            for slot, (kind, selector, prices) in zip(
                "ABC", REFERENCE.get(template, ())
            ):
                key = actor, kind, selector
                rows[key] = Coverage(actor, template, slot, _name(kind, selector))
                slots[key] = prices
            if template in OTHER_METERS or template in UNOBSERVED:
                reason = OTHER_METERS.get(template, "no original cast")
                for slot, selector in zip(
                    "ABC", (0, 3, 4) if template == 273 else (0, 1, 2)
                ):
                    rows[actor, None, selector] = Coverage(
                        actor, template, slot, f"Unknown/{selector}", reason=reason
                    )
            elif template not in REFERENCE:
                result.uncovered[
                    f"{actor} template {template} absent from original"
                ] += 1
        elif op in (Op.LEVEL, Op.GRANT, Op.TALENT) and len(body) >= VIEWER.size:
            (actor,) = VIEWER.unpack_from(body)
            if actor in progress:
                progress[actor].observe(op, body, index)
        elif op in PLAY:
            if len(body) != PLAY[op].size:
                raise ValueError(f"invalid cast width at event {index}")
            actor, selector, tail = PLAY[op].unpack(body)
            template = heroes.get(actor)
            key = actor, op, selector
            row = rows.get(key)
            if key not in slots and actor in heroes:
                special = SPECIAL.get(template, {}).get(selector)
                if (pending := rows.pop((actor, None, selector), None)) is not None:
                    pending.play = _name(op, selector)
                    rows[key] = row = pending
                elif not row and (special or selector < 7 or op == POINT):
                    primary = next(
                        (
                            s
                            for s, (_, num, _) in zip(
                                "ABC", REFERENCE.get(template, ())
                            )
                            if num == selector
                        ),
                        "?",
                    )
                    slot, note = special or (
                        primary,
                        OTHER_METERS.get(template, "no original cast form"),
                    )
                    row = rows.setdefault(
                        key,
                        Coverage(
                            actor, template, slot, _name(op, selector), reason=note
                        ),
                    )
            if row:
                record_cast(
                    row, slots.get(key, ()), op, selector, tail, index, timestamp
                )
        elif op == OP_MOD_RES and len(body) == RESOURCE.size:
            actor, value, kind, *_ = RESOURCE.unpack(body)
            if actor in heroes and kind == ENERGY and value < 0:
                if _attack(history, actor, heroes[actor], -value):
                    result.excluded["Varya basic"] += 1
                    # It must not be available to satisfy a subsequent cast.
                    packet = None, b""
                else:
                    unpaired[actor] += 1
        elif op == OP_FIRE_PROJ and len(body) >= TRACKED.size and history:
            operand, owner, source = TRACKED.unpack_from(body)
            actor = FIRST_ACTOR + owner - FIRST_SLOT
            prev, data = history[-1]
            if (
                operand == HEAVY_MISSILE
                and owner == source
                and heroes.get(actor) == LYRA
                and prev == OP_MOD_RES
                and len(data) == RESOURCE.size
            ):
                who, value, kind, *_ = RESOURCE.unpack(data)
                if actor == who and kind == ENERGY and value < 0:
                    result.excluded["Lyra heavy"] += 1
                    unpaired[actor] -= 1
        history.append(packet)
    for actor, count in unpaired.items():
        if count:
            result.uncovered[f"{actor} unpaired negative energy"] += count
    result.coverage = list(rows.values())
    for row in result.coverage:
        if not row.casts and not row.reason:
            row.reason = "missing cast"
        outstanding = row.casts - row.paired - row.free
        if row.reason and (not row.casts or outstanding):
            result.uncovered[f"{row.actor} {row.slot} {row.play} {row.reason}"] += max(
                outstanding, 1
            )
        if not row.reason:
            if row.free == row.casts:
                row.reason = "free at observed rank"
            elif row.novel and row.observed:
                row.reason = "paired, some fees unseen"
            elif row.novel:
                row.reason = "paired, fees unseen"
            else:
                row.reason = "paired, fees observed"
    return result


def audit_path(path, *, preview=False):
    def records():
        if preview:
            # Decoded JSONL provides ordinals, but no replay clock.
            for op, _, body in previews(path):
                yield op, body, None
            return
        _, chunks = resolve_vgr_files(path, include_partial=True)
        previous = 0.0
        for chunk in chunks:
            frames = live_vgr_records(chunk.read_bytes(), chunk.name, previous)
            previous = frames[-1][0]
            for timestamp, op, body in frames:
                yield op, body, timestamp

    def stream():
        scene = False
        declarations = 0
        for op, body, timestamp in records():
            if op == SCENE_SETTINGS:
                if scene or body[:64].rstrip(b"\0") != ARAL_SCENE:
                    raise ValueError("expected one Casual ARAL scene")
                scene = True
            if op == OP_HERO_SPAWN:
                if not scene:
                    raise ValueError("ARAL declaration before scene")
                declarations += 1
            yield op, body, timestamp
        if not scene:
            raise ValueError("missing Casual ARAL scene")
        if declarations != 6:
            raise ValueError("expected six Casual ARAL heroes")

    return _audit(stream())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--aral", type=Path, action="append", default=[])
    parser.add_argument("--live-aral", type=Path, action="append", default=[])
    args = parser.parse_args()
    if not args.aral and not args.live_aral:
        parser.error("provide --aral or --live-aral")
    failed = False
    for preview, paths in ((True, args.aral), (False, args.live_aral)):
        for path in paths:
            report = audit_path(path, preview=preview)
            print(
                path.name,
                sum(report.pairs.values()),
                "paired",
                dict(report.issues),
                report.first_error,
            )
            for row in report.coverage:
                print(
                    row.actor,
                    HERO_TEMPLATE_NAMES.get(row.template, row.template),
                    row.slot,
                    row.play,
                    f"paired={row.paired}/{row.casts}",
                    f"observed={row.observed}",
                    f"novel={row.novel}",
                    f"unverified={row.unverified}",
                    f"free={row.free}",
                    row.reason,
                )
            failed |= bool(report.issues)
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
