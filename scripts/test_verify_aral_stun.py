"""Independent packet fixtures for ARAL stun evidence."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from test_hero_event_report import Preview, frame, preview, write_preview
import verify_aral_stun as stun
from verify_aral_stun import attack_limits, lane_groups, live_lane_groups, verify, verify_live


class LaneStuns(unittest.TestCase):
    def test_only_a_live_distinct_instance_allows_a_marker_without_cancels(self):
        target = 2492
        start = 185.30

        def grant(source, duration, instance):
            return 0x043E, struct.pack(">IIeIH6x", target, source, duration, instance, 22)

        correction = (0x042E, struct.pack(">Iff2x", target, -32.8, 4.1))
        spawn = (0x03F2, struct.pack(">I4xI", 289, target))
        events = [
            (0x03F3, struct.pack(">I4xI", 275, 1500)),
            (0x03F3, struct.pack(">I4xI", 249, 1504)),
            spawn,
            grant(1500, 1.5, 1133),
            correction,
            *((0x043C, struct.pack(">II6x", target, i)) for i in range(5)),
        ]
        marker = grant(1504, 0.75, 1146)

        def replay(path, *tail):
            stream = [(start, e) for e in events] + list(tail)
            path.write_bytes(b"".join(
                struct.pack(">fIH", t, len(body) + 2, op) + body
                for t, (op, body) in stream
            ))
            return list(live_lane_groups(path))

        with TemporaryDirectory() as folder:
            path = Path(folder) / "live.vgr"
            opening = [(275, 289, 5)]
            self.assertEqual(replay(path, (185.7, marker)), opening + [(249, 289, 0)])
            self.assertEqual(replay(path, (start, marker)), opening + [(249, 289, 0)])
            self.assertEqual(replay(path, (185.35, events[-1])), opening)
            self.assertEqual(replay(path, (start, correction)), opening)
            self.assertEqual(replay(path, (start, (0xFFFF, b"")), (start, events[-1])), opening)
            with self.assertRaisesRegex(ValueError, "lane stun"):
                replay(path, (start, events[-1]))
            for invalid in [start - 0.05, start + 0.01, float("nan"), float("inf")]:
                with self.subTest(time=invalid), self.assertRaisesRegex(ValueError, "frame time"):
                    replay(path, (invalid, (0xFFFF, bytes(2))))
            self.assertEqual(
                replay(path, (186.70, grant(1504, 0.5, 1146)), (186.90, grant(1500, 0.5, 1147))),
                opening + [(249, 289, 0), (275, 289, 0)],
            )
            for tail in (
                [(186.8, marker)],
                [(185.7, grant(1504, 0.75, 1133))],
                [(185.7, marker), (185.7, correction)],
                [(185.5, (0x0445, struct.pack(">II6x", target, 1133))), (185.7, marker)],
                [(185.5, (0x0446, struct.pack(">II6x", target, 1133))), (185.7, marker)],
                [(185.5, (0x0430, struct.pack(">I", target))), (185.7, marker)],
                [(185.5, (0x040B, struct.pack(">I2x", target))), (185.6, spawn), (185.7, marker)],
            ):
                with self.subTest(tail=tail), self.assertRaisesRegex(ValueError, "lane stun"):
                    replay(path, *tail)
            with self.assertRaisesRegex(ValueError, "invalid lane stun sequence"):
                list(lane_groups((op, len(body) + 2, body) for op, body in [*events, marker]))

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
            for x, padding in [(float("nan"), 0), (float("inf"), 0), (0, 1)]:
                wrong = 0x042E, 16, struct.pack(">IffH", target, x, 3.581, padding)
                with self.subTest(x=x, padding=padding), self.assertRaisesRegex(ValueError, "lane stun"):
                    list(lane_groups([*records[:3], wrong, *records[4:]]))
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
    def test_all_seven_captures_use_current_item_handles_and_full_controllers(self):
        path = Path(__file__).resolve().parents[1] / "crates/game/src/modes/aral/fixtures/stun_groups.tsv"
        streams = {}
        for row in path.read_text(encoding="ascii").splitlines()[1:]:
            match, index, op, body = row.split("\t")
            streams.setdefault(int(match), {})[int(index)] = int(op, 16), bytes.fromhex(body)

        def excerpt(rows):
            heroes = {}
            records = {}
            for i, (op, body) in rows.items():
                if op == 0x03F3:
                    template, actor = struct.unpack(">I4xI", body)
                    heroes[actor] = template & 0xFFFF
                elif op in stun.WIDTHS:
                    (actor,) = struct.unpack_from(">I", body)
                    if actor in heroes:
                        records[i] = stun.Record(op, actor, body)
            return heroes, records

        self.assertEqual(set(streams), {0, 1, 2, 4, 6, 7, 8})
        audit = stun.Audit()
        limits = attack_limits()
        lanes = []
        for match, rows in streams.items():
            audit.observe(rows, match, limits, reader=excerpt)
            lanes.extend(lane_groups((op, len(b) + 2, b) for op, b in rows.values()))
        audit.check_items()
        self.assertFalse(audit.issues)
        self.assertEqual(sum(audit.activated.values()), 218)
        self.assertEqual(len(audit.blocks), 73)
        self.assertEqual(audit.unpaired, {268: 2, 273: 2})
        self.assertEqual(sum(b.cleanup for b in audit.blocks), 2)
        self.assertEqual(sum(b.selectors for b in audit.blocks), 950)
        self.assertEqual(sum(len(b.items) for b in audit.blocks), 202)
        self.assertEqual(audit.proven_items(), {457, 526, 477, 478, 490, 481, 485, 487, 494, 518})
        self.assertEqual(len(lanes), 41)
        self.assertEqual(sum(row[2] for row in lanes), 182)

    def test_live_hero_needs_an_unexpired_distinct_grant_to_skip_interruption(self):
        def mark(actor=1500, handle=5114, duration=0.5):
            return 0x043E, struct.pack(">IIeIH6x", actor, 1503, duration, handle, 22)

        def mutation(op, handle=5113, duration=0.0):
            return op, struct.pack(">IIf2x", 1500, handle, duration)

        with TemporaryDirectory() as directory:
            path = Path(directory) / "live.vgr"

            def replay(*tail):
                write_live(path, live_intro() + [grant(457, 2000), activated(2000), *group(2000)])
                for at, packets in tail:
                    append_tick(path, at, packets)
                return verify_live([path])

            # The first expires at 2.70 s. The next two have independent
            # clocks even after a cancellation of the first grant.
            good = replay(
                (2.60, [mark()]),
                (2.65, [mutation(0x0445)]),
                (2.70, [mark(handle=5115)]),
                (3.20, group(2000)),
            )
            self.assertFalse(good.issues)
            self.assertEqual(good.unpaired, {925: 2})
            self.assertEqual(len(good.blocks), 2)
            extended = replay((2.55, [mutation(0x0441, duration=0.5)]), (3.0, [mark()]))
            self.assertFalse(extended.issues)
            self.assertEqual(extended.unpaired, {925: 1})
            for at, packets in (
                (2.65, [mark(1501)]),
                (2.65, [mark(handle=5113)]),
                (2.65, [mark(), cancel(0)]),
                (2.65, [mark(), *group(2000)[1:]]),
                (2.65, [mark(duration=float("inf"))]),
                (2.65, [mark(handle=0)]),
                (2.70, [mark()]),
                (2.75, [mutation(0x0441, duration=1.0), mark()]),
                (2.55, [mutation(0x0441), mark()]),
                (2.55, [mutation(0x0445), mark()]),
                (2.55, [mutation(0x0446), mark()]),
                (2.55, [(0x0430, struct.pack(">I10x", 1500)), mark()]),
                (2.55, [(0x0431, struct.pack(">I2x", 1500)), mark()]),
                (2.55, [(0x0432, struct.pack(">I18x", 1500)), mark()]),
            ):
                with self.subTest(time=at, packets=packets):
                    self.assertTrue(replay((at, packets)).issues)
            # A truncated group with no subsequent item references must
            # also fail. An untimed preview still reports it separately.
            write_live(path, live_intro() + [mark()])
            self.assertTrue(verify_live([path]).issues)
            self.assertFalse(check([mark()]).issues)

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
            for bad in [1.95, 2.01, -1.0]:
                write_live(path, intro)
                append_tick(path, bad, [(0xFFFF, b"")])
                append_tick(path, 2.0, records)
                with self.subTest(time=bad), self.assertRaisesRegex(ValueError, "invalid frame time"):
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
