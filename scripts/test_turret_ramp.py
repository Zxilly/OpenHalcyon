from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_verify_wire_contract import frame, hero, replay_chunks
from verify_wire_contract import turret_already_at_cap, verify_replay


class TurretRampTests(unittest.TestCase):
    def test_shield_absorbs_first_two_projectiles_before_health_changes(self):
        # Alpha facing tower 2051 in the seeded Rise roster.
        shots = [(1230.75, 12591), (1231.75, 12592), (1234.35, 12593)]
        shield = [(1230.0, 740.0), (1234.0, 290.75), (1234.15, 152.64)]
        self.assertTrue(turret_already_at_cap(1234.55, shots, [1229.55], shield))
        for launches, resets, values in [
            (shots[1:], [], shield),
            ([shots[0], shots[0], shots[2]], [], shield),
            (shots, [1232.0], shield),
            (shots, [], []),
            (shots, [], shield[:1]),
            (shots, [], [(1230.0, 740.0), (1235.0, 290.75)]),
            ([(1228.0, 12591), *shots[1:]], [], shield),
        ]:
            self.assertFalse(turret_already_at_cap(1234.55, launches, resets, values))


class RiseTurretRampTests(unittest.TestCase):
    @staticmethod
    def hit(t, damage, target=1500):
        return frame(t, 0x041E, struct.pack(">IIfHB7x", target, 2102, -damage, 0, 3))

    @staticmethod
    def amp(t, instance=11):
        return frame(t, 0x043E, struct.pack(">IIeIH6x", 2102, 2102, 4., instance, 193))

    def audit(self, rows, passes, template=339):
        tower = bytearray(122)
        struct.pack_into(">III", tower, 0, template, 0, 2102)
        tower[116] = 32
        data = frame(0, 0x03F2, tower) + frame(0, 0x03F3, hero(925, 1500, 1, 14))
        data += frame(0, 0x03F3, hero(397, 1506, 1, 17))
        report = replay_chunks(data + rows)
        self.assertEqual(report["checks"]["turret_damage_ramps_on_heroes"]["pass"], passes)
        return report["metrics"]["combat"]["turret_fresh_bursts"]

    def test_rise_keeps_the_opener_across_minion_shots_and_hits(self):
        shot = frame(2, 0x0415, struct.pack(">IIB5x", 2102, 8088, 0))
        hit = self.hit(2.5, 693, 8088)
        # Round 9 Inara. The next hit is 3.25s after the first and already at 1.625x.
        second = self.hit(4.25, 129.04)
        capped = self.hit(5.25, 178.68) + self.hit(6.55, 178.68)
        for interruption in [shot, hit, shot + hit]:
            rows = self.hit(1, 79.41) + self.amp(1) + interruption
            rows += second + self.amp(4.25, 12) + capped
            (burst,) = self.audit(rows, True, template=340)
            self.assertEqual((burst["hits"], burst["ratio"]), (4, 2.25))
            for template in (300, 369, 339):
                legacy = self.hit(1, 79.41) + interruption + second + capped
                self.audit(legacy, False, template=template)

    def test_expiry_and_removal_restore_strict_fresh_burst_checks(self):
        opening = self.hit(1, 80) + self.amp(1)
        for gap in (4., 4.25, 5.25):
            tail = b"".join(self.hit(1 + gap + i, d) for i, d in enumerate([100, 130, 139]))
            (burst,) = self.audit(opening + tail, False)
            self.assertEqual(burst["ratio"], 1.39)
        for expired in (
            frame(2, 0x0445, struct.pack(">II6x", 2102, 11)),
            frame(2, 0x0446, struct.pack(">II6x", 2102, 11)),
            frame(2, 0x041C, struct.pack(">IIfBBB7x", 2102, 0xFFFFFFFF, -0.625, 13, 1, 0)),
        ):
            tail = self.hit(3, 100) + self.hit(4, 130)
            self.audit(opening + expired + tail + self.hit(5, 139), False)
            self.audit(opening + expired + tail + self.hit(5, 140), True)

    def test_checkpoint_uses_remaining_duration_without_rearming_four_seconds(self):
        rows = self.hit(1, 80) + self.amp(1)
        rows += frame(4, 0x043F, struct.pack(">IIeIHH16x", 2102, 2102, 1., 11, 193, 1))
        rows += self.hit(5.25, 100) + self.hit(6.25, 130) + self.hit(7.25, 139)
        (burst,) = self.audit(rows, False)
        self.assertEqual(burst["t0"], 5.25)

    def test_changing_heroes_does_not_make_an_active_ramp_fresh(self):
        first = self.hit(1, 80, 1506) + self.amp(1)
        minion = self.hit(2, 250, 8088)
        tail = self.hit(3, 130) + self.amp(3, 12) + self.hit(4, 180) + self.hit(5, 180)
        self.assertEqual(self.audit(first + minion + tail, True), [])
        # The same sub-1.4x burst fails if there was no prior hero contact.
        self.audit(minion + tail, False)

    def test_older_instance_expiry_does_not_end_a_refreshed_ramp(self):
        # Round 9 Amael. Two hero hits, then two minions, then three capped hits.
        rows = self.hit(1, 86.21) + self.amp(1) + self.hit(2.4, 140.09) + self.amp(2.4, 12)
        rows += self.hit(2.9, 562.5, 19437) + self.hit(4, 562.5, 19454)
        rows += frame(5, 0x0446, struct.pack(">II6x", 2102, 11))
        rows += self.hit(5.2, 193.97) + self.amp(5.2, 13)
        rows += self.hit(6.2, 193.97) + self.hit(7.6, 193.97)
        (burst,) = self.audit(rows, True)
        self.assertEqual((burst["hits"], burst["ratio"]), (5, 2.25))


