"""Tests for the micro-trace extractor, using synthetic captures only."""

import contextlib
import io
import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import extract_micro_traces as traces

ACTOR = 0x5DC
OTHER = 0x5E1


def packet(opcode: int, actor: int, body: bytes) -> bytes:
    return struct.pack(">HI", opcode, actor) + body


def gold(actor: int, amount: float) -> bytes:
    return packet(traces.MODIFY_RESOURCE, actor, struct.pack(">fB", amount, traces.GOLD))


def level_up(actor: int, delta: int) -> bytes:
    return packet(traces.LEVEL_UP, actor, struct.pack(">I", delta))


def buff(actor: int, definition: int) -> bytes:
    return packet(traces.APPLY_BUFF_COMPACT, actor, bytes(10) + struct.pack(">H", definition))


class ExtractMicroTracesTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        opcodes = self.root / traces.OPCODES
        opcodes.parent.mkdir(parents=True)
        opcodes.write_bytes((traces.ROOT / traces.OPCODES).read_bytes())
        self.names = traces.opcode_names(self.root)
        self.capture = self.root / "synthetic.jsonl"

    def write(self, records):
        self.capture.write_text("".join(json.dumps(record) + "\n" for record in records), encoding="utf-8")

    def spec(self, **changes):
        values = {
            "id": "synthetic",
            "capture": self.capture.name,
            "rows": (1, 2),
            "actor": ACTOR,
            "opcodes": (traces.MODIFY_RESOURCE, traces.LEVEL_UP),
            "buffs": None,
            "forbidden": (),
        }
        values.update(changes)
        return traces.SLICES[0]._replace(**values)

    def run_main(self, spec, *arguments):
        output, errors = io.StringIO(), io.StringIO()
        with mock.patch.object(traces, "SLICES", (spec,)):
            with contextlib.redirect_stdout(output), contextlib.redirect_stderr(errors):
                code = traces.main([str(self.capture), "--repo-root", str(self.root), *arguments])
        return code, output.getvalue(), errors.getvalue()

    def test_both_capture_layouts_give_the_same_sequence(self):
        packets = [gold(ACTOR, 1.0), gold(ACTOR, -300.0), level_up(ACTOR, 1)]
        sequences = []
        for key in ("payload", "dec"):
            self.write({"dir": "S->C", key: data.hex(" ")} for data in packets)
            sequences.append(traces.expected_sequence(self.capture, self.spec(), self.names))
        self.assertEqual(sequences[0], sequences[1])
        self.assertEqual(
            [entry["matcher"] for entry in sequences[0]],
            [
                {"kind": "resource", "resource": traces.GOLD, "sign": -1, "exact_delta": -300.0},
                {"kind": "level_delta", "delta": 1},
            ],
        )

    def test_other_actors_client_packets_and_unlisted_buffs_are_skipped(self):
        self.write(
            [
                {"dir": "S->C", "payload": gold(OTHER, 5.0).hex()},
                {"dir": "C->S", "payload": gold(ACTOR, 5.0).hex()},
                {"dir": "S->C", "payload": buff(ACTOR, 7).hex()},
                {"dir": "S->C", "payload": buff(ACTOR, 259).hex()},
            ]
        )
        spec = self.spec(rows=(0, 3), opcodes=(traces.APPLY_BUFF_COMPACT,), buffs=(259,))
        sequence = traces.expected_sequence(self.capture, spec, self.names)
        self.assertEqual([entry["matcher"] for entry in sequence], [{"kind": "buff", "definition": 259}])

    def test_missing_opcode_and_short_capture_are_errors(self):
        self.write({"dir": "S->C", "payload": gold(ACTOR, 1.0).hex()} for _ in range(3))
        with self.assertRaisesRegex(traces.CaptureError, "0x0434"):
            traces.expected_sequence(self.capture, self.spec(), self.names)
        with self.assertRaisesRegex(traces.CaptureError, "ends before row 9"):
            traces.expected_sequence(self.capture, self.spec(rows=(1, 9)), self.names)
        code, _, errors = self.run_main(self.spec())
        self.assertEqual(code, 2)
        self.assertIn("0x0434", errors)

    def test_write_then_verify_and_detect_a_stale_fixture(self):
        self.write({"dir": "S->C", "payload": data.hex()} for data in [gold(ACTOR, 1.0)] * 2 + [level_up(ACTOR, 1)])
        self.assertEqual(self.run_main(self.spec())[0], 1)
        self.assertEqual(self.run_main(self.spec(), "--write")[0], 0)
        self.assertEqual(self.run_main(self.spec())[:2], (0, "ok synthetic.json\n"))
        fixture = self.root / traces.FIXTURES / "synthetic.json"
        fixture.write_text(fixture.read_text(encoding="utf-8") + "\n", encoding="utf-8")
        self.assertEqual(self.run_main(self.spec())[:2], (1, "STALE synthetic.json\n"))

    def test_checked_in_fixtures_cover_every_slice(self):
        fixtures = {path.stem for path in (traces.ROOT / traces.FIXTURES).glob("*.json")}
        self.assertEqual(fixtures, {spec.id for spec in traces.SLICES})


if __name__ == "__main__":
    unittest.main()
