"""Wire deadlines and connection boundaries in delivered buff histories."""

from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from verify_buff_updates import Status, audit_path, main


def frame(time, opcode, body):
    return struct.pack(">fIH", time, len(body) + 2, opcode) + body


def grant(time, duration=1, *, target=1500, source=2007, handle=10001, definition=35):
    body = struct.pack(">IIeIH", target, source, duration, handle, definition)
    return frame(time, 0x043E, body)


def refresh(time, duration=1, *, target=1500, handle=10001):
    return frame(time, 0x0441, struct.pack(">IIf", target, handle, duration))


def stack(time, *, op=0x0443):
    return frame(time, op, struct.pack(">III2x", 1500, 10001, 2))


def prefix(time, *effects):
    return b"".join(
        (
            frame(time, 0x03EE, bytes(216)),
            frame(time, 0x03E9, bytes(101)),
            frame(time, 0x046F, bytes(69)),
            *effects,
            frame(time, 0x0470, bytes(1)),
        )
    )


class BuffUpdateTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def chunk(self, name, *frames):
        path = self.root / name
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_bytes(b"".join(frames))
        return path

    def statuses(self, *frames):
        audit = audit_path(self.chunk("live.vgr", *frames))
        return [event.status for event in audit.updates]

    def test_crystal_slow_cannot_be_recreated_by_a_late_update(self):
        # Solo very_easy, chunk 92 #1854 and #2435. The next 0415
        # came at +1s, but the first 0441 was sent only at +2s.
        live = bytes.fromhex("000005dc000007d73c00004001060023000000000000")
        update = bytes.fromhex("000005dc004001063f8000000000")
        path = self.chunk(
            "00000092.vgr",
            frame(925.75, 0x043E, live),
            frame(927.75, 0x0441, update),
            frame(927.8, 0x0441, update),
            frame(928.75, 0x043E, live),
            frame(929.75, 0x0441, update),
            frame(930.25, 0x0441, update),
        )
        audit = audit_path(path)
        self.assertEqual(
            [u.status for u in audit.updates],
            [
                Status.OVERDUE,
                Status.OVERDUE,
                Status.EXACT,
                Status.ACTIVE,
            ],
        )
        self.assertEqual(len(audit.issues), 2)
        first = audit.issues[0]
        self.assertEqual(
            (
                first.target,
                first.instance,
                first.grant.source,
                first.grant.definition,
                first.grant.deadline,
            ),
            (1500, 0x400106, 2007, 35, 926.75),
        )
        self.assertEqual(first.grant.at.index, 0)
        self.assertEqual(first.at.index, 1)
        with redirect_stdout(StringIO()):
            self.assertEqual(main([str(path)]), 1)

    def test_round_trip_clocks_preserve_fractions_and_do_not_renew_on_stack_changes(
        self,
    ):
        self.assertEqual(
            self.statuses(
                grant(849.7, 0.3),
                refresh(850.0, 0.3),
                stack(850.25),
                stack(850.3, op=0x0447),
                stack(850.35),
            ),
            [Status.EXACT, Status.ACTIVE, Status.EXACT, Status.OVERDUE],
        )
        truncated = bytes.fromhex("000005dc000007d73999000027110016")
        self.assertEqual(
            self.statuses(
                frame(20, 0x043E, truncated),
                refresh(20.7, 0.12),
                stack(20.8),
                stack(20.85),
            ),
            [Status.EXACT, Status.ACTIVE, Status.OVERDUE],
        )
        # Official ARAL 07 #8268. This 0.119995s stun is not a tick count.
        fractional = bytes.fromhex("000005df000005de2fae0000119a0016000000000000")
        self.assertEqual(
            self.statuses(
                frame(5, 0x043E, fractional), refresh(5.1, target=1503, handle=0x119A)
            ),
            [Status.ACTIVE],
        )

    def test_unknown_key_remains_unbound_until_an_explicit_grant(self):
        self.assertEqual(
            self.statuses(
                grant(0, handle=10002),
                grant(0, target=1501),
                refresh(0.5),
                stack(0.7),
                grant(0.8),
                refresh(0.9),
            ),
            [Status.UNKNOWN, Status.UNKNOWN, Status.ACTIVE],
        )

    def test_removal_and_actor_lifetimes_only_affect_the_original_handle(self):
        for opcode, body in [
            (0x0445, struct.pack(">II", 1500, 10001)),
            (0x0446, struct.pack(">II6x", 1500, 10001)),
            (0x040B, struct.pack(">I2x", 1500)),
            (0x0430, struct.pack(">II6x", 1500, 1501)),
        ]:
            with self.subTest(op=opcode):
                self.assertEqual(
                    self.statuses(
                        grant(0),
                        frame(0.1, opcode, body),
                        refresh(0.2),
                        grant(0.3, source=1502),
                        refresh(0.4),
                    ),
                    [Status.RETIRED, Status.ACTIVE],
                )
        death = frame(1, 0x0430, struct.pack(">II6x", 1500, 1501))
        self.assertEqual(
            self.statuses(
                grant(0, 80, definition=684, source=1500),
                grant(0, -1, definition=305, source=1500, handle=10002),
                death,
                refresh(2),
                refresh(2, handle=10002),
            ),
            [Status.ACTIVE, Status.PERMANENT],
        )

    def test_checkpoint_seeds_seek_without_extending_continuous_delivery(self):
        self.chunk("00000000.vgr", prefix(0), grant(9), grant(9, 3, handle=10002))
        self.chunk(
            "00000001.vgr",
            prefix(10, grant(10, 2)),
            refresh(10.1),
            refresh(10.1, handle=10002),
        )
        audit = audit_path(self.root)
        self.assertEqual((audit.checkpoints, audit.rejoins, audit.gaps), (1, 0, 0))
        self.assertEqual(
            [(u.status, u.seek) for u in audit.updates],
            [
                (Status.OVERDUE, Status.ACTIVE),
                (Status.ACTIVE, Status.UNKNOWN),
            ],
        )

    def test_zero_duration_and_empty_magazine_are_terminal_even_on_same_tick(self):
        self.assertEqual(
            self.statuses(grant(2), refresh(2.5, 0), refresh(2.5)),
            [Status.ACTIVE, Status.RETIRED],
        )
        clip = struct.pack(">IIeIHH4I", 1500, 1500, -1, 10001, 1204, 12, 0, 0, 0, 0)
        last = frame(2, 0x0443, struct.pack(">III", 1500, 10001, 0))
        self.assertEqual(
            self.statuses(frame(1, 0x043F, clip), last, stack(2)),
            [Status.PERMANENT, Status.RETIRED],
        )

    def test_adjacent_partial_reconnect_is_not_a_seek_boundary(self):
        self.chunk("00000049.vgr", grant(499, 25))
        self.chunk("00000050.vgr.partial", prefix(503.6), refresh(504))
        audit = audit_path(self.root)
        self.assertEqual((audit.checkpoints, audit.rejoins, audit.gaps), (0, 1, 0))
        self.assertEqual([u.status for u in audit.updates], [Status.UNKNOWN])

    def test_rejoin_partial_seed_and_gap_do_not_borrow_old_grants(self):
        self.chunk(
            "00000050.vgr.partial",
            prefix(503.6, grant(503.6, 25)),
            refresh(504, 20),
            frame(505, 0x046F, bytes(69)),
            refresh(505.1),
            grant(505.2, 20),
            stack(505.3),
        )
        self.chunk("00000052.vgr", prefix(520), refresh(520))
        audit = audit_path(self.root)
        self.assertEqual((audit.checkpoints, audit.rejoins, audit.gaps), (0, 1, 1))
        self.assertEqual(
            [u.status for u in audit.updates],
            [
                Status.ACTIVE,
                Status.UNKNOWN,
                Status.ACTIVE,
                Status.UNKNOWN,
            ],
        )
        self.assertFalse(audit.issues)

    def test_an_extended_ammo_increment_has_no_numeric_deadline(self):
        body = struct.pack(">IIHIHH4I", 1500, 1500, 0x7C00, 10001, 1204, 6, 0, 0, 0, 0)
        self.assertEqual(
            self.statuses(frame(0, 0x043F, body), stack(15)), [Status.PERMANENT]
        )
        for bad in [body[:-1] + b"\x01", body[:15] + b"\x01" + body[16:]]:
            with self.assertRaises(ValueError):
                self.statuses(frame(0, 0x043F, bad))

    def test_invalid_frames_and_clocks_do_not_report_false_success(self):
        for bad in [
            b"",
            refresh(1)[:-1],
            refresh(1) + b"\x01",
            refresh(float("nan")),
            refresh(1, float("inf")),
            grant(0, float("nan")),
            grant(2) + stack(1),
            frame(0, 0x0443, bytes(13) + b"\x01"),
            frame(1, 0x0445, bytes(9)),
        ]:
            with self.subTest(data=bad), self.assertRaises(ValueError):
                self.statuses(bad)

    def test_suite_keeps_seats_separate_and_counts_only_live_mutations(self):
        directory = "aral/match/"
        self.chunk(directory + "replay_manifest.json")
        self.chunk(directory + "live.vgr", grant(0), refresh(1))
        self.chunk(directory + "outcome-seats/1501.vgr", refresh(3))
        out = StringIO()
        with redirect_stdout(out):
            self.assertEqual(main(["--suite", str(self.root)]), 0)
        self.assertIn("'unknown': 1", out.getvalue())
        self.assertIn("'exact': 1", out.getvalue())


if __name__ == "__main__":
    unittest.main()
