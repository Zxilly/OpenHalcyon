import unittest
from pathlib import Path
from unittest.mock import patch

from protocol_codecs import Batch, Row
from run_protocol_parity import REFERENCES, Scan
from test_protocol_parity import frame, profile


def result(**changes):
    values = dict(
        opcode=0x046D,
        width=3,
        rebuilt=1,
        rebuilt_bytes=1,
        decoded_only=0,
        opaque=0,
        failures=0,
        first_failure=None,
    )
    values.update(changes)
    return values


class CodecTests(unittest.TestCase):
    def test_short_previews_keep_their_size_and_never_enter_the_codec(self):
        batch = Batch()
        batch.push(1, 0x46D, 8, b"\x04")
        batch.push(2, 0x46D, 3, b"\x05")
        self.assertEqual(batch.data, b"\x00\x03\x04\x6d\x05")
        done, short = batch.rows("one", [result()])
        self.assertEqual(done.rebuilt_bytes, 1)
        self.assertEqual(short.width, 8)
        self.assertEqual((short.short_previews, short.rebuilt, short.failed), (1, 0, 0))

    def test_first_failure_uses_the_original_zero_based_record_number(self):
        batch = Batch()
        batch.push(15, 0x46D, 3, b"\x05")
        batch.push(16, 0x46F, 72, bytes(46))
        batch.push(17, 0x46D, 3, b"\x06")
        row = result(failures=1, first_failure=dict(stage="rebuild", ordinal=1))
        failed, _ = batch.rows("example", [row])
        self.assertEqual(
            (failed.records, failed.first_record, failed.stage), (2, 17, "rebuild")
        )

    def test_reject_omitted_duplicate_extra_and_overcounted_results(self):
        batch = Batch()
        batch.push(0, 0x46D, 3, b"\x00")
        for results in [
            [],
            [result(), result()],
            [result(width=4)],
            [result(rebuilt_bytes=2)],
            [result(opaque=1)],
            [result(rebuilt=0, rebuilt_bytes=0, failures=1)],
        ]:
            with self.subTest(results=results), self.assertRaises(ValueError):
                batch.rows("example", results)

    def test_unknown_local_bodies_are_listed_and_lost_original_support_fails(self):
        scan = Scan(Path("."))
        scan.binaries = dict(codec_matrix=Path("example"))
        label = next(iter(REFERENCES))
        with patch.object(Batch, "inspect") as inspect:
            for name in [label, "medium"]:
                inspect.return_value = [
                    Row(name, "7777", 6, 1, 0, 0, 0, 0, 1, 0, "", "")
                ]
                scan.audit_codec(name, Batch())
        self.assertIn("missing typed rebuild", scan.checks[f"codec/{label}"])
        self.assertEqual(scan.checks["codec/medium"], "ok")
        self.assertEqual(len(scan.codec_rows), 2)

    def test_fast_path_matches_the_reference_digest_and_omits_prelude(self):
        ops = [frame(0x46D, b"\x05")]
        batch = Batch()
        quick = profile(ops, preview=True, codec=batch, layout_only=True)
        normal = profile(ops, preview=True)
        self.assertEqual(
            (quick.digest, quick.slots, quick.shapes),
            (normal.digest, normal.slots, normal.shapes),
        )
        self.assertEqual(sum(batch.complete.values()) + sum(batch.short.values()), 3)
        self.assertEqual(list(batch.indices), [3])
        self.assertFalse(quick.transitions)
