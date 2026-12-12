"""Independent VGR records for the per-hero reference comparison."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from hero_event_report import (
    Observations,
    compare_reference,
    reference_observations,
    report,
)


def frame(opcode, data):
    return struct.pack(">fIH", 2.0, 2 + len(data), opcode) + data


def spawn(template, actor):
    return frame(0x03F3, struct.pack(">III734x", template, 0, actor))


class ReferenceTests(unittest.TestCase):
    def test_duplicate_picks_merge_by_template_and_buffs_belong_to_the_source(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "0.vgr").write_bytes(
                spawn(397, 1521) + spawn(397, 1517) + spawn(261, 1523)
            )
            (root / "1.vgr").write_bytes(
                frame(0x0415, struct.pack(">IIB", 1521, 1523, 1))
                + frame(0x0415, struct.pack(">IIB", 1517, 1523, 2))
                + frame(0x0416, struct.pack(">IfffB", 1523, 3, 0, 4, 1))
                + frame(0x043E, struct.pack(">IIeIH", 1521, 1523, 2.2, 9011, 589))
            )
            ref = reference_observations(root)
        self.assertEqual(set(ref), {261, 397})
        self.assertEqual(ref[397].forms, {("Target", 1), ("Target", 2)})
        self.assertEqual(ref[261].forms, {("Point", 1)})
        self.assertEqual(ref[261].buffs, {589})
        self.assertFalse(ref[397].buffs)

    def test_truncated_or_mixed_reference_is_rejected(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "0.vgr"
            for suffix in (b"\x00", spawn(261, 1521)):
                path.write_bytes(spawn(397, 1521) + suffix)
                with self.assertRaises(ValueError):
                    reference_observations(path)

    def test_cast_type_matters_and_auxiliary_selectors_are_excluded(self):
        item = dict(
            profile=dict(hero_id="Baron"),
            selectors=[
                dict(index=1, kind=dict(Primary="A")),
                dict(index=2, kind="Auxiliary"),
            ],
        )
        observed = Observations(forms={("Point", 1), ("Target", 2)})
        local = Observations(forms={("Target", 1)})
        rows = compare_reference({261: item}, {261: local}, {261: observed})
        self.assertIn("0/1", rows[2])
        self.assertIn("| Baron | Point 1 | Point 1 | — |", rows)

    def test_variant_is_an_observed_slot_without_a_primary_cast(self):
        item = dict(
            profile=dict(hero_id="Idris", template=273, is_playable=True),
            selectors=[
                dict(index=0, kind=dict(Primary="A")),
                dict(index=2, kind=dict(SubAbility="A")),
            ],
        )
        special = dict(named=[], replay=[dict(event=dict(Point=2), count=3)])
        hero = dict(
            hero="Idris", template=273, abilities=[dict(executed=3)], special=special
        )
        campaign = dict(
            seed=31, ability_order=["A"], matches=[dict(outcome=dict(heroes=[hero]))]
        )
        text = report(campaign, [item])
        self.assertIn("1/1 slots appeared", text)
        self.assertIn("Primary 0/1", text)
        self.assertIn("SubAbility 1/1", text)


if __name__ == "__main__":
    unittest.main()
