"""Independent packet fixtures for ARAL stun evidence."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_hero_event_report import Preview, preview, write_preview
from verify_aral_stun import attack_limits, verify


def grant(item, handle, actor=1500):
    return 0x043D, struct.pack(">III2x", actor, item, handle)


def activated(handle):
    return 0x044C, struct.pack(">II14x", 1500, handle)


def cancel(reference, tail=b"\0\0"):
    return 0x043C, struct.pack(">II", 1500, reference) + tail + bytes(4)


def group(*handles, cleanup=False):
    frames = [
        (0x043E, struct.pack(">IIeIH6x", 1500, 1502, 0.7, 5113, 22)),
        (0x042E, struct.pack(">Iff2x", 1500, -10.0, 11.0)),
    ]
    if cleanup:
        frames.extend(
            (op, struct.pack(">I10x", 1500)) for op in (0x0445, 0x0445, 0x0428)
        )
    # Amael and the captured cleanup case use selectors 0 through 10.
    frames.extend(cancel(i) for i in range(11))
    frames.extend(cancel(i, b"\0\1") for i in handles)
    return frames


def check(*matches):
    with TemporaryDirectory() as directory:
        paths = []
        for match in matches:
            entries = preview(925)[:7]
            for opcode, body in match:
                entries.append(Preview.encode(len(entries), opcode, body))
            path = Path(directory) / f"{len(paths)}.jsonl"
            write_preview(path, entries)
            paths.append(path)
        return verify(paths)


class StunTests(unittest.TestCase):
    def test_typed_swings_keep_the_full_cancel_range(self):
        limits = attack_limits()
        self.assertEqual(len(limits), 61)
        self.assertEqual(limits[273], 16)
        self.assertEqual(limits[436], 13)

    def test_current_active_handles_include_upgrades_and_skip_stack_sentinel(self):
        audit = check(
            [
                grant(457, 2000),
                activated(2000),
                grant(459, 2001),
                grant(477, 2002),
                activated(2002),
                *group(2000, 2002),
                (0x044B, struct.pack(">IIH4x", 1500, 2002, 1)),
                grant(478, 2010),
                grant(478, 0xFFFFFFFF),
                *group(2000, 2010, cleanup=True),
                activated(2010),
            ]
        )
        self.assertEqual(audit.issues, [])
        self.assertEqual([b.items for b in audit.blocks], [[2000, 2002], [2000, 2010]])
        self.assertEqual([b.cleanup for b in audit.blocks], [False, True])

    def test_missing_wrong_actor_removed_and_passive_items_fail(self):
        starter = [grant(457, 2000), activated(2000)]
        for extra, handles, expected in [
            ([grant(477, 2002), activated(2002)], [2000], "missing active"),
            ([grant(477, 2002, 1501)], [2000, 2002], "ungranted"),
            (
                [grant(477, 2002), (0x044B, struct.pack(">IIH4x", 1500, 2002, 1))],
                [2000, 2002],
                "removed",
            ),
            ([grant(459, 2002)], [2000, 2002], "no activation evidence"),
            ([], [2000, 2000], "increasing"),
            ([], [], "increasing"),
        ]:
            with self.subTest(expected=expected):
                audit = check(starter + extra + group(*handles))
                self.assertTrue(any(expected in issue for issue in audit.issues))

    def test_bad_flags_padding_prefix_and_incomplete_groups_are_detected(self):
        for index, bad, expected in [
            (3, cancel(2), "selectors"),
            (3, cancel(1, b"\0\1"), "flags"),
            (-1, cancel(2000, b"\1\0"), "flags"),
            (-1, (0x043C, cancel(2000, b"\0\1")[1][:-1] + b"\1"), "padding"),
            (2, (0x0424, bytes(6)), "selectors"),
            (1, (0x042E, struct.pack(">I10x", 1501)), "outside"),
        ]:
            with self.subTest(index=index, expected=expected):
                frames = group(2000)
                frames[index] = bad
                audit = check([grant(457, 2000), activated(2000), *frames])
                self.assertTrue(any(expected in issue for issue in audit.issues))
        with self.assertRaisesRegex(ValueError, "043C"):
            check([(0x043C, bytes(10))])

    def test_missing_correction_and_unrelated_short_cancels_are_not_groups(self):
        audit = check(
            [group()[0], (0x041E, bytes(22)), cancel(0), cancel(3), cancel(1)]
        )
        self.assertFalse(audit.issues)
        self.assertFalse(audit.blocks)
        self.assertEqual(audit.unpaired, {925: 1})

    def test_match_local_grants_but_shared_item_activation_evidence(self):
        audit = check([grant(457, 2000), activated(2000)], group(2000))
        self.assertIn("ungranted", audit.issues[0])
        audit = check([grant(457, 2000)], [activated(2000)])
        self.assertIn("activation without grant", audit.issues[0])
        audit = check(
            [grant(457, 2000), activated(2000)], [grant(457, 2000), *group(2000)]
        )
        self.assertFalse(audit.issues)


if __name__ == "__main__":
    unittest.main()
