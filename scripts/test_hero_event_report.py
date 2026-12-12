"""Independent VGR records for the per-hero reference comparison."""

from dataclasses import asdict, dataclass
import json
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


@dataclass
class Preview:
    i: int
    op: int
    sz: int
    dec: str
    dir: str = "S->C"

    @classmethod
    def encode(cls, index, opcode, body):
        packet = struct.pack(">H", opcode) + body
        return cls(index, opcode, len(packet), packet[:48].hex())


def preview(template):
    rows = [Preview.encode(0, 0x046F, struct.pack(">64s6x", b"*GameMode_Aral_Casual*"))]
    for seat in range(6):
        rows.append(
            Preview.encode(
                seat + 1, 0x03F3, struct.pack(">III738x", template, 0, 1500 + seat)
            )
        )
    rows.append(Preview.encode(7, 0x0416, struct.pack(">IfffB5x", 1501, 4, 0, 1, 0)))
    rows.append(
        Preview.encode(8, 0x043F, struct.pack(">IIeIH22x", 9011, 1501, 4, 7, 828))
    )
    return rows


def write_preview(path, rows):
    lines = ["skipped metadata", *(json.dumps(asdict(row)) for row in rows)]
    path.write_text("\n".join(lines), encoding="utf-8")


class ReferenceTests(unittest.TestCase):
    def test_aral_reused_actor_ids_do_not_mix_across_matches_or_directions(self):
        with TemporaryDirectory() as directory:
            a, b = (Path(directory) / name for name in ("a.jsonl", "b.jsonl"))
            rows = preview(273)
            rows.insert(1, Preview(0, 0x0416, 2, "0416", "C->S"))
            write_preview(a, rows)
            other = preview(275)[:-2]
            other.append(
                Preview.encode(7, 0x0415, struct.pack(">IIB5x", 1501, 1503, 3))
            )
            write_preview(b, other)
            observations = reference_observations(None, [a, b])
        self.assertEqual(observations[273].forms, {("Point", 0)})
        self.assertEqual(observations[273].buffs, {828})
        self.assertEqual(observations[275].forms, {("Target", 3)})
        self.assertFalse(observations[275].buffs)

    def test_aral_requires_expected_scene_roster_order_and_intact_gameplay(self):
        for field, index, value in [
            ("dec", 0, "046f" + "00" * 46),
            ("op", 1, 0x0416),
            ("i", 5, 6),
            ("sz", 7, 48),
            ("dec", 7, "0416" + "00" * 18),
            ("dec", 8, "043e" + "00" * 38),
        ]:
            with (
                self.subTest(field=field, index=index),
                TemporaryDirectory() as directory,
            ):
                rows = preview(273)
                setattr(rows[index], field, value)
                path = Path(directory) / "a.jsonl"
                write_preview(path, rows)
                with self.assertRaises(ValueError):
                    reference_observations(None, [path])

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
        self.assertIn("| Baron | Target 2 | no |", rows)

    def test_variant_is_an_observed_slot_without_a_primary_cast(self):
        item = dict(
            profile=dict(hero_id="Idris", template=273, is_playable=True),
            resource="Stamina",
            perk="Perk__Idris",
            hooks=["BasicAttack", dict(Cleave=dict(radius=2.2, fraction=0.75))],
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
        reserve = dict(
            profile=dict(hero_id="Hero057", template=435, is_playable=False),
            resource="Energy",
            perk="Perk__Hero057",
            hooks=[],
            selectors=[],
        )
        text = report(campaign, [item, reserve])
        self.assertIn("Kit inventory (2)", text)
        self.assertIn("Cleave(radius=2.2, fraction=0.75)", text)
        self.assertIn("| Hero057 | 435 | inventory only | Energy |", text)
        with self.assertRaisesRegex(ValueError, "duplicate inventory template"):
            report(campaign, [item, reserve, reserve])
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
            ("Ability__Amael__A_Cancel", Trigger.ACTIVE),
            ("Ability__Shin__C1", Trigger.CANCEL),
            ("Ability__Vox__DashToLocation", Trigger.AUTOMATIC),
            ("Ability__Alpha__Dash", Trigger.CONDITIONAL),
            ("Ability__Taka__C_TalentC", Trigger.TALENT),
            ("Ability__Leo__C_Cyclone", Trigger.AUTOMATIC),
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
