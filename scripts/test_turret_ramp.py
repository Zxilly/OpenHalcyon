from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_verify_wire_contract import frame, hero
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

    def audit(self, rows, expected):
        tower = bytearray(122)
        struct.pack_into(">III", tower, 0, 339, 0, 2102)
        tower[116] = 32
        tony = bytearray(hero(397, 1506, 1, 17))
        struct.pack_into(">f", tony, 294, 12)
        struct.pack_into(">f", tony, 50, 650)
        data = frame(1530, 0x03F2, tower) + frame(1530, 0x03F3, tony)
        data += frame(1530, 0x03F3, hero(925, 1500, 1, 14))
        data += b"".join(frame(t, *event) for t, event in sorted(rows.items()))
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
