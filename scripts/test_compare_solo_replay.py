from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from compare_solo_replay import Stream, read_stream, report


def opening(base):
    rows = [(0, 0, 0x3EE, bytes(216))] * 10
    mode = b"*GameMode_5v5_SoloBots*".ljust(64, b"\0")
    settings = base.to_bytes(4, "big") + bytes(28) + mode + bytes(4) + b"\x01"
    rows += [
        (0, 0, 0x3E9, settings),
        (0, 0, 0x46F, mode + bytes(4) + b"\x01"),
        (0, 0, 0x470, b"\0"),
    ]
    rows += [(0, 0, 0x3EE, bytes(222))] * 10
    for slot in range(14, 24):
        template = 397 if slot in (17, 21) else slot
        body = bytearray(750)
        struct.pack_into(
            ">IIII", body, 0, template, 0, base + slot, 1 if slot < 19 else 2
        )
        body[745] = slot
        rows.append((0, 0, 0x3F3, bytes(body)))
    rows += [(0, 0, op, bytes(6)) for op in [0x46E, 0x471, 0x470, 0x46D, 0x470, 0x3EF]]
    return rows


def barrier(actor):
    return (0, 0, 0x43E, struct.pack(">IIeIH6x", actor, actor, 2.0, 9527, 858))


def checkpoint(base, life, visibility):
    rows = opening(base)
    checkpoint_rows = rows[:12]
    for _, _, op, body in rows:
        if op != 0x03F3:
            continue
        hero = bytearray(body[:746])
        state = life if hero[745] == 22 else 0
        struct.pack_into(">f", hero, 42, 0.0 if state else 697.0)
        struct.pack_into(">If", hero, 330, state, 1.609 if state else -1.0)
        if hero[745] == 22:
            hero[713:737] = visibility
        checkpoint_rows.append((1, 0, op, bytes(hero)))
    return checkpoint_rows + rows[12:13]


