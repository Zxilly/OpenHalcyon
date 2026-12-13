"""Independent packet fixtures for ARAL stun evidence."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_hero_event_report import Preview, frame, preview, write_preview
from verify_aral_stun import attack_limits, lane_groups, verify, verify_live


class LaneStuns(unittest.TestCase):
    def test_lane_cancels_require_a_position_and_matching_ordered_slots(self):
        target = 7881
        for template, count in [(287, 4), (288, 4), (289, 5)]:
            records = [
                (0x03F3, 752, struct.pack(">I4xI", 440, 1503)),
                (0x03F2, 124, struct.pack(">I4xI", template, target)),
                (0x043E, 24, struct.pack(">IIeIH6x", target, 1503, 0.5, 1000, 22)),
                (0x042E, 16, struct.pack(">Iff2x", target, -34.934, 3.581)),
                *((0x043C, 16, struct.pack(">II6x", target, i)) for i in range(count)),
            ]
            self.assertEqual(list(lane_groups(records)), [(440, template, count)])
            wrong_actor = (0x043C, 16, struct.pack(">II6x", 1503, count - 1))
            for bad in (
                records[:3] + records[4:],
                records[:-1],
                records[:-1] + [records[-2]],
                records[:-1] + [wrong_actor],
            ):
                with self.assertRaisesRegex(ValueError, "invalid lane stun"):
                    list(lane_groups(bad))
            destroyed = (0x040B, 8, struct.pack(">I2x", target))
            self.assertEqual(
                list(lane_groups(records[:2] + [destroyed] + records[2:])), []
            )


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


def live_intro():
    return [
        (0x046F, struct.pack(">64s6x", b"*GameMode_Aral_Casual*")),
        *(
            (0x03F3, struct.pack(">III738x", 925, 0, actor))
            for actor in range(1500, 1506)
        ),
    ]


def write_live(path, entries):
    path.write_bytes(b"".join(frame(op, body) for op, body in entries))


def append_tick(path, seconds, entries):
    with path.open("ab") as stream:
        for op, body in entries:
            stream.write(struct.pack(">fIH", seconds, len(body) + 2, op) + body)


class StunTests(unittest.TestCase):
    def test_live_file_and_room_match_the_preview_rules(self):
        matches = [
            [grant(457, 2000), activated(2000), *group(2000, cleanup=True)],
            [grant(457, 2003), *group(2003)],
        ]
        with TemporaryDirectory() as directory:
            rooms = [Path(directory) / str(i) for i in range(2)]
            for room, match in zip(rooms, matches):
                room.mkdir()
                write_live(room / "live.vgr", live_intro() + match)
            audit = verify_live([rooms[0], rooms[1] / "live.vgr"])
            self.assertEqual(audit, check(*matches))
            self.assertFalse(audit.issues)
            with self.assertRaisesRegex(ValueError, "duplicate"):
                verify_live([rooms[0], rooms[0] / "live.vgr"])

    def test_live_does_not_invent_corrections_or_explicit_grants(self):
        entries = live_intro()
        hero = bytearray(entries[1][1])
        struct.pack_into(">II", hero, 350, 1, 457)
        struct.pack_into(">I", hero, 394, 2000)
        entries[1] = (0x03F3, hero)
        # The first stun goes straight to 043C. The second has an unrelated
        # message before its correction. Both must preserve the original gaps.
        direct = group(2000)
        direct.pop(1)
        delayed = group(2000)
        delayed.insert(1, (0x041E, bytes(22)))
        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"
            write_live(
                path, entries + [activated(2000)] + direct + delayed + group(2000)
            )
            audit = verify_live([path])
            self.assertEqual(audit.unpaired, {925: 2})
            self.assertEqual(len(audit.blocks), 1)
            self.assertEqual(audit.blocks[0].held, {})
            self.assertEqual(sum("outside" in s for s in audit.issues), 2)
            self.assertTrue(any("activation without grant" in s for s in audit.issues))
            self.assertTrue(any("ungranted or removed" in s for s in audit.issues))

    def test_next_tick_swing_cancel_does_not_extend_live_stun_group(self):
        entries = [grant(457, 2000), activated(2000), *group(2000)]
        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"
            write_live(path, live_intro())
            append_tick(path, 554.15, entries)
            append_tick(path, 554.20, [cancel(9)])
            audit = verify_live([path])
            self.assertFalse(audit.issues)
            self.assertEqual(audit.blocks[0].items, [2000])
            # Do not discard next-tick item cancels or renumber diagnostics.
            append_tick(path, 554.20, [cancel(2000, b"\0\1")])
            audit = verify_live([path])
            self.assertEqual(len(audit.issues), 1)
            self.assertIn("record 24 ", audit.issues[0])
            self.assertIn("outside a stun group", audit.issues[0])

    def test_same_tick_extra_cancel_and_preview_tail_still_fail(self):
        entries = [grant(457, 2000), activated(2000), *group(2000), cancel(9)]
        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"
            write_live(path, live_intro() + entries)
            for audit in (verify_live([path]), check(entries)):
                self.assertEqual(audit.blocks[0].items, [2000, 9])
                self.assertTrue(any("invalid flags" in s for s in audit.issues))

    def test_live_group_cannot_borrow_a_later_correction_or_item(self):
        intro = live_intro() + [grant(457, 2000), activated(2000)]
        records = group(2000)
        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"
            for split in [1, -1]:
                write_live(path, intro + records[:split])
                append_tick(path, 2.05, records[split:])
                audit = verify_live([path])
                self.assertTrue(any("outside a stun group" in s for s in audit.issues))
                if split == 1:
                    self.assertEqual(audit.unpaired, {925: 1})
                else:
                    self.assertTrue(any("missing active" in s for s in audit.issues))
            write_live(path, intro)
            append_tick(path, float("nan"), records)
            with self.assertRaisesRegex(ValueError, "invalid frame time"):
                verify_live([path])

    def test_live_reference_requires_granted_activation_and_held_cancel(self):
        # 487 is activated in the reference but never held during a stun.
        original = check(
            [
                grant(477, 2002),
                activated(2002),
                *group(2002),
                grant(487, 2003),
                activated(2003),
            ]
        )
        self.assertEqual(original.proven_items(), {477})
        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"
            entries = live_intro() + [grant(477, 2010), grant(487, 2011)]
            write_live(path, entries + group(2010, 2011))
            self.assertIn("[2010, 2011]", verify_live([path]).issues[0])
            audit = verify_live([path], evidence=original)
            self.assertIn(
                "no activation evidence for instances [2011]", audit.issues[0]
            )
            self.assertEqual(audit.activated, {})
            write_live(path, entries + [activated(2011)] + group(2010, 2011))
            audit = verify_live([path], evidence=original)
            self.assertFalse(audit.issues)
            self.assertEqual(audit.activated, {487: 1})
            self.assertEqual(audit.unconfirmed_items, {487: 1})
            self.assertEqual(audit.proven_items(), {487})
            self.assertEqual(original.activated, {477: 1, 487: 1})

    def test_live_reference_never_supplies_a_handle_or_replaces_an_invalid_audit(self):
        original = check([grant(477, 2002), activated(2002), *group(2002)])
        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"
            for entries in [
                [],
                [grant(477, 2002, 1501)],
                [grant(477, 2002), (0x044B, struct.pack(">IIH4x", 1500, 2002, 1))],
            ]:
                write_live(
                    path, live_intro() + entries + [activated(2003)] + group(2002)
                )
                issues = verify_live([path], evidence=original).issues
                self.assertTrue(any("ungranted or removed" in s for s in issues))
                self.assertTrue(any("activation without grant" in s for s in issues))
            for invalid in [
                check(group(2002)),
                check([grant(477, 2002), activated(2002)]),
            ]:
                with self.assertRaisesRegex(ValueError, "successful stun audit"):
                    verify_live([path], evidence=invalid)

    def test_live_rejects_wrong_scene_checkpoints_bad_width_and_incomplete_file(self):
        intro = live_intro()
        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"
            for events, error in [
                ([(0x046F, bytes(70)), *intro[1:]], "ARAL scene"),
                (intro + intro, "ARAL scene"),
                (intro + [intro[-1]], "repeated"),
                (intro[:-1], "six ARAL"),
                ([intro[0], grant(457, 2000), *intro[1:]], "before hero"),
                (intro + [(0x043C, bytes(10))], "043C"),
            ]:
                with self.subTest(error=error):
                    write_live(path, events)
                    with self.assertRaisesRegex(ValueError, error):
                        verify_live([path])
            write_live(path, intro + group(2000))
            path.write_bytes(path.read_bytes()[:-1])
            with self.assertRaisesRegex(ValueError, "incomplete reference chunk"):
                verify_live([path])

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
