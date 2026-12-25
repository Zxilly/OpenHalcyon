"""Evidence for crystal contacts while an earlier directional shot is in flight.

The Blitz recorder has no per-contact projectile ID on 041E. A cast or a
nearby launch alone cannot explain a crystal hit at basic-attack release.
Require the full path and a second, independently identified contact.

A target near the end of the tendril fan can only meet one ray, so there is no
second contact. In that case the recorded position must put the target on that
ray alone, and the ray must first reach it on the tick of the hit.
"""

from collections import defaultdict
import math
import struct
from typing import NamedTuple


class Flight(NamedTuple):
    definition: int
    delay_ticks: int
    speed: float
    distance: float
    rays: int
    legs: int
    selector: int = 1
    wire_speed: float = -1.0


VOX = 258
MALENE = 281
MAGNUS = 418
VOX_INITIAL_WAVE = 120
VOX_SHOCKWAVE = Flight(121, 22, 30.0, 12.0, 1, 1, selector=2, wire_speed=0.0)
TENDRILS = Flight(77, 7, 20.0, 8.5, 3, 1)
BINDING = Flight(140, 5, 16.0, 10.0, 1, 2)
PROFILES = {VOX: VOX_SHOCKWAVE, MALENE: TENDRILS, MAGNUS: BINDING}
# Contact distance on the ground: tendril radius + PROJECTILE_HIT_PADDING (0.55).
TENDRIL_REACH = 0.65 + 0.55
SILENCED = 32
STUNNED = 22
SPELL_MARK = 1013
LAUNCH = struct.Struct(">II8fHBB")
END = struct.Struct(">I3fB")


class Ray(NamedTuple):
    pid: int
    origin: tuple
    direction: tuple


class PiercingEvidence:
    def __init__(self, heroes, tick, hz):
        self.tick = tick
        self.hz = hz
        self.profiles = {
            actor: PROFILES[meta["template"]] for actor, meta in heroes.items()
            if meta["template"] in PROFILES
        }
        self.casts = set()
        self.flights = defaultdict(list)
        self.vox_initial = defaultdict(list)
        self.ends = {}
        self.hits = defaultdict(list)
        self.markers = set()
        self.positions = {}

    def cast(self, actor, time, selector):
        profile = self.profiles.get(actor)
        if profile and selector == profile.selector:
            self.casts.add((actor, self.tick(time)))

    def fire(self, actor, time, body):
        profile = self.profiles.get(actor)
        if not profile:
            return
        pid, _, x, _, z, dx, dz, aim_x, aim_z, speed, definition, owner, source = LAUNCH.unpack_from(body)
        start = self.tick(time)
        expected_speed = profile.speed if profile.wire_speed < 0.0 else profile.wire_speed
        if (start is None or owner != source or speed != expected_speed
                or (dx, dz) != (aim_x, aim_z)
                or not math.isclose(math.hypot(dx, dz), 1.0, abs_tol=1e-5)):
            return
        if profile == VOX_SHOCKWAVE and definition == VOX_INITIAL_WAVE:
            if (actor, start - 2) in self.casts:
                self.vox_initial[actor, start].append(Ray(pid, (x, z), (dx, dz)))
                self.ends.setdefault(pid, [])
            return
        if (actor, start - profile.delay_ticks) not in self.casts or definition != profile.definition:
            return
        self.flights[actor, start].append(Ray(pid, (x, z), (dx, dz)))
        self.ends.setdefault(pid, [])

    def detonate(self, pid, time, body):
        if pid in self.ends:
            _, x, _, z, flag = END.unpack_from(body)
            self.ends[pid].append((self.tick(time), (x, z), flag))

    def hit(self, actor, target, time, value, position=None):
        if actor in self.profiles and (tick := self.tick(time)) is not None:
            self.hits[actor, target, value].append(tick)
            self.positions[target, tick] = position

    def marker(self, actor, target, time, definition):
        profile = self.profiles.get(actor)
        if profile == BINDING and definition in (STUNNED, SPELL_MARK):
            self.markers.add((actor, target, self.tick(time), definition))
        elif profile == VOX_SHOCKWAVE and definition == SILENCED:
            self.markers.add((actor, target, self.tick(time), definition))

    def complete(self, profile, rays, end):
        if len(rays) != profile.rays or len({r.pid for r in rays}) != len(rays):
            return False
        for ray in rays:
            if ray.origin != rays[0].origin or len(self.ends[ray.pid]) != 1:
                return False
            tick, point, flag = self.ends[ray.pid][0]
            # A returning shot must finish at the observed launch origin.
            # Moving casters need additional evidence to qualify.
            distance = profile.distance if profile.legs == 1 else 0.0
            expected = tuple(p + d * distance for p, d in zip(ray.origin, ray.direction))
            if tick != end or flag != 1 or not math.dist(point, expected) <= 0.001:
                return False
        if profile == TENDRILS:
            # Three distinct rays at -0.22, 0, +0.22 radians.
            angles = [math.atan2(z, x) for _, _, (x, z) in rays]
            offsets = sorted(math.remainder(a - angles[0], math.tau) for a in angles)
            return all(math.isclose(b - a, 0.22, abs_tol=1e-5) for a, b in zip(offsets, offsets[1:]))
        return True

    def lone_ray(self, profile, rays, start, tick, position):
        """Whether one ray, and no other, first reaches `position` at `tick`."""
        if position is None:
            return False

        def touches(ray, length):
            offset = (position[0] - ray.origin[0], position[1] - ray.origin[1])
            along = offset[0] * ray.direction[0] + offset[1] * ray.direction[1]
            along = min(max(along, 0.0), length)
            closest = tuple(p + d * along for p, d in zip(ray.origin, ray.direction))
            return math.dist(closest, position) <= TENDRIL_REACH

        step = profile.speed / self.hz
        front = step * (tick - start)
        crossed = [ray for ray in rays if touches(ray, profile.distance)]
        return (len(crossed) == 1 and touches(crossed[0], front)
                and not touches(crossed[0], front - step))

    def confirms(self, actor, target, time, value, hit_type):
        profile = self.profiles.get(actor)
        if not profile or hit_type != 1 or (tick := self.tick(time)) is None:
            return False
        length = math.ceil(profile.distance * self.hz / profile.speed)
        for start in range(tick - length * profile.legs + 1, tick):
            rays = self.flights.get((actor, start))
            end = start + length * profile.legs
            if not rays or not self.complete(profile, rays, end):
                continue
            # The two hits must be identical f32 operands, same source and
            # target. A coincident unrelated hit cannot substitute for one.
            contacts = [t for t in self.hits[actor, target, value] if start < t < end]
            if profile == VOX_SHOCKWAVE:
                initial = self.vox_initial.get((actor, start - 20))
                if (contacts == [tick]
                        and (actor, target, tick, SILENCED) in self.markers
                        and initial and self.complete(profile, initial, start - 20 + length)
                        and initial[0].origin == rays[0].origin
                        and initial[0].direction == rays[0].direction):
                    return True
                continue
            if profile == TENDRILS and contacts == [tick]:
                return self.lone_ray(profile, rays, start, tick, self.positions[target, tick])
            if len(contacts) != 2 or tick not in contacts:
                continue
            first, second = contacts
            if profile == TENDRILS:
                return second == first + 1
            return (first < start + length < second
                    and (actor, target, first, STUNNED) in self.markers
                    and (actor, target, second, SPELL_MARK) in self.markers)
        return False
