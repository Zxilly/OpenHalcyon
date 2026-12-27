"""Audit hero kill XP and payment-triggered levels in Solo Rise and ARAL."""

import argparse
from dataclasses import dataclass, field
import math
from pathlib import Path
import struct

from hero_event_report import (
    OP_CRYSTAL_SHATTERED,
    OP_LEVEL_UP,
    SCENE_SETTINGS,
    aral_events,
    vgr_events,
)
from verify_hero_levels import ACTOR, IDENTITY, LEVEL_INCREMENT, MAX_LEVEL
from verify_passive_income import ARAL, RISE, VARYA_TEMPLATE
from verify_wire_contract import (
    OP_ACTOR_DEATH,
    OP_ACTOR_RESPAWN,
    OP_HERO_SPAWN,
    OP_MOD_ATTR,
    OP_MOD_RES,
    RISE_SOLO_MODE,
)

F32 = struct.Struct(">f")
LEVEL_XP = struct.Struct(">294xf20xf")
DEATH_STATE = struct.Struct(">330xI")
DEATH = struct.Struct(">II")
RESOURCE = struct.Struct(">IfBBBB2s")
ENERGY, GOLD, XP, KILL_RUN = 2, 6, 8, 9
KILL_ATTRIBUTE = 41


def f32(value):
    return F32.unpack(F32.pack(value))[0]


def threshold(level, aral):
    if aral:
        return 90 if level == 4 else 130 + 10 * (level - 5)
    return 68 + 16 * (level - 1)


@dataclass
class Hero:
    template: int
    level: int
    xp: float


@dataclass
class Totals:
    groups: int = 0
    awards: int = 0
    post_shatter_groups: int = 0
    post_shatter_awards: int = 0
    fallen_awards: int = 0
    fallen_levels: int = 0
    npc_credits_without_xp: int = 0
    unmatched: int = 0
    levels: int = 0
    payments: int = 0


@dataclass
class Kill:
    killer: int
    victim_level: int
    credited: bool = False
    payouts: list = field(default_factory=list)
    npc_finish: bool = False
    post_shatter: bool = False

    @property
    def expects_xp(self):
        # ARAL 06 and 07 each have a direct hero finish after 0452.
        # The finisher still receives 041D/8, without a 041D/9 increment.
        return self.credited or self.post_shatter

    def verify(self, aral, result):
        # All 67 ARAL hero finishers receive XP, including the two already
        # waiting to respawn. A tower's credited hero can be out of range.
        recipients = [actor for actor, _, _ in self.payouts]
        if (
            aral
            and self.credited
            and not self.npc_finish
            and self.killer not in recipients
        ):
            raise ValueError(f"missing direct kill XP for actor {self.killer}")
        # A credited nonhero finish can leave the entire team outside XP
        # range. The public stream alone cannot establish their distances.
        if self.npc_finish and self.credited and not recipients:
            result.npc_credits_without_xp += 1
            return
        if (
            not self.expects_xp
            or not recipients
            or (not self.npc_finish and self.killer not in recipients)
        ):
            result.unmatched += 1
            return
        shared_seats = recipients if self.npc_finish else recipients[1:]
        if (
            (not self.npc_finish and recipients[0] != self.killer)
            or len(set(recipients)) != len(recipients)
            or shared_seats != sorted(shared_seats, reverse=True)
        ):
            raise ValueError(f"incorrect XP order for killer {self.killer}")
        count = len(recipients)
        base = f32(6 + f32(1.2) * (self.victim_level - 1))
        bonus = f32(1.1 if self.npc_finish else 1.2)
        pool = base if count == 1 else base * bonus / count
        shared = f32(pool)
        for i, (actor, level, actual) in enumerate(self.payouts):
            gap = max(-2, self.victim_level - level)
            factor = 1 + f32(f32(0.45) * gap)
            # In the captured ARAL triples the previous helper's adjusted
            # share is rounded before the next award. Rise pays independently.
            use_share = aral and (i != 0 or self.npc_finish)
            expected = f32((shared if use_share else pool) * factor)
            if actual != expected:
                raise ValueError(
                    f"kill XP for actor {actor}: {actual} expected {expected}"
                )
            if use_share:
                shared = expected
        if self.post_shatter:
            result.post_shatter_groups += 1
            result.post_shatter_awards += count
        else:
            result.groups += 1
            result.awards += count


