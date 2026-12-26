"""Evidence that a crystal hit belongs to an earlier shot, not the basic it shares a tick with.

A `041E` carries no projectile ID. Elapsed time alone cannot separate a bonus paid
out at launch from an earlier shot landing on that tick, so each rule names the
exact shot and its landing. Everything else stays with the caller's check.

* Magnus: a homing shard of A, detonated by ID on the tick of the hit.
* Samuel: the perk rides a basic that is still in flight. Homing basics have no
  `0410`. Their landing is the `0005` hit immediately before the bonus.
* Ishtar: a Living Blade sweep ordered by A. The blade must first touch the
  recorded target position on the tick of the hit, before the sweep ends.
"""

from collections import defaultdict
import math
import struct
from typing import NamedTuple

SAMUEL = 276
MAGNUS = 418
ISHTAR = 922
MAGNUS_SHARD = 139
LIVING_BLADE = 205
BLADE_SPEED = 24.0
BLADE_SELECTOR = 0
# Sweep radius + PROJECTILE_HIT_PADDING (0.55).
BLADE_REACH = 1.2 + 0.55
BASIC_WORD = 0x0005
CRYSTAL_WORD = 0x000A
CRYSTAL = 1
LAUNCH = struct.Struct(">II8fHBB")
END = struct.Struct(">I3fB")


class Shot(NamedTuple):
    pid: int
    tick: int
    definition: int


class Sweep(NamedTuple):
    pid: int
    tick: int
    origin: tuple
    direction: tuple


class LandingEvidence:
    def __init__(self, heroes, tick, hz):
        self.tick = tick
        self.hz = hz
        self.templates = {actor: meta["template"] for actor, meta in heroes.items()}
        self.shots = defaultdict(list)
        self.sweeps = defaultdict(list)
        self.casts = set()
        self.ends = defaultdict(list)
        self.basics = defaultdict(list)
        self.riders = set()
        self.positions = {}
        self.previous = None

    def cast(self, actor, time, selector):
        if self.templates.get(actor) == ISHTAR and selector == BLADE_SELECTOR:
            self.casts.add((actor, self.tick(time)))

    def home(self, pid, actor, target, time, definition):
        if (tick := self.tick(time)) is not None:
            self.shots[actor, target].append(Shot(pid, tick, definition))

    def sweep(self, actor, time, body):
        if self.templates.get(actor) != ISHTAR or len(body) < LAUNCH.size:
            return
        pid, _, x, _, z, dx, dz, aim_x, aim_z, speed, definition, owner, source = (
            LAUNCH.unpack_from(body))
        tick = self.tick(time)
        if (tick is not None and (actor, tick) in self.casts and owner == source
                and definition == LIVING_BLADE and speed == BLADE_SPEED
                and (dx, dz) == (aim_x, aim_z)
                and math.isclose(math.hypot(dx, dz), 1.0, abs_tol=1e-5)):
            self.sweeps[actor].append(Sweep(pid, tick, (x, z), (dx, dz)))

    def detonate(self, pid, time, body):
        _, x, _, z, flag = END.unpack_from(body)
        self.ends[pid].append((self.tick(time), (x, z), flag))

    def hit(self, actor, target, time, word, school, position=None):
        """Record damage in stream order. Heals must not be passed in."""
        tick = self.tick(time)
        contact = (actor, target, tick)
        if word == BASIC_WORD:
            self.basics[actor, target].append(tick)
        elif word == CRYSTAL_WORD and school == CRYSTAL:
            if self.previous == (*contact, BASIC_WORD):
                self.riders.add(contact)
            self.positions[target, tick] = position
        self.previous = (*contact, word)

    def confirms(self, actor, target, time, definition, school):
        """Whether an earlier shot explains the hit. `definition` is the new basic."""
        tick = self.tick(time)
        if tick is None or school != CRYSTAL:
            return False
        template = self.templates.get(actor)
        if template == MAGNUS:
            return self.shard(actor, target, tick)
        if template == SAMUEL:
            return self.rides_basic(actor, target, tick, definition)
        return template == ISHTAR and self.blade(actor, target, tick)

    def shard(self, actor, target, tick):
        return any(
            shot.definition == MAGNUS_SHARD and shot.tick < tick
            and [end[0] for end in self.ends.get(shot.pid, ())] == [tick]
            for shot in self.shots[actor, target]
        )

    def rides_basic(self, actor, target, tick, definition):
        earlier = [s.tick for s in self.shots[actor, target]
                   if s.definition == definition and s.tick < tick]
        if not earlier or (actor, target, tick) not in self.riders:
            return False
        landed = [t for t in self.basics[actor, target] if max(earlier) < t <= tick]
        return landed == [tick]

    def blade(self, actor, target, tick):
        position = self.positions.get((target, tick))
        if position is None:
            return False
        step = BLADE_SPEED / self.hz
        for sweep in self.sweeps[actor]:
            ends = self.ends.get(sweep.pid, ())
            if len(ends) != 1 or ends[0][0] is None or ends[0][2] != 1:
                continue
            end, point, _ = ends[0]
            if not sweep.tick < tick <= end:
                continue

            def touches(length):
                length = min(length, math.dist(sweep.origin, point))
                along = sum((p - o) * d for p, o, d in zip(position, sweep.origin, sweep.direction))
                along = min(max(along, 0.0), length)
                closest = [o + d * along for o, d in zip(sweep.origin, sweep.direction)]
                return math.dist(closest, position) <= BLADE_REACH

            front = step * (tick - sweep.tick)
            if touches(front) and not touches(front - step):
                return True
        return False
