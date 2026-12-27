import math
from pathlib import Path
import struct
import sys
import unittest

if __package__:
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from wire_landings import BLADE_REACH, ISHTAR, LandingEvidence, moving_tendril, paired_bolts
from wire_piercing import PiercingEvidence


class MovingTendrilTests(unittest.TestCase):
    def test_only_one_complete_ray_can_enter_the_moving_victim_on_the_hit_tick(self):
        # Fold R9: one flank reaches the victim five ticks after launch.
        # Projecting today's position onto yesterday's sweep gives a false hit.
        for change in ("", "template", "selector", "speed", "pid", "flag", "end", "angle",
                       "prior", "jump", "early", "two rays", "duplicate", "value", "target", "missing"):
            with self.subTest(change=change):
                evidence = PiercingEvidence({1505: {"template": 276 if change == "template" else 281}},
                                            lambda t: t, 20)
                evidence.cast(1505, 0, 0 if change == "selector" else 1)
                for pid, angle in enumerate((0., -.22, .21 if change == "angle" else .22), 3728):
                    dx, dz = math.cos(angle), math.sin(angle)
                    shot = struct.pack(">II8fHBB", 1 if change == "pid" else pid, 0x3E3270A0,
                                       0., 0., 0., dx, dz, dx, dz, 19. if change == "speed" else 20.,
                                       77, 22, 22)
                    evidence.fire(1505, 7, shot)
                    end = struct.pack(">I3fB", pid, 8.5*dx, .5, 8.5*dz, int(change != "flag"))
                    evidence.detonate(pid, 17 if change == "end" else 16, end)
                point = (5., 1. if change == "two rays" else 1.35)
                previous = (5.25, 1.35)
                if change == "prior":
                    previous = point
                if change == "jump":
                    previous = (5.5, 1.35)
                if change == "missing":
                    previous = None
                when = 11 if change == "early" else 12
                evidence.hit(1505, 1500, when, -104., point)
                if change == "duplicate":
                    evidence.hit(1505, 1500, when, -104., point)
                self.assertEqual(moving_tendril(
                    evidence, 1505, 1501 if change == "target" else 1500, when,
                    -105. if change == "value" else -104., previous), not change)


class GlimmershotTests(unittest.TestCase):
    """ARAL 1103a103. The shot lands on Phinn as Kestrel starts a new basic."""

    def confirms(self, template=279, selector=0, muzzle=0x3E3270A0, definition=52,
                 direction=1., speed=0., source=19, hit=1, weapon=1502, school=0,
                 basic=50, pid=3460, terminal=3459, flag=1, ends=1, shots=1,
                 position=(2.375, 0.), center=(2.375, 0.), early=False, duplicate=False):
        e = LandingEvidence({1503: {"template": 267}, 1502: {"template": template}},
                            lambda t: t, 20)
        e.cast(1503, 0, selector)
        for _ in range(shots):
            e.sweep(1503, 0, struct.pack(
                ">II8fHBB", 3459, muzzle, 0., 0., 0., direction, 0., direction, 0.,
                speed, definition, 19, source))
        e.home(pid, 1503, 1502, hit, basic)
        end = struct.pack(">I3fB", terminal, center[0], .5, center[1], flag)
        if early:
            e.detonate(terminal, hit, end)
        e.hit(1503, weapon, hit, 5, school)
        e.hit(1503, 1502, hit, 10, 1, position)
        if duplicate:
            e.hit(1503, 1502, hit, 10, 1, position)
        for _ in range(ends - int(early)):
            e.detonate(terminal, hit, end)
        return e.confirms(1503, 1502, hit, basic, 1)

    def test_first_sweep_needs_one_arrow_a_separate_basic_and_exact_victim(self):
        # 1.5 units of flight reaches Phinn's 0.95 radius but not Ringo's 0.7.
        self.assertTrue(self.confirms())
        for change in [
            dict(template=243), dict(selector=1), dict(muzzle=0), dict(definition=50),
            dict(direction=-1.), dict(speed=30.), dict(source=18), dict(hit=0), dict(hit=2),
            dict(weapon=1501), dict(school=1), dict(basic=52), dict(pid=3459),
            dict(terminal=3460), dict(flag=0), dict(ends=0), dict(ends=2), dict(shots=2),
            dict(position=None), dict(center=(2.3, 0.)),
            dict(early=True), dict(duplicate=True),
            dict(position=(2.5, 0.), center=(2.5, 0.)),
            dict(position=(1.5, 1.), center=(1.5, 1.)),
        ]:
            with self.subTest(change=change):
                self.assertFalse(self.confirms(**change))


