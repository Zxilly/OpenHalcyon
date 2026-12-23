"""Blitz campaign excerpts with simultaneous ability, attack and shield events.

Match numbers are campaign order, packets are zero-based decoded VGR indices.
The fixture contains the recorded combat bodies. Only the scene declarations
below are reduced to the actor, slot, team and defensive stats under test.
"""

import csv
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_verify_wire_contract import frame, hero
from verify_wire_contract import verify_replay


FIXTURE = Path(__file__).with_name("fixtures") / "blitz_contact_overlap.tsv"
GUARD_SWITCH = FIXTURE.with_name("blitz_guard_switch.tsv")


def declarations(case):
    if case in ("grace", "switch"):
        tower = bytearray(122)
        struct.pack_into(">III", tower, 0, 300, 0, 2014)
        tower[116] = 14
        grace = bytearray(hero(406, 1502, 1, 19))
        if case == "switch":
            baron = bytearray(hero(261, 1500, 1, 17))
            struct.pack_into(">3f", baron, 190, 78.007996, 20, 0)
            struct.pack_into(">3f", grace, 190, 100.01001, 100, 0)
            for actor in (baron, grace):
                struct.pack_into(">f", actor, 294, 12)
            return (frame(186, 0x03F2, tower) + frame(186, 0x03F3, grace)
                    + frame(186, 0x03F3, baron))
        struct.pack_into(">3f", grace, 190, 94.1, 40, 0)
        struct.pack_into(">f", grace, 294, 11)
        return frame(90, 0x03F2, tower) + frame(90, 0x03F3, grace)
    if case == "lone_tendril":
        grace = bytearray(hero(406, 1502, 1, 19))
        struct.pack_into(">f", grace, 74, 4.1)
        return frame(80, 0x03F3, hero(281, 1503, 2, 20)) + frame(80, 0x03F3, grace)
    if case == "tendrils":
        return frame(50, 0x03F3, hero(281, 1503, 2, 20)) + frame(50, 0x03F3, hero(266, 1504, 1, 21))
    return frame(130, 0x03F3, hero(418, 1503, 2, 20)) + frame(130, 0x03F3, hero(926, 1500, 1, 17))


def audit(case, *, omit=(), edits=(), shifted=None, extra=()):
    rows = []
    fixture = GUARD_SWITCH if case == "switch" else FIXTURE
    with fixture.open(encoding="utf-8") as source:
        for row in csv.DictReader(source, delimiter="\t"):
            index = int(row["packet"])
            if row["case"] != case or index in omit:
                continue
            body = bytearray.fromhex(row["body"])
            for packet, offset, fmt, value in edits:
                if index == packet:
                    struct.pack_into(fmt, body, offset, value)
            time = int(row["tick"]) / 20
            if shifted and index == shifted[0]:
                time += shifted[1]
            rows.append((time, int(row["opcode"], 16), body))
    rows.extend(extra)
    ordered = sorted(rows, key=lambda packet: packet[0])
    with TemporaryDirectory() as temp:
        path = Path(temp) / "combat.vgr"
        path.write_bytes(declarations(case) + b"".join(frame(*row) for row in ordered))
        return verify_replay(path)


class PiercingContactTests(unittest.TestCase):
    def check(self, case, expected, **changes):
        result = audit(case, **changes)
        count = result["metrics"]["combat"]["premature_0ms_ranged_bonus_count"]
        self.assertEqual(count, expected, changes)
        self.assertEqual(result["checks"]["no_premature_0ms_ranged_bonus"]["pass"], expected == 0)

    def test_malene_requires_three_complete_rays_and_a_second_equal_contact(self):
        # At 57.75 the basic projectile departs. Two rays from 57.45 hit
        # Reim on adjacent ticks before all three end at 57.90.
        self.check("tendrils", 0)
        for missing in (7066, 7093, 7094, 7095, 7143, 7157, 7158, 7159):
            self.check("tendrils", 1, omit=(missing,))
        for edit in (
            (7066, 16, ">B", 0), (7094, 0, ">I", 2282), (7093, 40, ">H", 76),
            (7094, 42, ">B", 21), (7095, 43, ">B", 21), (7095, 36, ">f", 19),
            (7143, 8, ">f", -184.03), (7143, 0, ">I", 1503),
            (7157, 4, ">f", 11.7), (7159, 16, ">B", 0),
        ):
            self.check("tendrils", 1, edits=(edit,))
        self.check("tendrils", 1, shifted=(7095, 0.001))
        self.check("tendrils", 1, shifted=(7159, 0.05))

    def test_malene_single_contact_needs_a_target_on_one_ray(self):
        # Malene's basic departs at 89.05. Tendrils launched at 88.70 have
        # travelled seven units. Grace left 18.9 at 88.90 and is 7.5 units
        # out, where the outer rays pass 1.6 units to either side.
        self.check("lone_tendril", 0)
        for missing in (10959, 10986, 10987, 10988, 11058, 11059, 11060):
            self.check("lone_tendril", 1, omit=(missing,))
        # A stop that puts Grace nearer or farther makes the hit late or
        # early. Beside the fan no ray arrives, and between two both do.
        for offset, value in ((4, 20.5), (4, 17.5), (12, 1.0), (12, 5.1)):
            self.check("lone_tendril", 1, edits=((10731, offset, ">f", value),))
        # Without the recorded stop Grace is still at the declared origin.
        self.check("lone_tendril", 1, omit=(10731, 11010))
        for shift in (-0.05, 0.05):
            self.check("lone_tendril", 1, shifted=(10988, shift))

    def test_magnus_requires_both_legs_and_matching_per_target_status(self):
        # The two independent 0005 bullets each land six ticks after
        # launch. The 000A contacts belong to the outgoing and return legs.
        self.check("binding", 0)
        for missing in (17269, 17305, 17333, 17430, 17475):
            self.check("binding", 2, omit=(missing,))
        for missing in (17334, 17425):
            self.check("binding", 1, omit=(missing,))
        for edit in (
            (17305, 36, ">f", 0), (17305, 40, ">H", 138),
            (17333, 0, ">I", 1501), (17333, 4, ">I", 1504),
            (17430, 14, ">H", 22), (17425, 8, ">f", -223.34),
            (17475, 0, ">I", 2506), (17475, 12, ">f", 3.5),
        ):
            self.check("binding", 2, edits=(edit,))
        self.check("binding", 2, shifted=(17475, 0.05))


