"""Evidence that a crystal hit belongs to an earlier shot, not the basic it shares a tick with.

A `041E` carries no projectile ID. Elapsed time alone cannot separate a bonus paid
out at launch from an earlier shot landing on that tick, so each rule names the
exact shot and its landing. Everything else stays with the caller's check.

* Magnus: a homing shard of A detonated by ID, or B crossing the target
  on its outbound leg and applying Arcane Mark before returning.
* Samuel: the perk rides a basic that is still in flight. Homing basics have no
  `0410`. Their landing is the `0005` hit immediately before the bonus.
* Ishtar: a Living Blade sweep ordered by A. The blade must first touch the
  recorded target position on the tick of the hit, before the sweep ends.
* Karas: Gust has no detonation. Its first swept contact must carry the
  victim's slow and reciprocal spell reveals.
"""

from collections import defaultdict
import math
import struct
from typing import NamedTuple

SAMUEL = 276
MAGNUS = 418
ISHTAR = 922
KARAS = 926
GUST = 226
GUST_MUZZLE = 0xB3858017
GUST_SELECTOR = 0
GUST_SPEED = 22.0
GUST_REACH = 1.2 + 0.7  # Blade radius plus ordinary hero collision radius.
GUST_RANGES = {1.5: 7., 1.75: 7.5, 2.: 8., 2.25: 8.5, 2.5: 10.}
KARAS_BASICS = (222, 223)
MAGNUS_SHARD = 139
MAGNUS_BASIC = 135
BINDING = 140
BINDING_MUZZLE = 0x84E975E6
BINDING_SELECTOR = 1
BINDING_SPEED = 16.
BINDING_RANGE = 10.
BINDING_REACH = 1.4 + .55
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
        self.gust_casts = {}
        self.gust_contacts = {}
        self.ends = defaultdict(list)
        self.basics = defaultdict(list)
        self.riders = set()
        self.positions = {}
        self.blade_steps = {}
        self.binding_casts = {}
        self.binding_hits = {}
        self.previous = None

    def cast(self, actor, time, selector):
        if self.templates.get(actor) == ISHTAR and selector == BLADE_SELECTOR:
            self.casts.add((actor, self.tick(time)))

    def binding_cast(self, actor, time, selector, aim):
        tick = self.tick(time)
        if self.templates.get(actor) == MAGNUS and selector == BINDING_SELECTOR and tick is not None:
            self.binding_casts[actor, tick] = aim

    def binding_mark(self, actor, target, time, previous):
        key = actor, target, self.tick(time)
        self.binding_hits[key] = previous if key not in self.binding_hits else None

    def home(self, pid, actor, target, time, definition):
        if (tick := self.tick(time)) is not None:
            self.shots[actor, target].append(Shot(pid, tick, definition))

    def gust_cast(self, actor, time, selector, origin, aim):
        tick = self.tick(time)
        if self.templates.get(actor) == KARAS and selector == GUST_SELECTOR and tick is not None:
            self.gust_casts[actor, tick] = origin, aim

    def sweep(self, actor, time, body):
        template = self.templates.get(actor)
        if template not in (ISHTAR, KARAS, MAGNUS) or len(body) < LAUNCH.size:
            return
        pid, muzzle, x, y, z, dx, dz, aim_x, aim_z, speed, definition, owner, source = (
            LAUNCH.unpack_from(body))
        tick = self.tick(time)
        if template == MAGNUS:
            if (tick is None or not pid or owner != source or definition != BINDING
                    or muzzle != BINDING_MUZZLE or speed != BINDING_SPEED
                    or (dx, dz) != (aim_x, aim_z) or any(body[LAUNCH.size:])):
                return
            aim = self.binding_casts.get((actor, tick - self.hz // 4))
            if aim and (length := math.dist((x, z), aim)) > 0:
                unit = ((aim[0] - x) / length, (aim[1] - z) / length)
                if math.dist((dx, dz), unit) < 1e-5:
                    self.sweeps[actor].append(Sweep(pid, tick, (x, z), (dx, dz)))
            return
        if template == KARAS:
            # ARAL 04 #5470..5521. The first vector is the elevated facing,
            # the second the ground trajectory. Speed comes from A_BladeSpeed.
            if (tick is None or not pid or owner != source or speed != 0.
                    or definition != GUST or muzzle != GUST_MUZZLE
                    or body[LAUNCH.size:] not in (b"", b"\0\0")):
                return
            cast = self.gust_casts.get((actor, tick - 3 * (self.hz // 10)))
            if not cast or cast[0] != (x, z):
                return
            ax, ay, az = cast[1]
            length = math.hypot(ax-x, az-z)
            if (length > 0 and math.dist((aim_x, aim_z), ((ax-x)/length, (az-z)/length)) < 1e-5
                    and math.isclose(math.hypot(dx, dz), 1., abs_tol=1e-5)
                    and math.isclose(dx, (ax-x)/math.hypot(length, ay-y), abs_tol=1e-5)
                    and dz * aim_z >= 0):
                self.sweeps[actor].append(Sweep(pid, tick, (x, z), (aim_x, aim_z)))
            return
        if (tick is not None and (actor, tick) in self.casts and owner == source
                and definition == LIVING_BLADE and speed == BLADE_SPEED
                and (dx, dz) == (aim_x, aim_z)
                and math.isclose(math.hypot(dx, dz), 1.0, abs_tol=1e-5)):
            self.sweeps[actor].append(Sweep(pid, tick, (x, z), (dx, dz)))

    def detonate(self, pid, time, body):
        _, x, _, z, flag = END.unpack_from(body)
        self.ends[pid].append((self.tick(time), (x, z), flag))

    def hit(self, actor, target, time, word, school, position=None, gust_slow=None):
        """Record damage in stream order. Heals must not be passed in."""
        tick = self.tick(time)
        contact = (actor, target, tick)
        if word == BASIC_WORD:
            self.basics[actor, target].append(tick)
        elif word == CRYSTAL_WORD and school == CRYSTAL:
            if self.previous == (*contact, BASIC_WORD):
                self.riders.add(contact)
            self.positions[target, tick] = position
            if self.templates.get(actor) == KARAS:
                # A second impact cannot borrow the first impact's slow.
                self.gust_contacts[contact] = (
                    (position, gust_slow) if contact not in self.gust_contacts else None)
        self.previous = (*contact, word)

    def confirms(self, actor, target, time, definition, school):
        """Whether an earlier shot explains the hit. `definition` is the new basic."""
        tick = self.tick(time)
        if tick is None or school != CRYSTAL:
            return False
        template = self.templates.get(actor)
        if template == MAGNUS:
            return self.shard(actor, target, tick) or (
                definition == MAGNUS_BASIC and self.binding(actor, target, tick))
        if template == SAMUEL:
            return self.rides_basic(actor, target, tick, definition)
        if template == KARAS and definition in KARAS_BASICS:
            return self.gust(actor, target, tick)
        return template == ISHTAR and self.blade(actor, target, tick)

    def gust(self, actor, target, tick):
        contact = self.gust_contacts.get((actor, target, tick))
        if not contact or contact[0] is None or contact[1] not in GUST_RANGES:
            return False
        position, slow = contact
        pulse = self.hz // 10
        step = GUST_SPEED * pulse / self.hz
        for shot in self.sweeps[actor]:
            age = tick - shot.tick
            if age <= 0 or age % pulse or shot.pid in self.ends:
                continue
            front = step * (age // pulse)
            if front - step >= GUST_RANGES[slow]:
                continue
            offset = tuple(p - o for p, o in zip(position, shot.origin))
            along = sum(v * d for v, d in zip(offset, shot.direction))
            closest = min(max(0., along), front, GUST_RANGES[slow])
            if (math.dist(offset, [closest * d for d in shot.direction]) <= GUST_REACH
                    and (age == pulse or (along > front - step and
                         math.dist(offset, [(front-step) * d for d in shot.direction]) > GUST_REACH))):
                return True
        return False

    def shard(self, actor, target, tick):
        return any(
            shot.definition == MAGNUS_SHARD and shot.tick < tick
            and [end[0] for end in self.ends.get(shot.pid, ())] == [tick]
            for shot in self.shots[actor, target]
        )

    def binding(self, actor, target, tick):
        previous = self.binding_hits.get((actor, target, tick))
        position = self.positions.get((target, tick))
        if previous is None or position is None:
            return False
        step = BINDING_SPEED / self.hz
        leg = math.ceil(BINDING_RANGE / step)
        for shot in self.sweeps[actor]:
            age = tick - shot.tick
            if not 0 < age <= leg:
                continue
            # Require a single return to the launch point on this projectile ID.
            if self.ends.get(shot.pid) != [(shot.tick + 2 * leg, shot.origin, 1)]:
                continue

            def touches(steps, point):
                offset = [p - o for p, o in zip(point, shot.origin)]
                along = sum(v * d for v, d in zip(offset, shot.direction))
                front = min(max(0., along), steps * step, BINDING_RANGE)
                return math.dist(offset, [d * front for d in shot.direction]) <= BINDING_REACH

            if touches(age, position) and not touches(age - 1, previous):
                return True
        return False

    def rides_basic(self, actor, target, tick, definition):
        earlier = [s.tick for s in self.shots[actor, target]
                   if s.definition == definition and s.tick < tick]
        if not earlier or (actor, target, tick) not in self.riders:
            return False
        landed = [t for t in self.basics[actor, target] if max(earlier) < t <= tick]
        return landed == [tick]

    def blade(self, actor, target, tick):
        contact = self.positions.get((target, tick))
        if contact is None:
            return False
        # A moving victim can enter a blade's swept area between two
        # ticks. Test each front against the victim at that step.
        previous, position = self.blade_steps.get((actor, target, tick), (contact, contact))
        step = BLADE_SPEED / self.hz
        for sweep in self.sweeps[actor]:
            ends = self.ends.get(sweep.pid, ())
            if len(ends) != 1 or ends[0][0] is None or ends[0][2] != 1:
                continue
            end, point, _ = ends[0]
            if not sweep.tick < tick <= end:
                continue

            def touches(length, position):
                length = min(length, math.dist(sweep.origin, point))
                along = sum((p - o) * d for p, o, d in zip(position, sweep.origin, sweep.direction))
                along = min(max(along, 0.0), length)
                closest = [o + d * along for o, d in zip(sweep.origin, sweep.direction)]
                return math.dist(closest, position) <= BLADE_REACH

            front = step * (tick - sweep.tick)
            if touches(front, position) and not touches(front - step, previous):
                return True
        return False
