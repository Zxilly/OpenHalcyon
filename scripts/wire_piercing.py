"""Evidence for crystal contacts while an earlier directional shot is in flight.

The Blitz recorder has no per-contact projectile ID on 041E. A cast or a
nearby launch alone cannot explain a crystal hit at basic-attack release.
Require the full path and corroborating contacts or target geometry.

A target near the end of the tendril fan can only meet one ray, so there is no
second contact. In that case the recorded position must put the target on that
ray alone, and the ray must first reach it on the tick of the hit.
"""

from collections import Counter, defaultdict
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
# ARM64 libGameKindred.so: Ability__Malene__A2 at 0xCD6D28 builds
# independent CenterBody, LeftShard and RightShard actions (0xCD6E08,
# 0xCD6E28, 0xCD6E48), each selecting projectile 77. Factory case 77
# (0xC8BB28) appends "Damage" to that projectile's own contact list
# (+0x100, 0xC8BBF0..0xC8BC34). Only the subsequent fear is conditional
# on TalentB. No shared victim gate. abilities.json likewise specifies
# damage to every enemy in the path of *each* tendril.
TENDRILS = Flight(77, 7, 20.0, 8.5, 3, 1)
TENDRIL_ANGLE = 0.22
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
        self.off_tick_hits = defaultdict(list)
        self.markers = set()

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
        if actor not in self.profiles:
            return
        if (tick := self.tick(time)) is not None:
            self.hits[actor, target].append((tick, value, position))
        elif self.profiles[actor] == TENDRILS:
            # Dropping an off-grid payment could turn a malformed volley
            # into an apparently valid pair or triple.
            self.off_tick_hits[actor, target].append(time)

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
            return all(math.isclose(b - a, TENDRIL_ANGLE, abs_tol=1e-5)
                       for a, b in zip(offsets, offsets[1:]))
        return True

    def tendril_contacts(self, rays, start, hits):
        """Match a single victim's equal payments to distinct tendrils."""
        if not 1 <= len(hits) <= len(rays):
            return False
        ticks = [t for t, _, _ in hits]
        first = ticks[0]
        if ticks == [first, first + 1]:
            # The adjacent-tick pair witnessed in Blitz (packets 7133, 7143).
            return True
        step = TENDRILS.speed / self.hz
        if all(pos is None for _, _, pos in hits):
            # No walking position for monsters. Fold R9 recorded one central
            # contact followed by both flanks on the very next tick. Beyond
            # reach / sin(angle) even an on-axis victim misses the flanks.
            previous_reach = step * (first - start - 1) + TENDRIL_REACH
            return (ticks == [first, first + 1, first + 1]
                    and previous_reach < TENDRIL_REACH / math.sin(TENDRIL_ANGLE))

        def touches(ray, position, length):
            offset = (position[0] - ray.origin[0], position[1] - ray.origin[1])
            along = offset[0] * ray.direction[0] + offset[1] * ray.direction[1]
            along = min(max(along, 0.0), length)
            closest = tuple(p + d * along for p, d in zip(ray.origin, ray.direction))
            return math.dist(closest, position) <= TENDRIL_REACH

        # Every payment needs its own first contact. A single ray cannot
        # explain two hits, even when the victim moves between ticks.
        used = set()
        positions = {t: pos for t, _, pos in hits}
        if any(positions[t] != pos for t, _, pos in hits):
            return False
        for tick, count in Counter(ticks).items():
            position = positions[tick]
            if position is None:
                return False
            front = step * (tick - start)
            crossed = [r for r in rays if touches(r, position, TENDRILS.distance)]
            if len(hits) == 1 and len(crossed) != 1:
                return False
            arrivals = {r.pid for r in crossed if touches(r, position, front)
                        and (tick == start + 1 or not touches(r, position, front - step))}
            if len(arrivals) != count or arrivals & used:
                return False
            used.update(arrivals)
        return True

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
            # Count the whole volley before filtering by f32 operand. A fourth
            # payment with a different amount must not hide in another bucket.
            hits = self.hits[actor, target]
            if profile == TENDRILS:
                volley = [hit for hit in hits if start <= hit[0] <= end]
                return (math.isfinite(value) and value < 0
                        and not any(start < ts * self.hz < end
                                    for ts in self.off_tick_hits[actor, target])
                        and any(t == tick for t, _, _ in volley)
                        and all(start < t < end and v == value for t, v, _ in volley)
                        and self.tendril_contacts(rays, start, volley))
            contacts = [t for t, v, _ in hits if start < t < end and v == value]
            if profile == VOX_SHOCKWAVE:
                initial = self.vox_initial.get((actor, start - 20))
                if (contacts == [tick]
                        and (actor, target, tick, SILENCED) in self.markers
                        and initial and self.complete(profile, initial, start - 20 + length)
                        and initial[0].origin == rays[0].origin
                        and initial[0].direction == rays[0].direction):
                    return True
                continue
            if len(contacts) != 2 or tick not in contacts:
                continue
            first, second = contacts
            return (first < start + length < second
                    and (actor, target, first, STUNNED) in self.markers
                    and (actor, target, second, SPELL_MARK) in self.markers)
        return False
