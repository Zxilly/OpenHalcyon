"""Audit hero combat counters in Solo Rise VGR and decoded ARAL previews."""

import argparse
from collections import Counter
from dataclasses import dataclass, field
import math
from pathlib import Path
import struct

from hero_event_report import SCENE_SETTINGS, aral_events, vgr_events
from verify_wire_contract import (
    OP_ACTOR_DEATH,
    OP_HERO_SPAWN,
    OP_MOD_ATTR,
    OP_MOD_RES,
    RISE_SOLO_MODE,
)

IDENTITY = struct.Struct(">I4xI")
DEATH = struct.Struct(">II")
ATTRIBUTE = struct.Struct(">IIfBBB7s")
UNATTRIBUTED = 0xFFFFFFFF
SPAWN_TOTALS = struct.Struct(">298x4f")  # kills, deaths, assists, creep score
RESOURCE = struct.Struct(">IfBBBB2s")
KILLS, DEATHS = 41, 42
KILL_RUN, DEATH_RUN, ASSISTS, ASSIST_RUN, AMBIENT, CREEPS, CREEP_RUN = range(9, 16)
STREAKS = (KILL_RUN, DEATH_RUN, ASSIST_RUN, CREEP_RUN)
F32 = struct.Struct(">f")


def wire_float(value):
    return F32.unpack(F32.pack(value))[0]


@dataclass
class Audit:
    heroes: dict = field(default_factory=dict)
    modes: Counter = field(default_factory=Counter)
    issues: Counter = field(default_factory=Counter)
    examples: dict = field(default_factory=dict)
    confirmed_resets: int = 0
    kill_payments: int = 0
    assist_payments: int = 0
    assisted_kills: Counter = field(default_factory=Counter)

    def fail(self, reason, index, actor):
        self.issues[reason] += 1
        self.examples.setdefault(reason, (index, actor))


def preceding_bounty(previous, actor):
    """Gold immediately before a kill or assist. Ignore timed income."""
    if previous is None or previous[0] != OP_MOD_RES:
        return None
    owner, value, resource, mode, first, second, padding = RESOURCE.unpack(previous[1])
    if (owner, resource, mode, first, second, padding) != (actor, 6, 0, 1, 0, bytes(2)):
        return None
    return value if math.isfinite(value) and value > 0 else None


