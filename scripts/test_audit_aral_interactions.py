from contextlib import redirect_stdout
from io import StringIO
from itertools import combinations_with_replacement, product
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from audit_aral_interactions import Selection, audit, bounds, main


def saw_rows():
    # ARAL 06, actor 1505. Preserve all 57 negative arrival times to
    # 10 microseconds and use the impact prefix from #3853 for each hit.
    # The other five players' rates are omitted in this projection.
    report = bytearray(1614)
    struct.pack_into(">6I", report, 0, *range(1500, 1506))
    report[64:70] = bytes([1, 2, 1, 1, 2, 2])
    report[724:728] = bytes.fromhex("40f5d942")
    rows = [
        (0.0, 0x046F, b"*GameMode_Aral_Casual*".ljust(70, b"\0")),
        (0.0, 0x03EF, bytes(6)),
        (69.03538, 0x0430, bytes.fromhex("000005e1000005dc000000000000")),
        (69.03538, 0x0433, bytes.fromhex("000005e1416cb3a7000000000000")),
        (72.16847, 0x0433, bytes.fromhex("000005e1413a820e000000000000")),
        (
            83.90615,
            0x0432,
            bytes.fromhex("000005e142a670a43fc000003f3851ec000000000000"),
        ),
        (149.30002, 0x0452, bytes(6)),
        (155.37154, 0x048D, report),
    ]
    hit = bytes.fromhex("00000f32000005e1c2d8000000050000000000000000")
    for t in (
        36.78424,
        36.78424,
        37.77399,
        37.77399,
        38.72948,
        39.45285,
        40.19049,
        41.64198,
        42.06436,
        43.74004,
        44.26758,
        49.74060,
        58.78907,
        60.64715,
        61.59874,
        63.78826,
        64.31481,
        64.31481,
        64.42075,
        65.85011,
        66.34530,
        66.94123,
        67.53995,
        68.05054,
        68.43953,
        68.83908,
        149.20148,
        149.50119,
        149.50119,
        149.80453,
        150.10593,
        150.20322,
        150.50583,
        150.61893,
        150.81135,
        151.11784,
        151.52852,
        151.74042,
        151.84657,
        152.04842,
        152.16245,
        152.46973,
        152.60013,
        152.67951,
        152.78653,
        153.20950,
        153.30630,
        153.62776,
        153.62776,
        153.93225,
        153.93225,
        154.14411,
        154.14411,
        154.67891,
        154.67891,
        155.01348,
        155.01348,
    ):
        rows.append((t, 0x041E, hit))
    return sorted(rows, key=lambda row: row[0])


class Interactions(unittest.TestCase):
    def test_vgr_precision_changes_a_one_second_boundary(self):
        # ARAL 00 #80673 and #80854, seconds after 03EF.
        arrivals = [391.3717029094696, 392.3716950416565]
        vgr = struct.unpack(">2f", bytes.fromhex("43c3af9443c42f94"))
        self.assertEqual(bounds(arrivals, 0), (1, 1))
        self.assertEqual(bounds(vgr, 0), (2, 2))
        self.assertEqual(bounds(arrivals, 1), (1, 2))
        self.assertEqual(bounds(vgr, 1), (1, 2))

    def test_saw_has_five_counted_hits_after_shatter(self):
        rows = saw_rows()
        # A delivery can continue past 048D. Such hits cannot affect its rate.
        player = audit([*rows, (157, 0x041E, rows[2][2])])[-1]
        all_hits = player.times(Selection.DAMAGE)
        early = player.times(Selection.BEFORE_SHATTER)
        self.assertEqual((player.actor, player.expected), (1505, 18))
        self.assertEqual((len(all_hits), len(early)), (57, 27))
        self.assertEqual(bounds(all_hits, 20), (18, 18))
        self.assertEqual(bounds(early, 20), (13, 13))

    def test_separate_dead_source_and_positive_ally_events(self):
        rows = saw_rows()
        hit = rows[2][2]
        for target, source, amount in (
            (1504, 1505, 5),
            (1500, 1505, 5),
            (1505, 1505, 5),
            (1504, 1505, 0),
            (1505, 1505, -5),
            (1504, 7000, -5),
        ):
            rows.append((75, 0x041E, struct.pack(">IIf10x", target, source, amount)))
        rows.append((77, 0x041E, hit))
        player = audit(sorted(rows, key=lambda row: row[0]))[-1]
        self.assertEqual(len(player.times(Selection.ALIVE)), 57)
        self.assertEqual(len(player.times(Selection.DAMAGE)), 58)
        self.assertEqual(len(player.times(Selection.WITH_ALLIES)), 59)
        self.assertEqual(len(player.times(Selection.ALIVE_BEFORE_SHATTER)), 27)

    def test_extremes_agree_with_exhaustive_quarter_second_shifts(self):
        for arrivals in combinations_with_replacement(range(9), 4):
            counts = set()
            for times in product(*(range(t - 1, t + 2) for t in arrivals)):
                if times != tuple(sorted(times)):
                    continue
                count = 0
                last = -10
                for time in times:
                    if time - last >= 4:
                        last = time
                        count += 1
                counts.add(count)
            self.assertEqual(
                bounds([t / 4 for t in arrivals], 250), (min(counts), max(counts))
            )
        self.assertEqual(bounds([], 0), (0, 0))
        self.assertEqual(bounds([0, 0.99, 1, 2], 0), (3, 3))
        with self.assertRaisesRegex(ValueError, "decreasing"):
            bounds([2, 1], 0)
        with self.assertRaisesRegex(ValueError, "allowance"):
            bounds([0], -1)

    def test_vgr_requires_full_ordered_aral_delivery(self):
        rows = saw_rows()
        with self.assertRaisesRegex(ValueError, "scene"):
            audit(rows[1:])
        with self.assertRaisesRegex(ValueError, "048D"):
            audit(rows[:-1])
        with self.assertRaisesRegex(ValueError, "decreasing"):
            audit([*rows[:3], rows[1], *rows[3:]])
        with TemporaryDirectory() as folder:
            path = Path(folder) / "sample.vgr"
            path.write_bytes(
                b"".join(
                    struct.pack(">fIH", t, len(b) + 2, op) + b for t, op, b in rows
                )
            )
            out = StringIO()
            with redirect_stdout(out):
                main([str(path)])
            self.assertIn("Positive rates 1 implied events 18", out.getvalue())
            self.assertIn("damage-before-shatter predicted 13 exact 0", out.getvalue())


if __name__ == "__main__":
    unittest.main()
