from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from verify_wire_contract import BlitzBoosts, HERO_TEMPLATE_NAMES, verify_replay


def hero(template, actor, team, slot):
    body = bytearray(750)
    struct.pack_into(">IIII", body, 0, template, 0, actor, team)
    body[745] = slot
    return bytes(body)


def ranged_bonus_replay(flight_ms=None, detonation_id=2315):
    # Skaarf's Spitfire can land in the same frame as a new basic attack.
    # Use the observed times so serialization reproduces the f32 boundary.
    launch = 295.80
    records = [
        (290.0, 0x03F3, hero(255, 1504, 1, 21)),
        (290.0, 0x03F3, hero(259, 1503, 2, 20)),
    ]
    if flight_ms is not None:
        fired = launch - flight_ms / 1000
        records.extend(
            [
                (fired - 0.1, 0x0416, struct.pack(">I3fB", 1504, 26.7, 0, 5.97, 0)),
                (fired, 0x040F, struct.pack(">I36xHBB", 2315, 104, 21, 21)),
            ]
        )
    records.extend(
        [
            (launch, 0x0415, struct.pack(">IIB", 1504, 1503, 10)),
            (launch, 0x040D, struct.pack(">I8xH3B5x", 30260, 104, 21, 21, 20)),
            (launch, 0x041E, struct.pack(">IIfHB7x", 1503, 1504, -400.227, 10, 1)),
        ]
    )
    if flight_ms is not None:
        records.append(
            (launch, 0x0410, struct.pack(">I3fB", detonation_id, 25.56, 0.5, 5.93, 1))
        )
    records.append(
        (launch + 0.2, 0x041E, struct.pack(">IIfHB7x", 1503, 1504, -54.316, 5, 0))
    )
    return b"".join(
        struct.pack(">fIH", seconds, len(body) + 2, opcode) + body
        for seconds, opcode, body in records
    )


class ForcedMoveCheckpointTests(unittest.TestCase):
    def movement(
        self,
        *,
        correction=1050.15,
        offset=0.0,
        checkpoint_offset=0.0,
        stop=False,
        source="manifest:5v5_bots_solo",
    ):
        # Inara 1502 crosses the 1050s checkpoint on an eight-unit 0403 dash.
        def spawn(x, z):
            body = bytearray(hero(440, 1502, 1, 15))
            struct.pack_into(">fff", body, 18, x, 0, z)
            struct.pack_into(">f", body, 74, 4.0)
            return body

        def frame(t, op, body):
            return struct.pack(">fIH", t, len(body) + 2, op) + body

        x, z = -57.08269119262695, -21.65460205078125
        first = frame(1049.70, 0x03F3, spawn(-64.29747772216797, -18.19817543029785))
        first += frame(
            1049.90,
            0x0403,
            struct.pack(">IffffBx", 1502, 32.00000762939453, x, 0, z, 0),
        )
        px, pz = -62.85451889038086 + checkpoint_offset, -18.889461517333984
        second = frame(1050.0, 0x03F3, spawn(px, pz))
        if stop:
            second += frame(
                1050.05, 0x03FB, struct.pack(">IfffB5x", 1502, px, 0, pz, 0)
            )
        second += frame(correction, 0x042E, struct.pack(">Iff2x", 1502, x + offset, z))
        with TemporaryDirectory() as temp:
            paths = [Path(temp) / name for name in ("104.vgr", "105.vgr")]
            paths[0].write_bytes(first)
            paths[1].write_bytes(second)
            with patch(
                "verify_wire_contract.resolve_vgr_files", return_value=(source, paths)
            ):
                return verify_replay(Path(temp))["metrics"]["movement"]

    def test_checkpoint_keeps_the_explicit_dash_velocity_and_destination(self):
        movement = self.movement()
        self.assertEqual(movement["corr_042e_gt5u_jumps"], 0)
        self.assertEqual(movement["sample_hero_042e_err1"], [])

    def test_bad_or_interrupted_dashes_still_report_the_snap(self):
        for case in [
            {"offset": 0.25},
            {"checkpoint_offset": -0.25},
            {"correction": 1050.10},
            {"correction": 1050.149},
            {"correction": 1050.20},
            {"stop": True},
            {"source": "single-file"},
        ]:
            with self.subTest(**case):
                self.assertEqual(self.movement(**case)["corr_042e_gt5u_jumps"], 1)


