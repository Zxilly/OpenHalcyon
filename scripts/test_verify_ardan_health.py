"""Zero-based ARAL 04 wire excerpts. Starting HP is the preceding ledger balance."""

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from test_hero_event_report import frame
from verify_ardan_health import Health, Model, audit, check, f32, read_records


def replay(initial, *batches):
    events = (
        (time, index, op, bytes.fromhex(body))
        for time, batch in enumerate(batches)
        for index, op, body in batch
    )
    return audit(events, initial=initial)


HIT = 6348, 0x041E, "000005dc000005ddc24fc694004a0100000000000000"
REPLY = 6349, 0x041E, "000005dc000005dd3fcd59ab00050000000000000000"
NEXT_HIT = 6464, 0x041E, "000005dc000005ddc2ab1c02004a0100000000000000"
NEXT_REPLY = 6465, 0x041E, "000005dc000005dd400072f600050000000000000000"


class ArdanHealthTests(unittest.TestCase):
    def test_one_ulp_missing_duplicate_late_or_wrong_source_fails(self):
        initial = Health(4, 1328.3826904296875, 200)
        result = replay(initial, [HIT, REPLY], [NEXT_HIT, NEXT_REPLY])
        self.assertEqual((result.hits, result.replies), (2, 2))
        self.assertEqual(result.first_error[Model.NET], 6464)
        for bad in (
            [HIT],
            [REPLY, HIT],
            [HIT, REPLY, REPLY],
            [HIT, (6349, 0x041E, "000005dc000005dd3fcd59ac00050000000000000000")],
            [HIT, (6349, 0x041E, "000005dc000005de3fcd59ab00050000000000000000")],
            [HIT, (6349, 0x041E, "000005dc000005dd3fcd59ab00050001000000000000")],
            [HIT, (6349, 0x041E, "000005dc000005dd7fc0000000050000000000000000")],
            [
                HIT,
                REPLY,
                (6350, 0x041E, "000005dc000005dc3fcd59ab00050000000000000000"),
            ],
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                replay(initial, bad)
        with self.assertRaisesRegex(ValueError, "missing heal"):
            replay(initial, [HIT], [REPLY])

    def test_damage_then_heal_precedes_five_regen_deltas(self):
        # Healing first changes HP by one ULP at #10865, exposed by #11442.
        report = replay(
            Health(5, 1048.221923828125, 200),
            [
                (10864, 0x041E, "000005dc000005dfc255760c00050000000000000000"),
                (10865, 0x041E, "000005dc000005df40a4f35900050000000000000000"),
            ],
            [
                (i, 0x041D, "000005dc40b947ae000001000000")
                for i in (10896, 10989, 11099, 11205, 11344)
            ],
            [
                (11441, 0x041E, "000005dc000005dfc189f1b400010100000000000000"),
                (11442, 0x041E, "000005dc000005df40a9e19c00050000000000000000"),
            ],
        )
        self.assertEqual(report.first_error[Model.HEAL_FIRST], 11441)

    def test_full_batch_has_no_reply_even_after_first_hit(self):
        full = [
            (51551, 0x041E, "000005dc000005dfc3b4759300080100000000000000"),
            (51554, 0x041E, "000005dc000005dfc269239900050000000000000000"),
        ]
        initial = Health(10, 2810.760009765625, 500)
        result = replay(initial, full)
        self.assertEqual((result.silent, result.replies), (2, 0))
        self.assertEqual(result.first_error[Model.PER_HIT], 51554)
        with self.assertRaisesRegex(ValueError, "unexpected heal"):
            replay(initial, [*full, NEXT_REPLY])

    def test_level_growth_preserves_one_ulp_deficit(self):
        result = replay(
            Health(11, 3124.39990234375, 650),
            [(64694, 0x0434, "000005dc00000001000000000000")],
            [
                (64744, 0x041E, "000005dc000007dfc3f1c24f000a0300000000000000"),
                (64745, 0x041E, "000005dc000007df3603126f00050000000000000000"),
            ],
        )
        self.assertEqual(result.first_error, {Model.RATIO: 64744, Model.DELTA: 64744})
        # Synthetic discriminator only. All eight observed levels tie on FMA.
        rounded, fused = Health(hp=65.3125), Health(hp=65.3125)
        rounded.level_up(Model.REFERENCE)
        fused.level_up(Model.FUSED)
        self.assertEqual(rounded.hp, 73.35491943359375)
        self.assertEqual(fused.hp, 73.35492706298828)

    def test_meter_update_requires_a_change_of_attacker(self):
        effects = [
            (14864, 0x041E, "000005dc000005ddc24a28d8004a0100000000000000"),
            (14865, 0x041E, "000005dc000005dd411aca6200050000000000000000"),
            (14871, 0x041D, "000005dc410b9152030101000000"),
            (14873, 0x041E, "000005dc000005dfc23b999900100100000000000000"),
            (14874, 0x041E, "000005dc000005df4120057600050000000000000000"),
        ]
        start = Health(5, 483.2589416503906, 200)
        self.assertEqual(replay(start, effects).resampled, [14873])
        with self.assertRaisesRegex(ValueError, "heal #14874"):
            replay(start, effects[:2] + effects[3:])
        same = [
            (25933, 0x041E, "000005dc000005ddc1212081004a0000000000000000"),
            (25934, 0x041E, "000005dc000005dd40f1b0c200050000000000000000"),
            (25940, 0x041D, "000005dc3ed2fd40030101000000"),
            (25946, 0x041E, "000005dc000005ddc27fce8b004a0000000000000000"),
            (25947, 0x041E, "000005dc000005dd41330e2a00050000000000000000"),
        ]
        self.assertEqual(replay(Health(7, 620.9703979492188, 200), same).resampled, [])

    def test_new_area_splits_two_hits_with_same_source_and_selector(self):
        events = [
            (64908, 0x041E, "000005dc000005dec1f9fe6701ca0100000000000000"),
            (64909, 0x041E, "000005dc000005de4065fc6b00050000000000000000"),
            (64915, 0x043E, "0000280b000005de48000000281d03b6000000000000"),
            (64919, 0x041E, "000005dc000005dec0fd53b701ca0100000000000000"),
            (64920, 0x041E, "000005dc000005de4074255100050000000000000000"),
        ]
        initial = Health(12, 2838.8486328125, 650)
        self.assertEqual(replay(initial, events).resampled, [64919])
        with self.assertRaisesRegex(ValueError, "heal #64920"):
            replay(initial, events[:2] + events[3:])

    def test_barrier_absorbs_damage_but_not_the_passive(self):
        result = replay(
            Health(8, 958.2176513671875, 200),
            [(37364, 0x041D, "000005dc42be0000040001000000")],
            [
                (37379, 0x041E, "000005dc000005dfc17f31d400010100000000000000"),
                (37380, 0x041E, "000005dc000005df411cd56600050000000000000000"),
                (37385, 0x041E, "000005dc000005dfc2666bef00050000000000000000"),
                (37386, 0x041E, "000005dc000005df411cd56600050000000000000000"),
                (37389, 0x043E, "00001cf8000005dd420000001d14023f000000000000"),
                (37396, 0x041E, "000005dc000005ddc299ff2c004a0100000000000000"),
                (37397, 0x041E, "000005dc000005dd411a530200050000000000000000"),
            ],
        )
        self.assertEqual(result.resampled, [37396])
        self.assertEqual(result.replies, 3)

    def test_wound_uses_batch_start_for_application_and_removal(self):
        applied = replay(
            Health(10, 2291.562744140625, 500),
            [
                (51955, 0x041E, "000005dc000005ddc2df7f7a00050000000000000000"),
                (51958, 0x041E, "000005dc000005dd4084ea1d00050000000000000000"),
                (51969, 0x041E, "000005dc000005ddc287faa6000a0100000000000000"),
                (51970, 0x041E, "000005dc000005dd4084ea1d00050000000000000000"),
                (51979, 0x041C, "000005dcffffffffbea8f5c321010000000000000000"),
                (51987, 0x041E, "000005dc000005dfc2f943fc00010100000000000000"),
                (51988, 0x041E, "000005dc000005df4084ea1d00050000000000000000"),
                (51992, 0x041E, "000005dc000005dfc269239900050000000000000000"),
                (51993, 0x041E, "000005dc000005df4084ea1d00050000000000000000"),
            ],
        )
        self.assertEqual(applied.isolated[Model.CURRENT], 2)
        removed = replay(
            Health(12, 167.4838104248047, 650, modifier=f32(-0.33)),
            [
                (75342, 0x041C, "000005dcffffffff3ea8f5c321010000000000000000"),
                (75344, 0x041E, "000005dc000005dfc164b90400100100000000000000"),
                (75345, 0x041E, "000005dc000005df40e5ddc800050000000000000000"),
            ],
            [
                (75367, 0x041E, "000005dc000005dfc2e6d3da00010100000000000000"),
                (75368, 0x041E, "000005dc000005df41c82bb700050000000000000000"),
                (75372, 0x041E, "000005dc000005dfc29e53a500050000000000000000"),
                (75373, 0x041E, "000005dc000005df41c82bb700050000000000000000"),
                (75391, 0x0430, "000005dc000005df000000000000"),
            ],
        )
        self.assertEqual((removed.wounded, removed.replies), (1, 3))
        self.assertEqual(removed.first_error[Model.CURRENT], 75344)

    def test_nested_hits_and_self_hit_have_distinct_reply_counts(self):
        nested = [
            (71884, 0x041E, "000005dc000005ddc2ffe3ab00050000000000000000"),
            (71890, 0x041E, "000005dc000005ddc33b7fcf00010200000000000000"),
            (71891, 0x041E, "000005dc000005dd4193beff00050000000000000000"),
            (71896, 0x041E, "000005dc000005dd4193beff00050000000000000000"),
        ]
        initial = Health(12, 979.5076293945312, 650)
        self.assertEqual(replay(initial, nested).hits, 2)
        with self.assertRaisesRegex(ValueError, "missing heal"):
            replay(initial, nested[:-1])
        twin = [
            (38450, 0x041E, "000005dc000005dcc3884000000a0100000000000000"),
            (38451, 0x041E, "000005dc000005dc4149f93500050000000000000000"),
            (38452, 0x041E, "000005dc000005dc4149f93500050000000000000000"),
        ]
        initial = Health(8, 605.5623779296875, 200)
        report = replay(initial, twin)
        self.assertEqual((report.hits, report.replies, report.other), (1, 2, 0))
        for invalid in (twin[:-1], twin + twin[-1:]):
            with self.assertRaises(ValueError):
                replay(initial, invalid)

    def test_reader_preserves_empty_ordinals_and_rejects_bad_input(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "game4.tsv").write_text(
                "0 1135 -\n1.5 1011 0000010100000000000005dc\n", encoding="utf-8"
            )
            rows = list(read_records(root))
            self.assertEqual(rows[0], (0, 0x046F, b""))
            with self.assertRaisesRegex(ValueError, "incomplete ARAL 04"):
                check(rows, redacted=True)
            with self.assertRaisesRegex(ValueError, "hero roster"):
                check([*rows, rows[-1]], redacted=True)
            with self.assertRaisesRegex(ValueError, "width"):
                check([*rows, (2, 0x041E, bytes(16))], redacted=True)
            with self.assertRaisesRegex(ValueError, "invalid server time"):
                check([*rows, (1, 0x041E, bytes(22))], redacted=True)
            path = root / "server.vgr"
            path.write_bytes(frame(0x041E, bytes.fromhex(HIT[2])))
            self.assertEqual(
                list(read_records(path)), [(2, 0x041E, bytes.fromhex(HIT[2]))]
            )
            path.write_bytes(path.read_bytes()[:-1])
            with self.assertRaisesRegex(ValueError, "incomplete server"):
                list(read_records(path))


if __name__ == "__main__":
    unittest.main()