class SamuelBoltTests(unittest.TestCase):
    def test_walking_between_wands_preserves_both_headings_and_the_owner(self):
        from wire_landings import samuel_rays

        # Ability__Samuel__A +2800. The second definition 98 launch
        # has a new muzzle position but keeps the first direction.
        first = bytes.fromhex("00000a443e3270a0415f62460000000040a6b1e93f784ff33e790fea"
                              "3f784ff33e790fea41f0000000621313")
        second = bytes.fromhex("00000a4a3e3270a0413768220000000040a3fda03f784ff33e790fea"
                               "3f784ff33e790fea41f0000000621313")
        aim = struct.unpack(">ff", bytes.fromhex("416c7b1c40ad4364"))
        rays = samuel_rays(first, second, aim, 19)
        self.assertNotEqual(rays[0][1], rays[1][1])
        self.assertEqual(rays[0][2], rays[1][2])
        for offset in (7, 20, 28, 36, 41, 42, 43):
            bad = bytearray(second)
            bad[offset] ^= 1
            self.assertIsNone(samuel_rays(first, bad, aim, 19), offset)
        self.assertIsNone(samuel_rays(first, first, aim, 19))

    def test_second_wand_requires_two_flights_and_a_two_step_contact(self):
        from wire_landings import second_wand_contact

        # Samuel A +2568/+2720/+2800. The first wand may travel the
        # full ten units before the second ends at its first pulse.
        for change in ("", "range", "early", "late", "second", "origin", "direction",
                       "flag", "victim", "handle", "speed", "muzzle"):
            def shot(pid):
                return struct.pack(">II8fHBB", pid, 0x3e3270a0 + (change == "muzzle"),
                                   float(pid == 12 and change == "origin"), 0., 0.,
                                   1., 0., 1., float(change == "direction"),
                                   29. if change == "speed" else 30., 98, 19, 19)

            ends = [(6 if change == "early" else 7,
                     struct.pack(">I3fB", 11, 10.5 if change == "range" else 10., .5, 0., 1)),
                    (3 if change == "late" else 2, struct.pack(
                        ">I3fB", 11 if change == "handle" else 12,
                        3.1 if change == "second" else 3., .5, 0., int(change != "flag")))]
            victim = (3., 1.56 if change == "victim" else .7)
            self.assertEqual(second_wand_contact(shot(11), shot(12), ends, (7., 0.), victim, 19, 20),
                             not change, change)

    def test_two_step_contacts_require_both_endpoints_and_the_victim(self):
        from wire_landings import twin_bolt_contacts

        def shot(pid, origin=0.):
            return struct.pack(">II8fHBB", pid, 0x3e3270a0, origin, 0., 0., 1., 0., 1., 0., 30., 98, 19, 19)

        def end(pid, x=3.):
            return struct.pack(">I3fB", pid, x, .5, 0., 1)

        for second, ends, victim, valid in [
            (shot(12), [end(11), end(12)], (3., .5), True),
            (shot(12), [end(11), end(12)], (3., 1.56), False),
            (shot(12), [end(11), end(11)], (3., .5), False),
            (shot(12), [end(11), end(12, 3.01)], (3., .5), False),
            (shot(12), [end(11, 1.5), end(12)], (3., .5), False),
            (shot(12, .1), [end(11), end(12)], (3., .5), False),
            (shot(11), [end(11), end(11)], (3., .5), False),
        ]:
            self.assertEqual(twin_bolt_contacts(shot(11), second, ends, (7., 0.), victim, 19, 20), valid)

    def test_first_bolt_needs_both_headings_and_exact_first_step(self):
        # Samuel A fires two bolts, one second apart (ability table +2800).
        def shot(pid, direction=1., speed=30., definition=98, owner=23):
            return struct.pack(">II8fHBB", pid, 0x3e3270a0, 0., 0., 0., direction, 0.,
                               direction, 0., speed, definition, owner, 23)

        def end(pid=101, x=1.5, flag=1):
            return struct.pack(">I3fB", pid, x, .5, 0., flag)

        first = shot(101)
        for second, terminal, aim, valid in [
            (shot(102), end(), (2.5, 0.), True),
            (shot(101), end(), (2.5, 0.), False),
            (shot(102, -1.), end(), (2.5, 0.), False),
            (shot(102, speed=31.), end(), (2.5, 0.), False),
            (shot(102, definition=99), end(), (2.5, 0.), False),
            (shot(102, owner=22), end(), (2.5, 0.), False),
            (shot(102), end(102), (2.5, 0.), False),
            (shot(102), end(x=1.51), (2.5, 0.), False),
            (shot(102), end(flag=0), (2.5, 0.), False),
            (shot(102), end(), (3.1, 0.), False),
        ]:
            with self.subTest(second=second, terminal=terminal, aim=aim):
                self.assertEqual(paired_bolts(first, second, terminal, aim, 23, 20), valid)