def check(events, *, aral):
    heroes = {}
    fallen = set()
    result = Totals()
    scene = aral
    payments = ARAL if aral else RISE
    pending = due = prior = None
    npc_victim = None
    energy = False
    shattered = False
    for op, body in events:
        previous, prior = prior, (op, body)
        if op == OP_MOD_RES and len(body) != RESOURCE.size:
            raise ValueError("incorrect 041D width")
        actor = ACTOR.unpack_from(body)[0] if op in (OP_MOD_RES, OP_LEVEL_UP) else None
        index = body[8] if op == OP_MOD_RES else None
        boundary = op in (
            OP_ACTOR_DEATH,
            SCENE_SETTINGS,
            OP_HERO_SPAWN,
            OP_CRYSTAL_SHATTERED,
        )
        if pending and (boundary or (pending.payouts and index != XP)):
            pending.verify(aral, result)
            pending = None
        if due is not None:
            # Of 102 reference levels, 46 have an energy update between
            # the passive XP and 0434. It always belongs to the same actor.
            if actor == due and index == ENERGY and not energy:
                energy = True
                continue
            if (
                op != OP_LEVEL_UP
                or actor != due
                or body[ACTOR.size :] != LEVEL_INCREMENT
            ):
                raise ValueError(f"missing payment-triggered level for actor {due}")
            hero = heroes[actor]
            hero.xp = f32(hero.xp - threshold(hero.level, aral))
            hero.level += 1
            result.levels += 1
            result.fallen_levels += actor in fallen
            due = None
            continue
        if boundary:
            npc_victim = None
        if op == OP_CRYSTAL_SHATTERED and aral:
            if shattered or body != bytes(6):
                raise ValueError("invalid crystal shatter")
            shattered = True
        elif op == SCENE_SETTINGS:
            if body[:64].rstrip(b"\0") != RISE_SOLO_MODE:
                raise ValueError("expected Solo Rise scene")
            scene = True
        elif op == OP_HERO_SPAWN:
            template, actor = IDENTITY.unpack_from(body)
            template &= 0xFFFF
            if not scene or (actor in heroes and template != heroes[actor].template):
                raise ValueError("missing scene or changed hero identity")
            if aral:
                # Truncated previews lack the level and XP fields.
                heroes.setdefault(actor, Hero(template, 4, 0.0))
            else:
                level, xp = LEVEL_XP.unpack_from(body)
                if (
                    level not in range(1, MAX_LEVEL + 1)
                    or not math.isfinite(xp)
                    or xp < 0
                ):
                    raise ValueError(f"invalid XP declaration for actor {actor}")
                # A seekable declaration exposes only the binary32 projection
                # of a split payment. Keep its low bits across matching
                # checkpoints. A new or changed baseline is authoritative.
                prior_hero = heroes.get(actor)
                if (
                    template == VARYA_TEMPLATE
                    and prior_hero is not None
                    and prior_hero.level == level
                    and f32(prior_hero.xp) == xp
                ):
                    xp = prior_hero.xp
                heroes[actor] = Hero(template, int(level), xp)
                if len(body) >= DEATH_STATE.size:
                    (state,) = DEATH_STATE.unpack_from(body)
                    if state in (1, 2):
                        fallen.add(actor)
                    elif state == 0:
                        fallen.discard(actor)
        elif op == OP_ACTOR_DEATH:
            victim, killer = DEATH.unpack_from(body)
            if victim in heroes:
                fallen.add(victim)
            if victim in heroes and killer in heroes and victim != killer:
                pending = Kill(killer, heroes[victim].level, post_shatter=shattered)
            elif victim in heroes and killer not in heroes:
                npc_victim = victim
        elif op == OP_ACTOR_RESPAWN:
            # 0431 marks the end of the death animation. Only 0432 revives.
            fallen.discard(ACTOR.unpack_from(body)[0])
        elif op == OP_MOD_ATTR and npc_victim is not None:
            # A tower can land the last hit. Only the explicit kill
            # attribute identifies the hero paid for the elimination.
            actor = ACTOR.unpack_from(body)[0]
            if (
                actor in heroes
                and actor != npc_victim
                and body[4:8] == b"\xff" * 4
                and body[12] == KILL_ATTRIBUTE
            ):
                pending = Kill(actor, heroes[npc_victim].level, npc_finish=True)
                npc_victim = None
        elif op == OP_LEVEL_UP and actor in heroes:
            raise ValueError(
                f"level without eligible passive payment for actor {actor}"
            )
        elif op == OP_MOD_RES and actor in heroes:
            actor, amount, index, mode, first, second, padding = RESOURCE.unpack(body)
            hero = heroes[actor]
            pair = payments[hero.template == VARYA_TEMPLATE]
            if index == KILL_RUN and not mode:
                if shattered:
                    raise ValueError(
                        f"kill streak after crystal shatter for actor {actor}"
                    )
                if pending and actor == pending.killer:
                    pending.credited = True
            if pending and index == GOLD and body[ACTOR.size :] == pair.gold:
                pending.verify(aral, result)
                pending = None
            if index != XP:
                continue
            if (
                (mode, first, second, padding) != (0, 1, 0, bytes(2))
                or not math.isfinite(amount)
                or amount <= 0
            ):
                raise ValueError(f"invalid XP delta for actor {actor}")
            if previous == (OP_MOD_RES, ACTOR.pack(actor) + pair.gold):
                if body[ACTOR.size :] != pair.xp:
                    raise ValueError(f"invalid passive XP for actor {actor}")
                result.payments += 1
                if hero.level < MAX_LEVEL and hero.xp >= threshold(hero.level, aral):
                    due, energy = actor, False
                if hero.template == VARYA_TEMPLATE:
                    # The ten wire fractions describe a whole payment.
                    # Rounding after each fraction can put the running sum
                    # on the wrong side of a threshold (rise28 at 1027.1 s).
                    # Preserve the exact decoded deltas until a real award,
                    # level or changed checkpoint updates the balance.
                    hero.xp += amount
                    continue
                # c65272bb actor 1517 enters chunk 8 with 0x3f7ffe00:
                # round the credit now, then subtract at the required 0434.
            elif pending and pending.expects_xp:
                pending.payouts.append((actor, hero.level, amount))
                result.fallen_awards += actor in fallen
            hero.xp = f32(hero.xp + amount)
    if pending:
        pending.verify(aral, result)
    if due is not None:
        raise ValueError(f"missing payment-triggered level for actor {due}")
    if not result.payments:
        raise ValueError("no periodic XP observed")
    return result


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
                result = check(events, aral=aral)
            except (ValueError, struct.error) as error:
                parser.exit(1, f"{kind} {i} failed: {error}\n")
            print(
                f"{kind} {i}, {result.awards} XP awards in {result.groups} credited kills, "
                f"{result.post_shatter_awards} XP awards in {result.post_shatter_groups} deaths after shatter, "
                f"{result.fallen_awards} awards and {result.fallen_levels} levels during respawn, "
                f"{result.npc_credits_without_xp} credited nonhero finishes without XP, "
                f"{result.unmatched} unmatched deaths, {result.levels} levels in {result.payments} payments"
            )


if __name__ == "__main__":
    main()
