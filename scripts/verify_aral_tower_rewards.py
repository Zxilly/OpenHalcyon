"""Audit the ordered ARAL tower rewards and guard links seen by one receiver."""

from collections import deque
from dataclasses import dataclass, field
import math
import struct

from hero_event_report import OP_CRYSTAL_SHATTERED
import verify_wire_contract as wire


ACTOR = struct.Struct(">I")
HERO = struct.Struct(">I4xII")
ENTITY = struct.Struct(">I4xI")
TIMER = struct.Struct(">If")
F32 = struct.Struct(">f")
GUARD = struct.Struct(">IIHIHH")
OVERRIDE = struct.Struct(">III2x")
DECREMENT = struct.Struct(">III2x")
OP_OVERRIDE = 0x041A
OP_DECREMENT = 0x0447
TEAM_OFFSET = 121
FIRST_STRUCTURE = 2000
SIDE_SLOTS = 8
RINGO = 243
DOUBLE_DOWN = 379
PROTECTION = 205
REVEALED = 61
PERMANENT = 0xBC00
GOLD = {
    300: bytes.fromhex("43960000060001000000"),
    301: bytes.fromhex("42c80000060001000000"),
}
# Original declarations 2003..2007 and 2011..2015. The 46-byte gameplay
# previews end before the team byte. Cross-check it on full VGRs.
GUARDED = {7: (6,), 6: (5,), 5: (3, 4), 4: (1,), 3: (1,)}
GUARD_INSTANCES = {1: 2021, 3: 2027, 4: 2033, 5: 2039, 6: 2045}
SIDE_INSTANCE_OFFSET = 35


def timer(body):
    if len(body) != 14:
        raise ValueError("invalid ARAL 0433 width")
    actor, seconds = TIMER.unpack_from(body)
    if any(body[TIMER.size:]) or not math.isfinite(seconds) or seconds <= 0:
        raise ValueError("invalid ARAL 0433")
    return actor, seconds


