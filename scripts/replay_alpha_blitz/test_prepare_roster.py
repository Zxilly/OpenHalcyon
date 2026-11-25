"""Contract tests for supported complete stock Blitz scene rosters."""
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from prepare_roster import extract_roster


class RosterWitnessTests(unittest.TestCase):
    def extract(self, registrations):
        status = dict(mode="*GameMode_Blitz_SoloBots*", template=268, actor=1500,
                      state="completed", ordered_roundtrip_verified=True)
        with TemporaryDirectory() as temp:
            ordered = Path(temp) / "events.jsonl"
            with ordered.open("w", encoding="utf-8") as stream:
                for seq, (actor, template, team, slot) in enumerate(registrations):
                    body = bytearray(746)
                    struct.pack_into(">IIII", body, 0, template, 0, actor, team)
                    body[745] = slot
                    stream.write(json.dumps(dict(opcode="0x03F3", sequence=seq, chunk=0,
                                                 seconds=0, body_hex=body.hex())) + "\n")
            return extract_roster(ordered, status)

    def test_orders_scene_slots_and_keeps_source_hero_templates(self):
        rows = [(1519, 242, 2, 21), (1516, 257, 1, 18), (1517, 267, 2, 19),
                (1500, 268, 1, 16), (1518, 254, 2, 20), (1515, 281, 1, 17)]
        roster = self.extract(rows)
        self.assertEqual([row["template"] for row in roster], [268, 281, 257, 267, 254, 242])
        self.assertEqual([row["actor"] for row in roster], [1500, 1515, 1516, 1517, 1518, 1519])

    def test_rejects_ambiguous_same_team_template(self):
        rows = [(1500, 268, 1, 16), (1515, 281, 1, 17), (1516, 281, 1, 18),
                (1517, 267, 2, 19), (1518, 254, 2, 20), (1519, 242, 2, 21)]
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            self.extract(rows)


if __name__ == "__main__":
    unittest.main()