class GuardedTurretTests(unittest.TestCase):
    def check(self, expected, **changes):
        result = audit("grace", **changes)
        self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], expected, changes)
        bursts = result["metrics"]["combat"]["turret_fresh_bursts"]
        self.assertEqual(len(bursts), 1)
        self.assertEqual(bursts[0]["hits"], 4)
        return bursts[0]

    def test_full_then_partial_barrier_and_two_guarded_shots(self):
        # 300 weapon power against 94.1 + 40 armor. The first hit spends
        # only barrier. On the next, the final 36.52161 bypasses Grace's
        # reduction. The following shots hit during and after her guard.
        burst = self.check(True)
        base = 300 * 100 / 234.1
        self.assertEqual(burst["shielded_target"], 1502)
        self.assertAlmostEqual(burst["shielded_damage"], base, places=3)
        self.assertEqual(burst["ratio"], round(2.25 * 0.92, 3))
        self.assertAlmostEqual(36.52161 + (base * 1.625 - 36.52161) * 0.92, 194.5065, places=4)
        self.assertAlmostEqual(base * 2.25 * 0.52, 149.9359, places=4)
        self.assertAlmostEqual(base * 2.25 * 0.92, 265.2713, places=4)

    def test_all_five_shots_and_the_exact_balances_are_required(self):
        for missing in (11880, 11928, 11971, 12038, 12168, 12277, 12353):
            self.check(False, omit=(missing,))
        self.check(False, omit=(12076, 12079))
        for edit in (
            (11928, 4, ">f", 205), (12038, 4, ">f", 36.5), (12040, 8, ">f", -195),
            (12203, 8, ">f", -150), (12304, 8, ">f", -150), (12374, 8, ">f", -265),
            (12277, 0, ">I", 2387),
        ):
            self.check(False, edits=(edit,))
        # Intervening damage spends the shield before the next tower hit.
        other = struct.pack(">IIfHB7x", 1502, 1503, -10, 5, 0)
        self.check(False, extra=[(92.375, 0x041E, other)])


class GuardedSwitchTests(unittest.TestCase):
    def check(self, expected, **changes):
        result = audit("switch", **changes)
        self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], expected, changes)
        bursts = result["metrics"]["combat"]["turret_fresh_bursts"]
        self.assertEqual(len(bursts), 1)
        self.assertEqual(bursts[0]["hits"], 3)
        return bursts[0]

    def test_same_tower_ramps_through_baron_and_grace_guard(self):
        # Baron takes the second shot. His fresh shield absorbs the third.
        # Only the last two hits on Grace see both passive and active Guard.
        burst = self.check(True)
        self.assertEqual((burst["observed_ratio"], burst["ratio"]), (1.272, 2.25))
        self.assertEqual((burst["max_dmg"], burst["unguarded_peak"]), (117.0, 206.993))
        self.assertAlmostEqual(300 * 100 / 198.008 * 1.625, 246.20218, places=4)
        self.assertAlmostEqual(300 * 100 / 198.008 * 2.25, 690 - 349.104675, places=4)

    def test_missing_or_ambiguous_contact_cannot_normalize_the_burst(self):
        for missing in (24192, 24230, 24286, 24299, 24311, 24337, 24348, 24358,
                        24410, 24495, 24718, 24812, 24851):
            self.check(False, omit=(missing,))
        self.check(False, omit=(24481, 24484))
        self.check(False, omit=(24481,), shifted=(25029, -1.2))
        for edit in (
            (24288, 8, ">f", -92.01), (24311, 8, ">f", -246), (24311, 14, ">B", 0),
            (24348, 0, ">I", 2607), (24410, 4, ">f", 349.11),
            (24769, 8, ">f", -118), (24901, 8, ">f", -117.1),
        ):
            self.check(False, edits=(edit,))
        for shifted in ((24286, 0.05), (24311, 0.9), (24410, 0.001), (24718, -0.05)):
            self.check(False, shifted=shifted)
        unknown = struct.pack(">I8xH3B5x", 2680, 112, 14, 14, 17)
        self.check(False, extra=[(188.9, 0x040D, unknown)])
        duplicate = struct.pack(">IIfHB7x", 1500, 2014, -246.20218, 5, 3)
        self.check(False, extra=[(187.95, 0x041E, duplicate)])