class BlitzBoostTests(unittest.TestCase):
    def test_sprint_projection_is_scoped_to_local_blitz_and_ordinary_movement(self):
        spawn = bytearray(hero(260, 1504, 1, 21))
        struct.pack_into(">f", spawn, 74, 4.0)
        sprint = struct.pack(">IIeIH", 1504, 1504, 3.0, 777, 282)
        walk = (0x03F8, struct.pack(">Bff", 21, 30.0, 0.0))
        dash = (0x0403, struct.pack(">Iffff", 1504, 9.0, 30.0, 0.0, 0.0))
        cancel = (0x0445, struct.pack(">II", 1504, 777))
        shorten = (0x0441, struct.pack(">IIf", 1504, 777, 0.25))
        stats = (0x041C, struct.pack(">IIfBBB", 1504, 0, 1.0, 18, 1, 0))
        local = "manifest:blitz_bots_solo"
        for kind, action, modification, position, errors in [
            (local, walk, None, 7, 0),
            (local, walk, cancel, 4.75, 0),
            (local, walk, shorten, 5.5, 0),
            (local, dash, None, 9, 0),
            (local, dash, stats, 9, 0),
            ("single-file", dash, stats, 9, 0),
            ("single-file", walk, None, 7, 1),
            ("manifest:practice", walk, None, 7, 1),
        ]:
            with (
                self.subTest(kind=kind, position=position),
                TemporaryDirectory() as temp,
            ):
                records = [(10, 0x03F3, spawn), (11, 0x043E, sprint), (11, *action)]
                if modification:
                    records.append((11.25, *modification))
                records.append((12, 0x042E, struct.pack(">Iff", 1504, position, 0)))
                path = Path(temp) / "sample.vgr"
                path.write_bytes(
                    b"".join(
                        struct.pack(">fIH", t, len(body) + 2, opcode) + body
                        for t, opcode, body in records
                    )
                )
                with patch(
                    "verify_wire_contract.resolve_vgr_files",
                    return_value=(kind, [path]),
                ):
                    result = verify_replay(path)
                self.assertEqual(
                    len(result["metrics"]["movement"]["sample_hero_042e_err1"]), errors
                )

    def test_match_start_fades_without_resetting_at_the_next_chunk(self):
        boosts = BlitzBoosts()
        boosts.apply(101, 254, 15, 20)
        self.assertAlmostEqual(boosts.distance(15, 35), 24.5)
        boosts.apply(101, 254, 30, 20)
        self.assertAlmostEqual(boosts.distance(30, 40), 1.53125)
        self.assertEqual(boosts.distance(35, 40), 0)

    def test_speed_uses_the_maximum_and_stops_at_each_deadline(self):
        boosts = BlitzBoosts()
        boosts.apply(101, 254, 15, 20)
        boosts.apply(102, 280, 15, 2)
        self.assertAlmostEqual(boosts.distance(15, 17), 4.655)
        boosts.apply(103, 282, 15, 3)
        self.assertAlmostEqual(boosts.distance(15, 19), 9 + 2.45 * 16.5 / 20)
        boosts.apply(103, 282, 16, 0)
        self.assertAlmostEqual(boosts.distance(16, 17), 2.45 * 18.5 / 20)
        boosts.apply(104, 279, 18, 2)
        # The decaying boost crosses the constant 2.0 speed during this interval.
        crossover = 20 - 40 / 2.45
        self.assertAlmostEqual(
            boosts.distance(18, 20), 4 + 0.5 * (crossover - 3) * (2.45 * 17 / 20 - 2)
        )

    def test_recharge_and_unrelated_buffs_do_not_add_speed(self):
        boosts = BlitzBoosts()
        boosts.apply(1, 256, 15, 1.5)
        boosts.apply(2, 21, 15, 10)
        self.assertEqual(boosts.distance(15, 25), 0)


class RangedBonusTests(unittest.TestCase):
    def test_hero_labels_match_the_native_templates(self):
        for template, name in [
            (244, "Adagio"),
            (255, "Skaarf"),
            (258, "Vox"),
            (259, "Fortress"),
            (260, "Rona"),
            (265, "Skye"),
            (276, "Samuel"),
            (285, "Celeste"),
            (397, "Tony"),
            (446, "San Feng"),
            (926, "Karas"),
        ]:
            with self.subTest(template=template):
                self.assertEqual(HERO_TEMPLATE_NAMES[template], name)
        self.assertNotIn(251, HERO_TEMPLATE_NAMES)

    def check_bonus(self, replay, expected_count):
        with TemporaryDirectory() as temp:
            path = Path(temp) / "sample.vgr"
            path.write_bytes(replay)
            result = verify_replay(path)
        check = result["checks"]["no_premature_0ms_ranged_bonus"]
        self.assertEqual(
            result["metrics"]["combat"]["premature_0ms_ranged_bonus_count"],
            expected_count,
        )
        self.assertEqual(check["pass"], expected_count == 0)

    def test_prior_projectile_flight_threshold(self):
        for flight_ms, expected in [(100, 1), (149.9, 1), (150, 0), (200, 0)]:
            with self.subTest(flight_ms=flight_ms):
                self.check_bonus(ranged_bonus_replay(flight_ms), expected)

    def test_same_frame_bonus_requires_evidence_of_prior_projectile(self):
        self.check_bonus(ranged_bonus_replay(), 1)
        self.check_bonus(ranged_bonus_replay(150, detonation_id=9999), 1)


if __name__ == "__main__":
    unittest.main()