class TonyTurretRampTests(unittest.TestCase):
    @staticmethod
    def shot(pid, slot=17):
        return 0x040D, struct.pack(">IIIH3B5x", pid, 0x1813FA9A, 0, 113, 32, 32, slot)

    @staticmethod
    def shield(amount, mode=1):
        return 0x041D, struct.pack(">IfBB4x", 1506, amount, 4, mode)

    @staticmethod
    def hit(amount):
        return 0x041E, struct.pack(">IIfHB7x", 1506, 2102, -amount, 5, 3)

    def setUp(self):
        # Rise, 1531.6 s. The first transmitted balance already reflects
        # shot 16709. The zero at 1533.6 is expiry, before shot 16721.
        self.rows = {
            1531.60: (
                0x043E,
                bytes.fromhex("000005e2000005e240000040074e035a000000000000"),
            ),
            1531.70: self.shot(16709),
            1531.90: (0x041D, bytes.fromhex("000005e243bdd89e040100000000")),
            1532.70: self.shot(16715),
            1533.00: (0x041D, bytes.fromhex("000005e24393589e040100000000")),
            1533.60: self.shield(0),
            1533.70: self.shot(16721),
            1534.40: self.hit(117.692307),
            1534.95: self.shot(16726),
            1535.65: self.hit(117.692307),
            1539.70: self.shot(16742),
            1540.40: self.hit(117.692307),
            1541.20: self.shot(16753),
            1541.90: self.hit(117.692307),
        }

    def audit(self, rows, expected, *, start=1530, extra=()):
        tower = bytearray(122)
        struct.pack_into(">III", tower, 0, 339, 0, 2102)
        tower[116] = 32
        tony = bytearray(hero(397, 1506, 1, 17))
        struct.pack_into(">f", tony, 294, 12)
        struct.pack_into(">f", tony, 50, 650)
        data = frame(start, 0x03F2, tower) + frame(start, 0x03F3, tony)
        data += frame(start, 0x03F3, hero(925, 1500, 1, 14))
        timeline = sorted([*rows.items(), *extra], key=lambda item: item[0])
        data += b"".join(frame(t, *event) for t, event in timeline)
        with TemporaryDirectory() as directory:
            path = Path(directory) / "ramp.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        self.assertEqual(
            result["checks"]["turret_damage_ramps_on_heroes"]["pass"], expected
        )
        combat = result["metrics"]["combat"]
        self.assertEqual(len(combat["turret_unramped_bursts"]), 0 if expected else 1)
        self.assertEqual(len(combat["turret_fresh_bursts"]), 1)
        return combat["turret_fresh_bursts"][0]

    def test_barrage_and_tower_can_reduce_a_shield_in_the_same_frame(self):
        # Solo Rise 1166.95s. All five Skye projectiles arrived at the same
        # point. Only the middle shield delta also contains tower damage.
        rows = {
            1160.0: (0x03F3, hero(265, 1501, 2, 19)),
            1166.35: (0x0416, struct.pack(">I3fB5x", 1501, 27, 0, -1, 0)),
            1166.45: self.shot(14522),
            1167.45: self.shot(14525),
            1167.95: self.hit(89.1129),
            1169.20: self.shot(14540),
            1169.90: self.hit(123.3871),
            1170.90: self.shot(14556),
            1171.60: self.hit(123.3871),
        }
        shields = [
            (1166.45, "43bb4c95"),
            (1166.75, "43a65b16"),
            (1166.85, "43916997"),
            (1166.95, "4342197a"),
            (1167.05, "4318367c"),
            (1167.15, "42dca6fb"),
        ]
        balances = [
            (t, (0x041D, bytes.fromhex(f"000005e2{word}040100000000")))
            for t, word in shields
        ]
        contact = bytes.fromhex("41d58dfe3f000000bfa2601a010000000000")
        fires, hits = [], []
        for i in range(5):
            pid = 3855 + i
            fire = struct.pack(">I36xHBB2x", pid, 110, 19, 19)
            fires.append((1166.45 + i / 10, (0x040F, fire)))
            hits.append((1166.75 + i / 10, (0x0410, struct.pack(">I", pid) + contact)))
        extra = balances + fires + hits
        burst = self.audit(rows, True, start=1160, extra=extra)
        self.assertEqual((burst["shielded_damage"], burst["ratio"]), (54.839, 2.25))
        markers = [
            (1166.75 + i / 10, (0x043E, struct.pack(
                ">IIHIH6x", 1506, 1501, 0x3266, 5170 + i, 608
            ))) for i in range(5)
        ]
        marked = self.audit(rows, True, start=1160, extra=balances + fires + markers)
        self.assertEqual((marked["shielded_damage"], marked["ratio"]), (54.839, 2.25))
        shifted = (
            1166.95,
            (0x0410, struct.pack(">I", 3857) + bytes(12) + contact[12:]),
        )
        for label, events in [
            ("missing release", balances + fires[1:] + hits),
            ("missing marker", balances + fires + markers[1:]),
            ("insufficient earlier launches", balances + fires[1:] + markers),
            ("missing contact", balances + fires + hits[:-1]),
            ("different contact", balances + fires + hits[:2] + [shifted] + hits[3:]),
            ("ambiguous balance", extra + [(1166.9, self.shield(280))]),
            (
                "different loss",
                balances[:-1] + [(1167.15, self.shield(110))] + fires + hits,
            ),
        ]:
            with self.subTest(label=label):
                self.audit(rows, False, start=1160, extra=events)
        for t, amount in [(1167.95, 89.5), (1169.90, 122.0)]:
            with self.subTest(changed=t):
                self.audit(rows | {t: self.hit(amount)}, False, start=1160, extra=extra)

    def test_two_absorbed_shots_restore_the_first_hit_instead_of_excluding_the_burst(
        self,
    ):
        burst = self.audit(self.rows, True)
        self.assertEqual(
            (burst["shielded_target"], burst["shielded_damage"]), (1506, 52.308)
        )
        self.assertEqual(
            (burst["first_dmg"], burst["max_dmg"], burst["ratio"]), (52.3, 117.7, 2.25)
        )

    def test_two_absorbed_shots_need_one_live_barrier_and_three_matching_releases(self):
        for t in (1531.6, 1531.7, 1531.9, 1532.7, 1533.0, 1533.7):
            with self.subTest(missing=t):
                self.audit({k: v for k, v in self.rows.items() if k != t}, False)
        for label, changes in [
            (
                "expired",
                {1531.6: (0x043E, struct.pack(">IIeIH6x", 1506, 1506, 1, 10, 858))},
            ),
            (
                "level changed",
                {1531.0: (0x041C, struct.pack(">IIfBBB7x", 1506, 0, 11, 40, 0, 1))},
            ),
            ("repeated projectile", {1532.7: self.shot(16709)}),
            ("wrong victim", {1532.7: self.shot(16715, 14)}),
            (
                "non-hero reset",
                {1532.4: (0x0415, struct.pack(">IIB5x", 2102, 16611, 0))},
            ),
            ("first loss", {1531.9: self.shield(380)}),
            ("second loss", {1533.0: self.shield(295)}),
            ("health damage", {1534.4: self.hit(117.5)}),
            ("shield expired", {1533.0: self.shield(0)}),
            ("intermediate balance", {1532.1: self.shield(378)}),
            ("relative change", {1532.1: self.shield(-1, 0)}),
            ("death", {1532.1: (0x0430, struct.pack(">II6x", 1506, 1501))}),
        ]:
            with self.subTest(case=label):
                self.audit(self.rows | changes, False)
        for opcode in (0x0441, 0x0445, 0x0446):
            with self.subTest(opcode=opcode):
                self.audit(
                    self.rows
                    | {1532.1: (opcode, struct.pack(">II6x", 1506, 0x40074E))},
                    False,
                )
        late = self.rows.copy()
        late[1533.6] = late.pop(1533.0)
        self.audit(late, False)

    def test_aborted_nonhero_windup_preserves_hero_ramp_while_released_shot_resets(self):
        # blitz/d4777f7f: turret starts 0x0415 sel=0 windup at minion 2228 at t=125.50,
        # minion dies 0.05s later before projectile release (no 0x040D), so turret ramp stays at 2.25x.
        tower = bytearray(122)
        struct.pack_into(">III", tower, 0, 300, 0, 2007)
        tower[116] = 7
        minion = bytearray(122)
        struct.pack_into(">III", minion, 0, 286, 0, 2228)
        minion[116] = 60

        def run(minion_dies_during_windup=True, release_minion_proj=False):
            raw = frame(120.0, 0x03F2, tower) + frame(120.0, 0x03F2, minion)
            raw += frame(120.0, 0x03F3, hero(402, 1501, 2, 18))
            raw += frame(120.0, 0x03F3, hero(408, 1505, 2, 22))
            # Prior hero streak already reached 2.25x (103.44 -> 385.70 on 1505)
            raw += frame(123.30, 0x041E, struct.pack(">IIfHB7x", 1501, 2007, -103.44, 5, 3))
            raw += frame(125.50, 0x041E, struct.pack(">IIfHB7x", 1505, 2007, -385.70, 5, 3))
            # Windup on minion 2228
            raw += frame(125.50, 0x0415, struct.pack(">IIB5x", 2007, 2228, 0))
            if minion_dies_during_windup:
                raw += frame(125.55, 0x0430, struct.pack(">II6x", 2228, 1501))
            if release_minion_proj:
                raw += frame(125.80, 0x040D, struct.pack(">IIIH3B5x", 2421, 0x1813FA9A, 0, 112, 7, 7, 60))
            # Subsequent capped hero hits on 1501 (all 2.25x = 232.75)
            for t in (127.30, 128.30, 129.30, 130.50):
                raw += frame(t, 0x041E, struct.pack(">IIfHB7x", 1501, 2007, -232.75, 5, 3))
            return replay_chunks(raw)["checks"]["turret_damage_ramps_on_heroes"]["pass"]

        self.assertTrue(run(minion_dies_during_windup=True, release_minion_proj=False))
        self.assertFalse(run(minion_dies_during_windup=False, release_minion_proj=False))
        self.assertFalse(run(minion_dies_during_windup=True, release_minion_proj=True))