class GustTests(unittest.TestCase):
    def test_phinn_collision_radius_changes_both_the_current_and_previous_contact(self):
        from wire_landings import first_gust_contact, ground_gust

        # units_full 279 radius .95, 8454884c #5521 blade 226.
        body = struct.pack(">II8fHBB", 23, 0xb3858017, 0., 0., 0., 1., 0., 1., 0., 0., 226, 18, 18)
        shot = ground_gust(body, 0, (0., 0.), (10., 0.), 2.5)
        for victim, tick, x, expected in [(279, 6, 8.65, True), (279, 6, 8.76, False),
                                          (279, 8, 8.65, False), (412, 6, 8.65, False)]:
            self.assertEqual(first_gust_contact(shot, tick, (x, 0.), 2.5, 20, victim_template=victim),
                             expected)

    def test_fold_uses_the_ground_heading_and_only_the_first_reachable_pulse(self):
        from wire_landings import first_gust_contact, ground_gust

        # Fold R7 +569, 1061.00. Both vectors use XZ even on a slope.
        # Compare 8454884c #5521 (second vector), A_BladeSpeed +1808.
        body = bytes.fromhex("000019cab3858017c28c2ce93be7a8f83ef40a6d"
                             "bf7fe24e3cf69313bf7fe24e3cf693130000000000e21212")
        origin = struct.unpack(">ff", bytes.fromhex("c28c2ce93ef40a6d"))
        aim = struct.unpack(">ff", bytes.fromhex("c296487f3f20fafe"))
        shot = ground_gust(body, 0, origin, aim, 2.5)
        self.assertIsNotNone(shot)
        self.assertTrue(first_gust_contact(shot, 4, aim, 2.5, 20))
        for tick in (0, 2, 3, 5, 6):
            self.assertFalse(first_gust_contact(shot, tick, aim, 2.5, 20))
        for offset in (4, 8, 16, 20, 24, 28, 32, 36, 41, 43):
            changed = bytearray(body)
            changed[offset] ^= 1
            self.assertIsNone(ground_gust(changed, 0, origin, aim, 2.5), offset)
        for bad in (bytes(4) + body[4:], body[:-1], body + bytes(2)):
            self.assertIsNone(ground_gust(bad, 0, origin, aim, 2.5))
        self.assertIsNone(ground_gust(body, 0, origin, origin, 2.5))

    def test_kraken_requires_a_single_ground_ray_and_the_fourth_sweep(self):
        evidence = LandingEvidence({1501: {"template": 926}}, lambda t: t, 20)
        evidence.gust_cast(1501, 0, 0, (0., 0.), (10., 0., 0.), expected_slow=2.5)
        shot = struct.pack(">II8fHBB", 50, 0xb3858017, 0., .06, 0., 1., 0., 1., 0., 0., 226, 18, 18)
        evidence.sweep(1501, 6, shot)
        self.assertTrue(evidence.kraken_gust(1501, 14, (8.2, .5)))
        for step, point in [(13, (8.2, .5)), (14, (7., 0.)), (14, (8.9, 0.)), (14, (8., 1.3))]:
            self.assertFalse(evidence.kraken_gust(1501, step, point))
        evidence.sweep(1501, 6, shot)
        self.assertFalse(evidence.kraken_gust(1501, 14, (8.2, .5)))

    def confirms(self, hero=926, selector=0, muzzle=0xB3858017, shot=226, basic=222,
                 speed=0., source=19, launch=6, hit=12, along=7.7, aside=.4,
                 slow=2.5, school=1, stop=False, duplicate=False, aim=1., expected_slow=None):
        e = LandingEvidence({1503: {"template": hero}}, lambda t: t, 20)
        e.gust_cast(1503, 0, selector, (0., 0.), (10., 0., 0.), expected_slow=expected_slow)
        e.sweep(1503, launch, struct.pack(
            ">II8fHBB", 3754, muzzle, 0., 0., 0., 1., 0., aim, 0., speed, shot, 19, source))
        e.hit(1503, 1505, hit, 10, school, (along, aside), slow)
        if duplicate:
            e.hit(1503, 1505, hit, 10, school, (along, aside))
        if stop:
            e.detonate(3754, hit, struct.pack(">I3fB", 3754, 6.6, 0., 0., 1))
        return e.confirms(1503, 1505, hit, basic, school)

    def test_gust_rank_follows_the_sweep_to_the_first_contact(self):
        # 8454884c #5552 and #5618 both carry 0x3f00.
        self.assertTrue(self.confirms(slow=1.75, expected_slow=1.75))
        for slow in (None, 1.5, 2., 2.5):
            self.assertFalse(self.confirms(slow=slow, expected_slow=1.75))

    def test_requires_first_pulse_contact_and_no_detonation(self):
        self.assertTrue(self.confirms())
        self.assertTrue(self.confirms(hit=14, along=10.46, basic=223))
        for change in [
            dict(hero=922), dict(selector=2), dict(muzzle=0), dict(shot=227), dict(basic=226),
            dict(speed=22.), dict(source=18), dict(launch=5), dict(hit=6), dict(hit=13),
            dict(along=6.), dict(along=9.), dict(aside=2.), dict(slow=None), dict(school=0),
            dict(stop=True), dict(duplicate=True), dict(aim=-1.),
            dict(hit=14, along=10.46, slow=1.5),
        ]:
            with self.subTest(change=change):
                self.assertFalse(self.confirms(**change))


