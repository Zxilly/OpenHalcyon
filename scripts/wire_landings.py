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
* Kestrel: Glimmershot ends at the primary victim's centre. Match the
  weapon/crystal pair to the first sweep through its collision disc.
"""

from collections import defaultdict
from functools import cache
import json
import math
from pathlib import Path
import struct
from typing import NamedTuple

from wire_piercing import TENDRILS, TENDRIL_REACH


def moving_tendril(evidence, actor, target, time, value, previous):
    """One ray meets a walking victim who was outside the previous sweep.

    ARM64 Ability__Malene__A2 (0xCD6D28) builds three independent shots
    of definition 77. Each has its own damage action (0xC8BBF0). Require
    the entire fan, all three ends and exactly one possible contact.
    """
    tick = evidence.tick(time)
    if (tick is None or previous is None or evidence.profiles.get(actor) != TENDRILS
            or not -math.inf < value < 0):
        return False
    step = TENDRILS.speed / evidence.hz
    duration = math.ceil(TENDRILS.distance / step)
    for start in range(tick - duration + 1, tick - 1):
        rays = evidence.flights.get((actor, start))
        end = start + duration
        if not rays or not evidence.complete(TENDRILS, rays, end):
            continue
        hits = [h for h in evidence.hits[actor, target] if start <= h[0] <= end]
        if (len(hits) != 1 or hits[0][:2] != (tick, value) or hits[0][2] is None
                or any(start < t * evidence.hz < end for t in evidence.off_tick_hits[actor, target])):
            return False
        current = hits[0][2]
        # Ordinary walking only. A position correction or a forced move
        # cannot establish a one-step crossing.
        if not 0 < math.dist(previous, current) <= 7.5 / evidence.hz:
            return False

        def touches(ray, point, length):
            offset = tuple(p - o for p, o in zip(point, ray.origin))
            along = sum(d * v for d, v in zip(ray.direction, offset))
            front = min(length, max(0., along))
            return math.dist(offset, [front * d for d in ray.direction]) <= TENDRIL_REACH

        front = step * (tick - start)
        crossed = [r for r in rays if touches(r, current, TENDRILS.distance)]
        # The old front is inside the victim now, but was outside it on
        # the previous tick. Reject a victim behind the current segment.
        if len(crossed) != 1 or any(touches(r, previous, front - step) for r in rays):
            return False
        ray = crossed[0]
        tip = tuple(o + d * (front - step) for o, d in zip(ray.origin, ray.direction))
        return math.dist(current, tip) <= TENDRIL_REACH
    return False


SAMUEL = 276
SAMUEL_BASIC, SAMUEL_BOLT = 95, 98
SAMUEL_MUZZLE = 0x3E3270A0
SAMUEL_SPEED = 30.
MAGNUS = 418
ISHTAR = 922
KARAS = 926
KESTREL = 267
KESTREL_BASIC = 50
GLIMMERSHOT = 52
GLIMMER_MUZZLE = 0x3E3270A0
GLIMMER_SELECTOR = 0
GLIMMER_SPEED = 30.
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
WEAPON = 0
CRYSTAL = 1
LAUNCH = struct.Struct(">II8fHBB")
END = struct.Struct(">I3fB")


@cache
def hero_radii():
    catalog = Path(__file__).resolve().parents[1] / "crates/data/assets/extra/units_full.json"
    if not catalog.is_file():
        return {}
    return {unit["entity_type_id"]: unit["collision_radius"]
            for unit in json.loads(catalog.read_text(encoding="utf-8"))
            if unit["is_hero"] and unit.get("collision_radius")}


class Shot(NamedTuple):
    pid: int
    tick: int
    definition: int


class Sweep(NamedTuple):
    pid: int
    tick: int
    origin: tuple
    direction: tuple
    expected_slow: float | None = None


def ground_gust(body, tick, origin, aim, slow):
    """Fold sends an unpadded 040F with the XZ heading in both vectors."""
    if len(body) != LAUNCH.size:
        return None
    pid, muzzle, x, _, z, dx, dz, ax, az, speed, definition, owner, source = LAUNCH.unpack(body)
    length = math.dist(origin, aim)
    if (not pid or muzzle != GUST_MUZZLE or speed != 0. or definition != GUST
            or owner != source or (x, z) != origin or (dx, dz) != (ax, az)
            or not length > 0 or not math.dist((dx, dz), ((aim[0]-x)/length, (aim[1]-z)/length)) < 1e-5):
        return None
    return Sweep(pid, tick, origin, (dx, dz), slow)


def first_gust_contact(shot, tick, position, slow, hz, *, victim_template=None):
    """The current pulse reaches the victim, but the preceding one could not."""
    # units_full: Phinn (279) has a 0.95 collision radius.
    reach = 1.2 + .95 if victim_template == 279 else GUST_REACH
    pulse = hz // 10
    age = tick - shot.tick
    if age <= 0 or age % pulse or slow not in GUST_RANGES:
        return False
    step = GUST_SPEED * pulse / hz
    front = step * (age // pulse)
    if front - step >= GUST_RANGES[slow]:
        return False
    offset = tuple(p - o for p, o in zip(position, shot.origin))
    along = sum(v * d for v, d in zip(offset, shot.direction))
    closest = min(max(0., along), front, GUST_RANGES[slow])
    return (math.dist(offset, [closest * d for d in shot.direction]) <= reach
            and (age == pulse or (along > front - step and
                 math.dist(offset, [(front-step) * d for d in shot.direction]) > reach)))


def _samuel_rays(first, second, aim, slot):
    rays = []
    for body in (first, second):
        if len(body) < LAUNCH.size or body[LAUNCH.size:] not in (b"", b"\0\0"):
            return None
        pid, muzzle, x, _, z, dx, dz, ax, az, speed, definition, owner, source = LAUNCH.unpack_from(body)
        if (not pid or muzzle != SAMUEL_MUZZLE or definition != SAMUEL_BOLT
                or speed != SAMUEL_SPEED or (owner, source) != (slot, slot)
                or (dx, dz) != (ax, az) or not math.isclose(math.hypot(dx, dz), 1., abs_tol=1e-5)):
            return None
        rays.append((pid, (x, z), (dx, dz)))
    (pid, origin, direction), (other, _, heading) = rays
    distance = math.dist(origin, aim)
    if (pid == other or not 0 < distance <= 10. or math.dist(direction, heading) > 1e-5
            or math.dist(direction, [(a-o)/distance for a, o in zip(aim, origin)]) > 1e-5):
        return None
    return rays


def paired_bolts(first, second, end, aim, slot, hz):
    """Match both wands and the terminal point of the first Malice & Verdict bolt."""
    rays = _samuel_rays(first, second, aim, slot)
    if not rays:
        return False
    pid, origin, direction = rays[0]
    distance = math.dist(origin, aim)
    if len(end) < END.size or any(end[END.size:]):
        return False
    terminal, x, _, z, flag = END.unpack_from(end)
    step = SAMUEL_SPEED / hz
    expected = tuple(o + d * step for o, d in zip(origin, direction))
    return (terminal == pid and flag == 1 and math.dist(expected, (x, z)) < 1e-5
            and step < distance <= step + .85 + .7)


def second_wand_contact(first, second, terminals, aim, victim, slot, hz):
    """Check both flight endpoints, allowing the first wand to miss this victim."""
    rays = _samuel_rays(first, second, aim, slot)
    if not rays or rays[0][1] != rays[1][1] or len(terminals) != 2:
        return False
    for (pid, origin, direction), (steps, body) in zip(rays, terminals):
        if len(body) != END.size or not 1 <= steps <= math.ceil(10 * hz / SAMUEL_SPEED):
            return False
        terminal, x, y, z, flag = END.unpack(body)
        distance = min(10., SAMUEL_SPEED * steps / hz)  # +2568 range
        point = tuple(o + d * distance for o, d in zip(origin, direction))
        if (terminal != pid or y != .5 or flag != 1 or not math.dist(point, (x, z)) < 1e-5):
            return False
    # Ability__Samuel__A +2720. The second projectile reaches a stationary
    # target on its 100 ms collision pulse, not on the basic's flight clock.
    return terminals[1][0] == hz // 10 and math.dist(point, victim) <= .85 + .7


def twin_bolt_contacts(first, second, ends, aim, victim, slot, hz):
    """Both wands fired from rest and ended on the same two-step contact."""
    rays = _samuel_rays(first, second, aim, slot)
    if not rays or rays[0][1] != rays[1][1] or len(ends) != 2:
        return False
    for (pid, origin, direction), end in zip(rays, ends):
        if len(end) != END.size or not all(map(math.isfinite, (*origin, *direction, *aim, *victim))):
            return False
        terminal, x, y, z, flag = END.unpack(end)
        point = tuple(o + d * SAMUEL_SPEED * 2 / hz for o, d in zip(origin, direction))
        if (terminal != pid or y != .5 or flag != 1 or not math.dist(point, (x, z)) < 1e-5
                or not math.dist(point, victim) <= .85 + .7):
            return False
    return True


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
        self.ground_gusts = defaultdict(list)
        self.ends = defaultdict(list)
        self.basics = defaultdict(list)
        self.riders = set()
        self.positions = {}
        self.blade_steps = {}
        self.binding_casts = {}
        self.binding_hits = {}
        self.glimmer_pairs = {}
        self.previous = None
        self.previous_school = None

    def cast(self, actor, time, selector):
        template = self.templates.get(actor)
        if ((template == ISHTAR and selector == BLADE_SELECTOR)
                or (template == KESTREL and selector == GLIMMER_SELECTOR)):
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

    def gust_cast(self, actor, time, selector, origin, aim, *, expected_slow=None):
        tick = self.tick(time)
        if self.templates.get(actor) == KARAS and selector == GUST_SELECTOR and tick is not None:
            self.gust_casts[actor, tick] = origin, aim, expected_slow

    def sweep(self, actor, time, body):
        template = self.templates.get(actor)
        if template not in (ISHTAR, KARAS, MAGNUS, KESTREL) or len(body) < LAUNCH.size:
            return
        pid, muzzle, x, y, z, dx, dz, aim_x, aim_z, speed, definition, owner, source = (
            LAUNCH.unpack_from(body))
        tick = self.tick(time)
        if template == KESTREL:
            if (tick is not None and (actor, tick) in self.casts and pid and owner == source
                    and definition == GLIMMERSHOT and muzzle == GLIMMER_MUZZLE and speed == 0.
                    and (dx, dz) == (aim_x, aim_z) and math.isclose(math.hypot(dx, dz), 1., abs_tol=1e-5)
                    and body[LAUNCH.size:] in (b"", b"\0\0")):
                self.sweeps[actor].append(Sweep(pid, tick, (x, z), (dx, dz)))
            return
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
            if cast[2] is not None:
                ground = ground_gust(body, tick, cast[0], (ax, az), cast[2])
                if ground:
                    self.ground_gusts[actor].append(ground)
            if (length > 0 and math.dist((aim_x, aim_z), ((ax-x)/length, (az-z)/length)) < 1e-5
                    and math.isclose(math.hypot(dx, dz), 1., abs_tol=1e-5)
                    and math.isclose(dx, (ax-x)/math.hypot(length, ay-y), abs_tol=1e-5)
                    and dz * aim_z >= 0):
                self.sweeps[actor].append(Sweep(pid, tick, (x, z), (aim_x, aim_z), cast[2]))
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
            if self.templates.get(actor) == KESTREL:
                pair = (self.previous == (*contact, BASIC_WORD) and self.previous_school == WEAPON
                        and contact not in self.glimmer_pairs and tick is not None)
                arrows = [s for s in self.sweeps[actor] if pair and s.tick + 1 == tick]
                self.glimmer_pairs[contact] = (
                    (arrows[0], position) if len(arrows) == 1 and arrows[0].pid not in self.ends
                    else None)
            self.positions[target, tick] = position
            if self.templates.get(actor) == KARAS:
                # A second impact cannot borrow the first impact's slow.
                self.gust_contacts[contact] = (
                    (position, gust_slow) if contact not in self.gust_contacts else None)
        self.previous = (*contact, word)
        self.previous_school = school

    def confirms(self, actor, target, time, definition, school):
        """Whether an earlier shot explains the hit. `definition` is the new basic."""
        tick = self.tick(time)
        if tick is None or school != CRYSTAL:
            return False
        template = self.templates.get(actor)
        if template == KESTREL and definition == KESTREL_BASIC:
            return self.glimmer(actor, target, tick)
        if template == MAGNUS:
            return self.shard(actor, target, tick) or (
                definition == MAGNUS_BASIC and self.binding(actor, target, tick))
        if template == SAMUEL:
            return self.rides_basic(actor, target, tick, definition)
        if template == KARAS and definition in KARAS_BASICS:
            return self.gust(actor, target, tick)
        return template == ISHTAR and self.blade(actor, target, tick)

    def glimmer(self, actor, target, tick):
        # KestrelGlimmerArrow stops at the centre, not at the near edge.
        # The primary weapon and crystal hits can each trigger lifesteal.
        pair = self.glimmer_pairs.get((actor, target, tick))
        radius = hero_radii().get(self.templates.get(target))
        if not pair or not radius or self.basics[actor, target].count(tick) != 1:
            return False
        shot, position = pair
        launches = [s for s in self.shots[actor, target]
                    if s.tick == tick and s.definition == KESTREL_BASIC]
        if len(launches) != 1 or not launches[0].pid:
            return False
        step = GLIMMER_SPEED / self.hz
        if not position or shot.pid == launches[0].pid or self.ends.get(shot.pid) != [(tick, position, 1)]:
            return False
        x, z = (p - o for p, o in zip(position, shot.origin))
        dx, dz = shot.direction
        along = x * dx + z * dz
        front = min(step, along)
        return (along > 0 and math.hypot(x, z) > radius
                and math.hypot(x - front * dx, z - front * dz) <= radius)

    def gust(self, actor, target, tick):
        contact = self.gust_contacts.get((actor, target, tick))
        if not contact or contact[0] is None or contact[1] not in GUST_RANGES:
            return False
        position, slow = contact
        for shot in self.sweeps[actor]:
            if shot.expected_slow is not None and slow != shot.expected_slow:
                continue
            if shot.pid not in self.ends and first_gust_contact(shot, tick, position, slow, self.hz):
                return True
        return False

    def kraken_gust(self, actor, tick, contact):
        """A captured Kraken has no hero slow. Require its own corrected centre
        inside the fourth sweep, beyond the preceding pulse's reach."""
        pulse = self.hz // 10
        shots = [s for s in self.ground_gusts[actor] if 0 <= tick - s.tick <= 5 * pulse]
        if len(shots) != 1:
            return False
        shot = shots[0]
        if shot.expected_slow != 2.5 or shot.pid in self.ends or tick - shot.tick != 4 * pulse:
            return False
        offset = tuple(p - o for p, o in zip(contact, shot.origin))
        along = sum(v*d for v, d in zip(offset, shot.direction))
        step = GUST_SPEED * pulse / self.hz
        return (3 * step < along <= 4 * step
                and math.dist(offset, [along*d for d in shot.direction]) <= 1.2
                and math.dist(offset, [3*step*d for d in shot.direction]) > 1.2)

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