class SoloComparison(unittest.TestCase):
    def test_checkpoints_rebuild_live_visibility_and_both_death_phases(self):
        stream = Stream()
        # c65272bb actor 1522. Rows 0 and 7 and both mask bytes must survive
        # independently of the two team rows, even through death.
        visibility = bytearray(24)
        visibility[0::8] = bytes([3, 2, 0])
        visibility[7::8] = bytes([5, 0, 4])
        stream.chunk(
            opening(1500)
            + [
                (0, 0, 0x042B, struct.pack(">IBBBB6x", 1522, 0, 3, 2, 0)),
                (0, 0, 0x042B, struct.pack(">IBBBB6x", 1522, 7, 5, 0, 4)),
                (0, 0, 0x0430, bytes.fromhex("000005f2000005eb000000000000")),
            ],
            True,
        )
        self.assertFalse(stream.heroes.valid())
        stream.chunk(
            checkpoint(1500, 1, visibility)
            + [(1, 0, 0x0431, bytes.fromhex("000005f20000"))],
            False,
        )
        stream.chunk(
            checkpoint(1500, 2, visibility)
            + [(2, 0, 0x0432, struct.pack(">I18x", 1522))],
            False,
        )
        stream.chunk(checkpoint(1500, 0, visibility), False)
        self.assertTrue(stream.heroes.valid())
        self.assertEqual((stream.heroes.present, stream.heroes.dead), (30, 2))
        self.assertIn("| Reference | 3 | 30 / 30 | 2 | none |", report(stream, stream))

    def test_checkpoint_mismatch_does_not_reset_live_state(self):
        stream = Stream()
        stream.chunk(opening(1500), True)
        rows = checkpoint(1500, 1, bytes(range(24)))
        rows[12] = rows[13]  # missing and duplicate slots
        rows.insert(-1, (1, 0, 0x042B, struct.pack(">IBBBB", 1522, 0, 3, 2, 0)))
        stream.chunk(rows, False)
        stream.chunk(checkpoint(1500, 0, bytes(24)), False)
        self.assertFalse(stream.heroes.valid())
        self.assertEqual(
            stream.heroes.errors,
            {
                "missing declaration": 1,
                "unexpected declaration": 1,
                "visibility": 1,
                "death state": 1,
                "HP or respawn time": 1,
                "extra 042B": 1,
            },
        )

    def test_income_records_separate_effects_in_one_flush_without_inventing_ticks(self):
        def income(actor=1518, mode=0):
            return 0, 1.0, 0x041D, struct.pack(">IfBB4x", actor, 0.3, 6, mode)

        def mark(definition, t=1.0, target=80):
            return (
                0,
                t,
                0x043F,
                struct.pack(">IIeIHH20x", target, 1518, 0.4, 9021, definition, 1),
            )

        def hit(word):
            return 0, 1.0, 0x041E, struct.pack(">IIfHBB6x", 80, 1518, -1.0, word, 1, 0)

        a, b = Stream(), Stream()
        for stream in (a, b):
            stream.chunk(opening(1500), True)
            stream.roster[18] = (413, 1518)
        for _, t, op, body in [
            income(),
            hit(5),
            mark(961),
            mark(962),
            income(),
            income(),
            income(),
            mark(962),
            income(1518, 1),
            income(9999),
            income(),
            income(),
            mark(963),
            hit(1),
        ]:
            a.last_time = t
            a.event(op, body)
        for _, t, op, body in [
            mark(961),
            mark(962),
            mark(962, 1.3),
            mark(963, 1.5, 81),  # other target
            mark(961, 2),
            mark(962, 2),
            mark(962, 2.3),
            mark(963, 2.5),
        ]:
            b.last_time = t
            b.event(op, body)
        self.assertEqual(a.chains.increments, {(3, 5): 1})
        self.assertEqual(a.chains.intervals, {(0, 0): 1})
        self.assertEqual(b.chains.intervals, {(300, 500): 1})
        self.assertEqual(b.chains.increments, {(0, 0): 1})
        text = report(a, b)
        self.assertIn("Shared 0 of 1 reference sequences", text)
        self.assertIn("none | — | 5 |", text)
        self.assertIn("Candidate | 1 | (300, 500) | 1", text)
        a.event(*income(1521)[2:])
        self.assertNotIn("none | — | 5 |", report(a, b))

    def test_compact_settings_do_not_inherit_live_picks_or_change_viewer(self):
        for row, offset in [(10, 8), (10, 12), (10, 96), (10, 100), (11, 0), (11, 68)]:
            rows = opening(1500)
            chunk, t, op, raw = rows[row]
            body = bytearray(raw)
            body[offset] ^= 1
            rows[row] = chunk, t, op, body
            with self.assertRaisesRegex(ValueError, "compact Solo"):
                Stream().chunk(rows, True)
        stream = Stream()
        stream.chunk(opening(1500), True)
        with self.assertRaisesRegex(ValueError, "compact Solo"):
            stream.chunk(opening(1300)[:13], False)

    def test_hits_and_timers_distinguish_missing_components_and_modes(self):
        # c65272bb: Baron 83.248 s, Inara 35.020 s, Stormguard 48.629 s.
        stream = Stream()
        stream.chunk(opening(1500), True)
        for raw in [
            "000005ee000005f3c20e000000050000000000000000",
            "000025eb000005f3c1ff999900410000000000000000",
            "00002592000005f3c1ff999900410000000000000000",
        ]:
            stream.event(0x41E, bytes.fromhex(raw))
        self.assertEqual(
            stream.events[23], {"041E/-/0005/0/0": 1, "041E/-/0041/0/0": 2}
        )
        for value, word, school in [(-7.2, 74, 0), (-100, 66, 1), (100, 66, 1)]:
            stream.event(
                0x41E, struct.pack(">IIfHBB6x", 1522, 1515, value, word, school, 0)
            )
        self.assertEqual(
            set(stream.events[15]),
            {"041E/-/004A/0/0", "041E/-/0042/1/0", "041E/+/0042/1/0"},
        )
        for op, mode in [(0x428, 1), (0x428, 0), (0x429, 1)]:
            stream.event(
                op, bytes.fromhex("000005eddb16194940c00000") + bytes([mode, 0])
            )
        self.assertEqual(
            set(stream.events[17]),
            {"0428/DB161949/1", "0428/DB161949/0", "0429/DB161949/1"},
        )
        with self.assertRaisesRegex(ValueError, "non-finite"):
            stream.event(
                0x41E, struct.pack(">IIfHBB6x", 1522, 1515, float("nan"), 66, 1, 0)
            )

    def test_opposing_tonys_and_local_ids(self):
        a, b = Stream(), Stream()
        a.chunk(opening(1500) + [barrier(1517)], True)
        b.chunk(opening(1300) + [barrier(1321)], True)
        rows = report(a, b).splitlines()
        self.assertIn("| 17 | Tony | 0 / 1 | 043E/858/self | none |", rows)
        self.assertIn("| 21 | Tony | 0 / 0 | none | 043E/858/self |", rows)
        b.roster[21] = (265, 1321)
        with self.assertRaisesRegex(ValueError, "mismatched hero"):
            report(a, b)

    def test_same_target_damage_order_keeps_multiplicity_and_separates_timestamps(self):
        def hit(timestamp, target, source, word, school, damage=-1):
            body = struct.pack(">IIfHBB6x", target, source, damage, word, school, 0)
            return 0, timestamp, 0x41E, body

        a, b = Stream(), Stream()
        a.chunk(
            opening(1500)
            + [
                hit(1, 80, 1517, 15, 0),
                hit(1, 81, 1517, 5, 0),
                hit(1, 80, 1517, 5, 0, 1),
                hit(1, 80, 1521, 5, 0),
                hit(1, 80, 1517, 1, 2),
                hit(2, 80, 1517, 15, 0),
            ],
            True,
        )
        b.chunk(
            opening(1300)
            + [
                hit(7, 22, 1317, 1, 2),
                hit(7, 22, 1317, 15, 0),
                hit(8, 22, 1317, 15, 0),
                hit(8, 22, 1317, 15, 0),
            ],
            True,
        )
        self.assertEqual(a.damage_sequences(), {(17, ((15, 0, 0), (1, 2, 0))): 1})
        self.assertEqual(len(b.damage_sequences()), 2)
        self.assertIn("Shared 0 of 1 reference sequences", report(a, b))
        b.chunk(
            [(1, 9, op, body) for _, _, op, body in opening(1300)[:13]]
            + [hit(9, 22, 1317, 15, 0), hit(9, 22, 1317, 1, 2)],
            False,
        )
        self.assertIn("Shared 1 of 1 reference sequences", report(a, b))

    def test_cross_tick_diagnostic_never_upgrades_a_missing_exact_sequence(self):
        def hit(t, target, word):
            return (
                0,
                t,
                0x41E,
                struct.pack(">IIfHBB6x", target, 1523, -1.0, word, int(word == 74), 0),
            )

        a, b = Stream(), Stream()
        a.chunk(
            opening(1500) + [hit(1, 23, 5), hit(1.35, 24, 74), hit(1.35, 24, 65)], True
        )
        b.chunk(
            opening(1500)
            + [
                hit(1, 10, 74),
                hit(1.01, 11, 65),  # different targets
                hit(2, 12, 74),
                hit(2.01, 12, 5),
                hit(2.02, 12, 65),  # intervening damage
                hit(3, 13, 74),
                hit(3.3, 13, 65),
                hit(4, 14, 74),
                hit(4.05, 14, 65),
            ],
            True,
        )
        result = report(a, b)
        self.assertIn("Shared 0 of 1 reference sequences", result)
        self.assertIn("1.350 s | 350.0 ms | 50.0 ms | 4.000 s, actor 14", result)

    def test_checkpoint_never_supplies_live_evidence(self):
        stream = Stream()
        stream.chunk(opening(1500), True)
        rows = opening(1500)[:13]
        rows.insert(
            -1, (1, 0, 0x43F, struct.pack(">IIeIHH16x", 1517, 1517, 1.0, 9527, 858, 1))
        )
        stream.chunk(rows, False)
        self.assertEqual(stream.checkpoint[0x43F, 34], 1)
        self.assertFalse(stream.events[17])

    def test_bad_boundaries_and_truncated_records_fail(self):
        rows = opening(1500)
        for bad in (rows[:12], rows[:-1], rows + [(0, 0, 0x3F8, bytes(9))]):
            with self.assertRaises(ValueError):
                Stream().chunk(bad, True)
        with TemporaryDirectory() as root:
            path = Path(root) / "0.vgr"
            path.write_bytes(
                b"".join(
                    struct.pack(">fIH", t, len(body) + 2, op) + body
                    for _, t, op, body in rows
                )
                + b"\x00"
            )
            with self.assertRaisesRegex(ValueError, "incomplete VGR"):
                read_stream(path)
