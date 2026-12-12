"""Independent VGR records for the per-hero reference comparison."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from hero_event_report import (
    Observations,
    Trigger,
    compare_reference,
    reference_observations,
    report,
    selector_trigger,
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
            actions=[dict(ability_id="Ability__Idris__A", slot="A")],
            selectors=[
                dict(index=0, kind=dict(Primary="A"), ability_id="Ability__Idris__A"),
                dict(
                    index=1,
                    kind=dict(SubAbility="A"),
                    ability_id="Ability__Idris__A_Dash",
                ),
                dict(
                    index=2,
                    kind=dict(SubAbility="A"),
                    ability_id="Ability__Idris__A_Blink",
                ),
            ],
        )
        special = dict(
            named=[],
            replay=[
                dict(event=dict(Override=dict(key=0, replacement=2)), count=1),
                dict(event=dict(Point=2), count=3),
            ],
        )
        hero = dict(
            hero="Idris", template=273, abilities=[dict(executed=3)], special=special
        )
        campaign = dict(
            seed=31, ability_order=["A"], matches=[dict(outcome=dict(heroes=[hero]))]
        )
        text = report(campaign, [item])
        self.assertIn("1/1 slots appeared", text)
        self.assertIn("Primary 0/1", text)
        self.assertIn("SubAbility 1/2", text)
        self.assertIn("Selectors without a direct record (2)", text)
        self.assertIn("Observed override 0→2", text)
        self.assertIn("`A+1` | `Ability__Idris__A_Dash` | Conditional", text)
        self.assertNotIn("Ability__Idris__A_Blink", text)

    def test_trigger_uses_ability_identity_and_registered_actions(self):
        for ability, trigger in [
            ("Ability__Ylva__A_Cancel", Trigger.CANCEL),
            ("Ability__Ozo__C_Finisher", Trigger.AUTOMATIC),
            ("Ability__Glaive__A_Talent_AfterburnAnyDistance", Trigger.TALENT),
            ("Ability__Varya__A_Queue", Trigger.INTERNAL),
            ("Ability__Viola__C0", Trigger.INTERNAL),
            ("Ability__Lyra__A_Detonate", Trigger.ACTIVE),
            ("Ability__Viola__C2", Trigger.CONDITIONAL),
        ]:
            actions = {"Ability__Lyra__A_Detonate": "A2", "Ability__Viola__C2": "C2"}
            with self.subTest(ability=ability):
                actual, reason = selector_trigger(ability, "SubAbility", actions)
                self.assertIs(actual, trigger)
                if ability == "Ability__Viola__C2":
                    self.assertIn("AAB", reason)
        with self.assertRaisesRegex(ValueError, "unclassified selector"):
            selector_trigger("Unknown_Cancel", "SubAbility", {})


if __name__ == "__main__":
    unittest.main()
