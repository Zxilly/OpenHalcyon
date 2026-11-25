import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from opening_talents import extract, write_plan_bundle


class OpeningTalentTests(unittest.TestCase):
    def test_only_live_equip_with_matching_owner_receipt_is_used(self):
        actor = 1501
        equip = struct.pack(">IBB", actor, 0, 1)
        buff = struct.pack(">IIHIH", actor, actor, 0xBC00, 5, 680)
        other = struct.pack(">IIHIH", actor + 1, actor + 1, 0xBC00, 5, 680)

        def row(seq, tick, chunk, opcode, body=b"", name=None):
            return dict(sequence=seq, seconds=tick, chunk=chunk,
                        opcode=opcode, body_hex=body.hex(), name=name)

        rows = [
            row(0, 2.0, 0, "0x03F0", name="StartMatch"),
            row(1, 10.0, 1, "0x0481", equip),
            row(2, 10.0, 1, "0x043F", buff),
            row(3, 10.1, 1, "0x0481", equip),
            row(4, 10.1, 1, "0x043F", other),
            row(5, 10.2, 1, "0x0481", equip),
            row(6, 10.2, 1, "0x043F", buff),
        ]
        with TemporaryDirectory() as temp:
            path = Path(temp) / "ordered.jsonl"
            path.write_text("".join(json.dumps(entry) + "\n" for entry in rows))
            accepted, omitted = extract(path, [{"actor": actor, "template": 267}])
        self.assertEqual(omitted, [3])
        self.assertEqual(accepted, [dict(sequence=5, buff_sequence=6, seconds=10.2,
                                         actor=actor, template=267, seat=0,
                                         selection=0, level=1, buff=680)])

    def test_receipt_collision_keeps_earlier_result_and_no_half_plan(self):
        with TemporaryDirectory() as temp:
            output = Path(temp) / "plan.tsv"
            receipt = output.with_suffix(".talents.json")
            receipt.write_text("preserve earlier evidence")
            with self.assertRaises(FileExistsError):
                write_plan_bundle(output, b"a plan", {})
            self.assertFalse(output.exists())
            self.assertEqual(receipt.read_text(), "preserve earlier evidence")


if __name__ == "__main__":
    unittest.main()