def check(events, *, aral):
    """Keep history across checkpoints within a match, never across matches."""
    result = Audit()
    scene = aral  # aral_events already checks the scene and server sequence.
    active = set()
    from_declaration = set()
    totals = Counter()
    pending = None
    assists = []
    max_helpers = 2 if aral else 4
    mode_label = "ARAL" if aral else "Rise"
    shares = {wire_float(1 / n) for n in range(1, max_helpers + 1)}
    victim = killer = None
    fallen = finisher = None
    prior = kill_gold = assist_gold = None
    death_run = kill_run = False
    last_reset = 0

    def finish_death():
        # A replay may redeclare a corpse, and ARAL deaths after the
        # crystal shatters have no scoreboard delta. Only a real 041C/42
        # establishes that this death should have affected the scoreboard.
        if victim is not None and finisher in result.heroes and finisher != victim:
            if killer is None:
                result.fail("missing hero kill credit", index, finisher)
            elif killer != finisher:
                result.fail("incorrect hero kill credit", index, killer)
        if (killer is not None or death_run) and not (death_run and kill_run):
            result.fail("incomplete credited kill", index, killer)
        if (killer, DEATH_RUN) in active:
            result.fail("missing killer reset", index, killer)
        if assists:
            count = len(assists)
            weights = tuple(weight for _, weight, _ in assists)
            result.assisted_kills[weights] += 1
            if count > max_helpers or weights != (wire_float(1 / count),) * count:
                result.fail(f"{mode_label} assist split", index, victim)
            helpers = set()
            # Divide the pool once. Multiplying by an already rounded
            # binary32 third can introduce a spurious one-ULP difference.
            expected = (
                None if kill_gold is None else wire_float(kill_gold / (2 * count))
            )
            for helper, _, gold in assists:
                if helper in helpers or helper in (killer, victim):
                    result.fail("incorrect assistant", index, helper)
                helpers.add(helper)
                if expected is None or gold != expected:
                    result.fail(f"wrong {mode_label} assist gold", index, helper)
                else:
                    result.assist_payments += 1
            assists.clear()

    index = 0
    for index, (op, body) in enumerate(events, 1):
        previous, prior = prior, (op, body)
        if op == SCENE_SETTINGS:
            if aral or body[:64].rstrip(b"\0") != RISE_SOLO_MODE:
                raise ValueError("expected Solo Rise scene")
            scene = True
        if op == OP_HERO_SPAWN:
            template, actor = IDENTITY.unpack_from(body)
            template &= 0xFFFF
            if (
                not scene
                or not actor
                or result.heroes.setdefault(actor, template) != template
            ):
                raise ValueError("missing scene or changed hero identity")
            if len(body) >= SPAWN_TOTALS.size:
                # A late declaration can already include a kill, assist or
                # last hit with no live delta. Repeated identical totals do
                # not grant a fresh streak after a confirmed reset.
                for resource, total in zip(STREAKS, SPAWN_TOTALS.unpack_from(body)):
                    key = actor, resource
                    if total > totals[key]:
                        # The total alone does not prove an ongoing streak.
                        # Permit a reset, but do not require one.
                        from_declaration.add(key)
                    totals[key] = total
            continue
        if op not in (SCENE_SETTINGS, OP_ACTOR_DEATH, OP_MOD_ATTR, OP_MOD_RES):
            continue
        actor = None if op == SCENE_SETTINGS else struct.unpack_from(">I", body)[0]
        if actor is not None and actor not in result.heroes:
            continue
        if op in (SCENE_SETTINGS, OP_ACTOR_DEATH):
            finish_death()
            if op == OP_ACTOR_DEATH:
                fallen, finisher = DEATH.unpack_from(body)
            else:
                fallen = finisher = None
            victim = killer = None
            kill_gold = assist_gold = None
            death_run = kill_run = False
            last_reset = 0
            if pending:
                result.fail("missing counter pair", index, pending[0])
                pending = None
            continue
        if op == OP_MOD_ATTR:
            # 0430 may name the finishing tower. 041C/41 identifies the
            # credited hero. Uncredited tower deaths carry 42 alone.
            if len(body) != ATTRIBUTE.size:
                raise ValueError("unexpected hero 041C width")
            _, source, amount, stat, layer, mode, padding = ATTRIBUTE.unpack(body)
            if source != UNATTRIBUTED or stat not in (KILLS, DEATHS):
                continue
            if amount != 1 or layer or mode or any(padding):
                result.fail("invalid hero score increment", index, actor)
            if stat == DEATHS:
                if actor != fallen:
                    result.fail("incorrect death victim", index, actor)
                if victim is not None:
                    result.fail("duplicate death credit", index, actor)
                victim = actor
                totals[actor, DEATH_RUN] += 1
            elif stat == KILLS:
                if actor == fallen:
                    result.fail("self kill credit", index, actor)
                if killer is not None:
                    result.fail("duplicate kill credit", index, actor)
                killer = actor
                kill_gold = preceding_bounty(previous, actor)
                if kill_gold is None:
                    result.fail("missing preceding kill gold", index, actor)
                else:
                    result.kill_payments += 1
                totals[actor, KILL_RUN] += 1
                if any(
                    (victim, r) in active for r in (KILL_RUN, ASSIST_RUN, CREEP_RUN)
                ):
                    result.fail("missing victim reset", index, victim)
            continue
        if len(body) != RESOURCE.size:
            raise ValueError("unexpected hero 041D width")
        actor, amount, resource, mode, flag1, flag2, padding = RESOURCE.unpack(body)
        if resource not in range(KILL_RUN, CREEP_RUN + 1):
            continue
        result.modes[mode, flag1, flag2] += 1
        key = actor, resource
        if pending and (pending != key or mode != 0):
            result.fail("incorrect counter pair", index, actor)
        if resource in (ASSIST_RUN, CREEP_RUN) and not mode and not pending:
            result.fail("unpaired streak", index, actor)
        pending = None
        if (flag1, flag2, padding) != (1, 0, b"\0\0"):
            result.fail("flags or padding", index, actor)
        if mode == 1:
            if resource not in STREAKS or body[4:8] != bytes(4):
                result.fail("invalid absolute counter", index, actor)
                continue
            if key in active:
                result.confirmed_resets += 1
                active.remove(key)
            elif key not in from_declaration:
                result.fail("reset without prior increase", index, actor)
            from_declaration.discard(key)
            if resource == DEATH_RUN:
                if not kill_run or actor != killer:
                    result.fail("incorrect killer reset", index, actor)
            elif (
                not death_run
                or killer is not None
                or actor != victim
                or resource <= last_reset
            ):
                result.fail("incorrect victim reset", index, actor)
            else:
                last_reset = resource
            continue
        if mode != 0 or not (
            amount == 1 or (resource == ASSIST_RUN and amount in shares)
        ):
            result.fail("invalid increment", index, actor)
            continue
        if resource in STREAKS:
            active.add(key)
        if resource == DEATH_RUN:
            if actor != victim or killer is not None or death_run:
                result.fail("incorrect victim increment", index, actor)
            death_run = True
        elif resource == KILL_RUN:
            if actor != killer or not death_run or kill_run:
                result.fail("incorrect killer increment", index, actor)
            kill_run = True
        elif resource == ASSIST_RUN:
            assists.append((actor, amount, assist_gold))
            assist_gold = None
        elif resource in (ASSISTS, CREEPS):
            if resource == ASSISTS:
                assist_gold = preceding_bounty(previous, actor)
            pending = actor, ASSIST_RUN if resource == ASSISTS else CREEP_RUN
            totals[pending] += 1
    finish_death()
    if pending:
        result.fail("missing counter pair", index, pending[0])
    if not result.modes:
        raise ValueError("no hero combat counters observed")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--solo", type=Path, action="append", default=[])
    parser.add_argument("--aral", type=Path, action="append", default=[])
    args = parser.parse_args()
    if not (args.solo or args.aral):
        parser.error("provide a Solo recording or an ARAL preview")
    failed = False
    for aral, paths in ((False, args.solo), (True, args.aral)):
        for number, path in enumerate(paths, 1):
            label = f"{'ARAL' if aral else 'Solo'} {number}"
            events = (
                aral_events(path) if aral else vgr_events(path, include_partial=True)
            )
            try:
                audit = check(events, aral=aral)
            except (OSError, ValueError, KeyError, TypeError, struct.error) as exc:
                parser.exit(1, f"{label} failed: {exc}\n")
            print(
                f"{label}, {len(audit.heroes)} heroes, {audit.modes.total()} counter rows, "
                f"{audit.confirmed_resets} confirmed resets"
            )
            print("  (mode, flag1, flag2)", dict(sorted(audit.modes.items())))
            print(
                f"  {audit.kill_payments} kill payments, {audit.assist_payments} verified assist payments"
            )
            print("  assist increments grouped by death", dict(audit.assisted_kills))
            for reason, count in audit.issues.items():
                index, actor = audit.examples[reason]
                print(f"  {reason} x{count}, first at event {index}, actor {actor}")
            failed |= bool(audit.issues)
    if failed:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
