"""Check the terminal action against the preceding structure damage and deaths."""

from enum import IntEnum
import math
import struct

from verify_wire_contract import (
    MINION_TEMPLATES,
    OP_ACTOR_DEATH,
    OP_ENTITY_SPAWN,
    OP_HEALTH_IMPACT,
    TURRET_TEMPLATES,
)

CRYSTAL_TEAM = {292: 1, 293: 2, 295: 1, 296: 2}
CAPTURED_BLACKCLAW = 333
# Captured Blackclaw contributes to the simulation's minion damage totals
# but also has spell impacts. Only lane minions establish the type-4 rule.
STRUCTURE_MINIONS = MINION_TEMPLATES | {CAPTURED_BLACKCLAW}
MINION_IMPACT = 4
IMPACT_TYPE_OFFSET = 14
SHATTER = 0x0452
REPORT = 0x048D
RESULT = 0x03F1
RATIO_OFFSET = 0x63C
AUX_OFFSET = 0x590
REPORT_SIZE = 1614
RATIOS = struct.Struct(">4f")
AUXILIARY = struct.Struct(">19I")
SOURCES = ("tower_other", "tower_minion", "crystal_other", "crystal_minion")
COLUMNS = (
    "recording",
    "winner",
    "reason",
    "crystal_loser",
    "shatter",
    "statistics",
    "result",
    "minion_hits_after_death",
    *SOURCES,
    *("reported_" + key for key in SOURCES),
    "auxiliary",
)


class Reason(IntEnum):
    CRYSTAL = 0
    SURRENDER = 2


def verify(records, preview=False):
    # Retain the type after death. Projectiles may outlive the releasing actor.
    templates = {}
    fallen_minions = set()
    late_hits = 0
    damage = [0.0] * len(SOURCES)
    dead = []
    reported = ("",) * len(SOURCES)
    auxiliary = ""
    shatter = report = result = 0
    for ordinal, (op, size, body) in enumerate(records, 1):
        if op == OP_ENTITY_SPAWN:
            template, actor = struct.unpack_from(">I4xI", body)
            templates[actor] = template
            fallen_minions.discard(actor)
        elif op == OP_HEALTH_IMPACT:
            target, source, value = struct.unpack_from(">IIf", body)
            if value < 0 and source in fallen_minions:
                late_hits += 1
                if body[IMPACT_TYPE_OFFSET] != MINION_IMPACT:
                    raise ValueError(
                        f"lost minion impact type after death at {ordinal}"
                    )
            template = templates.get(target)
            if template in TURRET_TEMPLATES or template in CRYSTAL_TEAM:
                if not math.isfinite(value):
                    raise ValueError(f"non-finite structure impact at {ordinal}")
                if value < 0:
                    slot = 2 * (template in CRYSTAL_TEAM) + (
                        templates.get(source) in STRUCTURE_MINIONS
                    )
                    damage[slot] -= value
        elif op == OP_ACTOR_DEATH:
            (actor,) = struct.unpack_from(">I", body)
            template = templates.get(actor)
            if template in MINION_TEMPLATES:
                fallen_minions.add(actor)
            if template in CRYSTAL_TEAM:
                dead.append(CRYSTAL_TEAM[template])
        elif op == SHATTER:
            if shatter or body != bytes(6):
                raise ValueError(f"invalid crystal shatter at {ordinal}")
            shatter = ordinal
        elif op == REPORT:
            if report or size != REPORT_SIZE + 2:
                raise ValueError(f"invalid statistics at {ordinal}")
            report = ordinal
            if not preview:
                reported = RATIOS.unpack_from(body, RATIO_OFFSET)
                auxiliary = ",".join(map(str, AUXILIARY.unpack_from(body, AUX_OFFSET)))
        elif op == RESULT:
            if result or not report or report != ordinal - 1:
                raise ValueError("expected one consecutive 048D/03F1")
            result = ordinal
            winner, code, reserved = struct.unpack(">IBB", body)
            reason = Reason(code)
            if winner not in (1, 2) or reserved:
                raise ValueError("invalid winner or padding")
    if not result:
        raise ValueError("missing result")
    if reason == Reason.CRYSTAL:
        if not 0 < shatter < report or dead != [3 - winner]:
            raise ValueError(f"crystal death {dead} inconsistent with winner {winner}")
    elif shatter or dead:
        raise ValueError("crystal shattered in a surrender")
    if not preview:
        for label, actual, expected in zip(SOURCES, reported, damage, strict=True):
            # The producer accumulates f32, the independent sum uses binary64.
            if not math.isclose(actual, expected, abs_tol=0.001, rel_tol=1e-6):
                raise ValueError(f"{label} in 048D = {actual}, 041E sum = {expected}")
    return (
        winner,
        reason.name.lower(),
        dead[0] if dead else "",
        shatter or "",
        report,
        result,
        late_hits,
        *damage,
        *reported,
        auxiliary,
    )