@dataclass
class TowerRewards:
    heroes: dict = field(default_factory=dict)
    towers: dict = field(default_factory=dict)
    guards: dict = field(default_factory=dict)
    fallen: set = field(default_factory=set)
    dead: dict = field(default_factory=dict)
    due_respawns: set = field(default_factory=set)
    expected: deque = field(default_factory=deque)
    tower: int = 0
    when: float | None = None
    finisher: int | None = None
    shattered: bool = False

    def fall(self, t, actor, killer):
        if actor in self.fallen:
            raise ValueError(f"duplicate ARAL tower death {actor}")
        self.fallen.add(actor)
        side, slot = divmod(actor - FIRST_STRUCTURE, SIDE_SLOTS)
        team = side + 1
        attackers = sorted((a for a, (_, s) in self.heroes.items() if s != team), reverse=True)
        if len(self.heroes) != 6 or len(attackers) != 3:
            raise ValueError(f"incomplete roster for ARAL tower {actor}")
        self.tower, self.when = actor, t
        self.finisher = killer if self.heroes.get(killer) == (RINGO, 3 - team) else None
        self.expected.append((wire.OP_APPLY_BUFF_COMPACT, actor))
        for hero in attackers:
            self.expected.append((wire.OP_MOD_RES, ACTOR.pack(hero) + GOLD[self.towers[actor]]))
        for hero in sorted(self.dead, reverse=True):
            if self.heroes[hero][1] != team:
                continue
            # Hosted 8033dd36 at 320.65 s. Rewards can precede the respawn
            # step. The fractional timer expires on the first tick at or
            # after its deadline, so no positive 0433 remains for that hero.
            countdown = self.dead[hero]
            if t is not None and countdown is not None:
                start, seconds, _ = countdown
                first, now = wire.simulation_tick(start), wire.simulation_tick(t)
                # Match the f32 multiplication in aral::respawn_ticks before ceil.
                ticks, = F32.unpack(F32.pack(seconds * wire.REPLAY_TICK_HZ))
                if first is not None and now == first + math.ceil(ticks):
                    self.due_respawns.add(hero)
                    continue
            self.expected.append((wire.OP_RESPAWN_TIMER, hero))
        for local in GUARDED[slot]:
            target = FIRST_STRUCTURE + side * SIDE_SLOTS + local
            if target not in self.guards:
                raise ValueError(f"missing ARAL 043F/205 for {target}")
            self.expected.append((OP_DECREMENT, DECREMENT.pack(target, self.guards[target], 1)))

    def accept(self, t, op, body):
        want, value = self.expected[0]
        if self.when != t:
            raise ValueError(f"split ARAL tower rewards for {self.tower}")
        if want == wire.OP_APPLY_BUFF_COMPACT and op == wire.OP_MOD_ATTR:
            # Damage ramp and other modifiers can unwind before the reveal.
            if len(body) != 22 or ACTOR.unpack_from(body)[0] != self.tower:
                raise ValueError(f"wrong ARAL tower modifier for {self.tower}")
            return
        if want == OP_DECREMENT and op == wire.OP_APPLY_BUFF_COMPACT and self.finisher:
            # ARAL 02 #14846..14849 and 04 #80406..80409.
            actor = self.finisher
            self.finisher = None
            for key in (10, 9, 8):
                self.expected.appendleft((OP_OVERRIDE, OVERRIDE.pack(actor, key, 3)))
            want, value = op, actor
        else:
            self.expected.popleft()
        if op != want:
            raise ValueError(f"ARAL tower {self.tower} expected {want:04X}, got {op:04X}")
        if op == wire.OP_APPLY_BUFF_COMPACT:
            target, source, duration, instance, definition = wire.BUFF_PREFIX.unpack_from(body)
            effect = ((wire.ATTACK_REVEAL_DURATION_BITS, REVEALED) if value == self.tower
                      else (PERMANENT, DOUBLE_DOWN))
            if (target != value or source != value or not instance or len(body) != 22
                    or (duration, definition) != effect or any(body[wire.BUFF_PREFIX.size:])):
                raise ValueError(f"invalid ARAL tower 043E for {value}")
        elif op == wire.OP_RESPAWN_TIMER:
            hero, remaining = timer(body)
            if hero != value or self.dead[hero] is None:
                raise ValueError(f"invalid ARAL tower 0433 defender {value}")
            start, seconds, previous = self.dead[hero]
            # VGR timestamps are binary32 seconds. Decoded previews lack ticks.
            if remaining > previous or (
                t is not None and abs((t + remaining) - (start + seconds)) > 0.00025
            ):
                raise ValueError(f"changed ARAL 0433 deadline for {hero}")
            self.dead[hero] = start, seconds, remaining
        elif body != value:
            raise ValueError(f"incorrect ARAL tower {self.tower} {op:04X}")

    def observe(self, t, op, body):
        if self.due_respawns and t != self.when:
            raise ValueError(f"missing same-tick ARAL respawn for {sorted(self.due_respawns)}")
        if self.expected:
            self.accept(t, op, body)
            return
        if self.shattered:
            return
        if op == OP_CRYSTAL_SHATTERED:
            self.shattered = True
        elif op == wire.OP_HERO_SPAWN:
            template, actor, team = HERO.unpack_from(body)
            if team not in (1, 2):
                raise ValueError("invalid ARAL tower reward team")
            self.heroes[actor] = template, team
        elif op == wire.OP_ENTITY_SPAWN:
            template, actor = ENTITY.unpack_from(body)
            if template in GOLD:
                side, slot = divmod(actor - FIRST_STRUCTURE, SIDE_SLOTS)
                if (side not in (0, 1) or slot not in GUARDED
                        or template != (301 if slot < 5 else 300)
                        or len(body) > TEAM_OFFSET and body[TEAM_OFFSET] != side + 1):
                    raise ValueError(f"invalid ARAL tower declaration {actor}")
                self.towers[actor] = template
        elif op == wire.OP_APPLY_BUFF_EXTENDED:
            actor, source, duration, instance, definition, stacks = GUARD.unpack_from(body)
            if definition == PROTECTION:
                side, slot = divmod(actor - FIRST_STRUCTURE, SIDE_SLOTS)
                if (side not in (0, 1) or slot not in GUARD_INSTANCES or actor != source
                        or duration != PERMANENT or stacks != (2 if slot == 1 else 1)
                        or instance != GUARD_INSTANCES[slot] + side * SIDE_INSTANCE_OFFSET
                        or len(body) != 38 or any(body[GUARD.size:]) or actor in self.guards):
                    raise ValueError(f"invalid ARAL guard declaration {actor}")
                self.guards[actor] = instance
        elif op == wire.OP_ACTOR_DEATH:
            if len(body) != 14 or any(body[8:]):
                raise ValueError("invalid ARAL 0430")
            actor, killer = struct.unpack_from(">II", body)
            if actor in self.heroes:
                self.dead[actor] = None
            elif actor in self.towers:
                self.fall(t, actor, killer)
        elif op == wire.OP_ACTOR_RESPAWN:
            actor = ACTOR.unpack_from(body)[0]
            self.due_respawns.discard(actor)
            self.dead.pop(actor, None)
        elif op == wire.OP_RESPAWN_TIMER:
            actor, seconds = timer(body)
            if actor not in self.dead or self.dead[actor] is not None:
                raise ValueError(f"unexpected ARAL 0433 for {actor}")
            self.dead[actor] = t, seconds, seconds
        elif op == OP_DECREMENT:
            raise ValueError("unexpected ARAL guard decrement")

    def finish(self):
        if self.due_respawns:
            raise ValueError(f"missing same-tick ARAL respawn for {sorted(self.due_respawns)}")
        if self.expected:
            raise ValueError(f"incomplete ARAL tower rewards for {self.tower}")


def checked(records):
    audit = TowerRewards()
    for op, size, body in records:
        audit.observe(None, op, body)
        yield op, size, body
    audit.finish()