class BindingTests(unittest.TestCase):
    def confirms(self, selector=1, direction=1., speed=16., launch=5, definition=140,
                 hit=10, before=5.25, current=5.4, mark=True, ends=1, end=31, pid=5600, basic=135):
        e = LandingEvidence({1502: {"template": 418}}, lambda t: t, 20)
        e.binding_cast(1502, 0, selector, (5., 0.))
        e.sweep(1502, launch, struct.pack(
            ">II8fHBB", 5600, 0x84e975e6, 0., 0., 0., direction, 0., direction, 0., speed,
            definition, 19, 19))
        e.hit(1502, 1505, hit, 10, 1, (current, 0.))
        if mark:
            e.binding_mark(1502, 1505, hit, (before, 0.))
        for _ in range(ends):
            e.detonate(pid, end, struct.pack(">I3fB", pid, 0., .5, 0., 1))
        return e.confirms(1502, 1505, hit, basic, 1)

    def test_binding_needs_outbound_first_contact_mark_and_return(self):
        self.assertTrue(self.confirms())
        for change in [dict(selector=0), dict(direction=-1.), dict(speed=15.), dict(launch=6),
                       dict(definition=139), dict(hit=9), dict(before=5.), dict(current=6.),
                       dict(mark=False), dict(ends=0), dict(ends=2), dict(end=30),
                       dict(pid=5602), dict(basic=139)]:
            with self.subTest(change=change):
                self.assertFalse(self.confirms(**change))


class LivingBladeTests(unittest.TestCase):
    """Late releases Rise, 747.75 s: a blade ordered by A lands five ticks later."""

    def confirms(self, template=ISHTAR, selector=0, speed=24.0, along=7.5,
                 aside=0.0, definition=205, hit=5, end=7, flag=1, ends=1, school=1):
        def at(tick):
            return (14955 + tick) / 20

        evidence = LandingEvidence({1505: {"template": template}}, lambda t: round(t * 20), 20)
        evidence.cast(1505, at(0), selector)
        evidence.sweep(1505, at(0), struct.pack(
            ">II8fHBB", 0x21C3, 0, 10, 0.5, 4, 1, 0, 1, 0, speed, definition, 21, 21))
        evidence.hit(1505, 1504, at(hit), 10, school, (10 + along, 4 + aside))
        for _ in range(ends):
            evidence.detonate(0x21C3, at(end), struct.pack(">I3fB", 0x21C3, 18.4, 0.5, 4, flag))
        return evidence.confirms(1505, 1504, at(hit), 95, school)

    def test_only_first_contact_confirms_the_blade(self):
        self.assertTrue(self.confirms())
        for change in [
            dict(template=276), dict(selector=1), dict(speed=20.0), dict(flag=2), dict(ends=0),
            dict(ends=2), dict(end=4), dict(hit=0), dict(school=0),
            dict(definition=206), dict(aside=BLADE_REACH + 0.01),
            dict(along=6.0),  # Already swept on an earlier tick.
            dict(along=9.0),  # Not reached yet.
        ]:
            with self.subTest(change=change):
                self.assertFalse(self.confirms(**change))

    def test_moving_target_enters_the_blade_between_two_pre_walk_samples(self):
        e = LandingEvidence({1501: {"template": ISHTAR}}, lambda t: round(t*20), 20)
        e.cast(1501, 1., 0)
        e.sweep(1501, 1., struct.pack(
            ">II8fHBB", 3138, 0, 0., 0., 0., 1., 0., 1., 0., 24., 205, 17, 17))
        e.detonate(3138, 1.35, struct.pack(">I3fB", 3138, 8., 0., 0., 1))
        e.hit(1501, 1504, 1.25, 10, 1, (6.2, 0.))
        for before, now, expected in [(6.7, 6.45, True), (6.5, 6.25, False), (8.1, 7.9, False)]:
            e.blade_steps[1501, 1504, 25] = (before, 0.), (now, 0.)
            self.assertEqual(e.confirms(1501, 1504, 1.25, 95, 1), expected)


if __name__ == "__main__":
    unittest.main()
