"""Independent replay fixtures for launch-based turret ramp grouping."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_verify_wire_contract import frame, hero
from verify_wire_contract import verify_replay


def declaration(template, actor, slot):
    data = bytearray(122)
    struct.pack_into(">III", data, 0, template, 0, actor)
    data[116] = slot
    return 0x03F2, data


def champion(level, armor):
    data = bytearray(hero(925, 1500, 1, 14))
    struct.pack_into(">3f", data, 190, armor, 25, 0)
    struct.pack_into(">f", data, 294, level)
    return 0x03F3, data


def release(pid, target=14):
    return 0x040D, struct.pack(">IIIH3B5x", pid, 0x1813FA9A, 0, 113, 33, 33, target)


def barrier(delta):
    return 0x041D, struct.pack(">IfBB4x", 1500, delta, 4, 0)


def hit(value, source=2105):
    return 0x041E, struct.pack(">IIfHB7x", 1500, source, -value, 5, 3 if source == 2105 else 4)


class LaunchGroupTests(unittest.TestCase):
    def audit(self, timeline, expected):
        data = frame(0, *declaration(339, 2105, 33))
        data += frame(0, *declaration(337, 3000, 65))
        data += frame(0, *champion(7, 75))
        data += b"".join(frame(t, *body) for t, body in sorted(timeline.items()))
        with TemporaryDirectory() as temp:
            path = Path(temp) / "launch.vgr"
            path.write_bytes(data)
            result = verify_replay(path)
        self.assertEqual(result["checks"]["turret_damage_ramps_on_heroes"]["pass"], expected)
        combat = result["metrics"]["combat"]
        self.assertEqual(len(combat["turret_unramped_bursts"]), int(not expected))
        self.assertEqual(len(combat["turret_fresh_bursts"]), 1)
        return combat["turret_fresh_bursts"][0]

    def reject_missing(self, rows, times):
        for missing in times:
            with self.subTest(missing=missing):
                self.audit({t: row for t, row in rows.items() if t != missing}, False)

    def test_individual_shielded_releases_bridge_a_long_gap_in_hp_damage(self):
        rows = {
            1.0: release(1), 1.5: hit(80),
            3.0: barrier(300), 3.5: release(2), 4.0: barrier(-130), 4.2: barrier(-170),
            7.5: release(3), 7.6: barrier(320), 8.0: barrier(-180), 8.2: barrier(-140),
            9.5: release(4), 10.0: hit(180),
            11.0: release(5), 11.5: hit(180),
            12.5: release(6), 13.0: hit(180),
        }
        burst = self.audit(rows, True)
        self.assertEqual((burst["t0"], burst["hits"], burst["ratio"]), (1.5, 4, 2.25))
        for reason, changes in [
            ("reused ID", {7.5: release(2)}),
            ("different target", {7.5: release(3, 65)}),
            ("shield exhausted", {7.6: barrier(180)}),
            ("inexact loss", {4.0: barrier(-129)}),
            ("inexact HP hit", {10.0: hit(179)}),
            ("extra reset", {5.0: (0x0415, struct.pack(">IIB5x", 2105, 3000, 0))}),
        ]:
            with self.subTest(reason=reason):
                self.audit(rows | changes, False)
        # Same impacts and shield deltas, but a >5s pause between actual shots.
        self.audit({t + (2 if t >= 7.5 else 0): row for t, row in rows.items()}, False)
        self.reject_missing(rows, (1.0, 1.5, 3.5, 4.0, 7.5, 8.0, 9.5))

    def test_mixed_shield_drop_and_level_change_each_require_independent_evidence(self):
        cap = 225 * 200 / 205
        rows = {
            6.3: hit(4, 3000), 6.35: barrier(370), 6.7: release(10),
            7.0: (0x040D, struct.pack(">IIfH3B5x", 11, 0x005DD10C, 14, 79, 65, 65, 14)),
            7.2: barrier(-104), 8.2: barrier(-266), 8.35: hit(4, 3000),
            8.45: release(12), 8.95: hit(162.5),
            9.0: (0x0434, struct.pack(">II6x", 1500, 1)),
            9.95: release(13), 10.0: champion(8, 80), 10.65: hit(cap),
            11.5: release(14), 12.2: hit(cap),
        }
        self.assertEqual(self.audit(rows, True)["first_dmg"], 100)
        # Either mechanism can be observed alone.
        level_only = {t: v for t, v in rows.items() if t not in (6.3, 7.0, 8.35)}
        self.audit(level_only | {7.2: barrier(-100), 8.2: barrier(-270)}, True)
        mixed_only = {t: v for t, v in rows.items() if t not in (9.0, 10.0)}
        self.audit(mixed_only | {10.65: hit(225), 12.2: hit(225)}, True)
        self.reject_missing(rows, (6.3, 6.7, 7.0, 7.2, 8.35, 8.45, 9.0, 9.95, 10.0))
        for reason, changes in [
            ("changed minion", {8.35: hit(5, 3000)}),
            ("wrong armor", {10.0: champion(8, 81)}),
            ("wrong level", {10.0: champion(9, 80)}),
            ("armor mutation", {9.2: (0x041C, struct.pack(">IIfBBB7x", 1500, 0, 5, 7, 0, 0))}),
            ("wrong first multiplier", {8.95: hit(162)}),
            ("wrong cap", {10.65: hit(cap - 1)}),
        ]:
            with self.subTest(reason=reason):
                self.audit(rows | changes, False)
