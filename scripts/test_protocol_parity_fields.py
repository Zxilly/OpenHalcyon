import struct
import unittest

from protocol_parity_fields import COVERED, PREVIEW_COVERED, collect


class GlobalFields(unittest.TestCase):
    def test_item_grant_order_and_cancel_flags_are_independent(self):
        def sample(actor, instance):
            cancel = (0x043C, struct.pack(">IIBB4x", actor, instance, 0, 1))
            return [
                cancel,
                (0x043D, struct.pack(">III2x", actor, 73, instance)),
                cancel,
                (0x043C, struct.pack(">IIBB", actor, 3, 0, 1)),
                (0x043C, struct.pack(">IIBB", actor, instance, 1, 0)),
                (0x044B, struct.pack(">IIH", actor, instance, 1)),
                cancel,
                (0x044C, struct.pack(">IIIffB", actor, instance, 0xFFFFFFFF, 0, 0, 2)),
            ]

        fields = collect(iter(sample(1502, 2000)))
        self.assertEqual(fields, collect(sample(1600, 9182)))
        self.assertEqual(fields["043C", "inventory", "held"], 2)
        self.assertEqual(fields["043C", "inventory", "removed"], 1)
        self.assertEqual(fields["043C", "inventory", "not-seen"], 1)
        self.assertEqual(fields["043C", "reference/flag8/flag9", "instance/0/1"], 3)
        self.assertEqual(fields["043C", "reference/flag8/flag9", "instance/1/0"], 1)
        self.assertEqual(fields["043C", "reference/flag8/flag9", "selector/0/1"], 1)
        self.assertEqual(fields["044C", "mode/target/point", "2/none/zero"], 1)
        self.assertEqual(fields["044C", "inventory", "removed"], 1)

    def test_attribute_resource_and_impact_widths(self):
        # Independent CE prefixes, including the observed Solo +XP flag pair.
        fields = collect(
            [
                (0x041C, bytes.fromhex("000005dc 000005dc 3f800000 29 00 00")),
                (0x041D, bytes.fromhex("000005dc 3f19999a 08 00 01 00 0000")),
                (0x041D, bytes.fromhex("000005dc 3fe66666 08 00 01 00")),
                (0x041D, bytes.fromhex("000005dc 80000000 08 01 00 01")),
                (0x041E, bytes.fromhex("000005dc 000005dd bf800000 004a 01 00")),
            ]
        )
        self.assertEqual(fields["041C", "attribute/layer/mode", "41/0/0"], 1)
        self.assertEqual(fields["041C", "attribute/source", "41/self"], 1)
        self.assertEqual(fields["041D", "resource/mode/flag_a/flag_b", "8/0/1/0"], 2)
        self.assertEqual(fields["041D", "resource/mode/flags/value", "8/1/0/1/zero"], 1)
        self.assertEqual(
            fields["041E", "word/type/flag/source/delta", "74/1/0/present/negative"], 1
        )

    def test_preview_matches_only_complete_fields_on_both_sides(self):
        h = bytearray(750)
        struct.pack_into(">IH", h, 12, 2, 0xFFFF)
        struct.pack_into(">ff", h, 42, 51.5, 100.0)
        struct.pack_into("<I", h, 597, 3)
        h[745] = 21
        e = bytearray(126)
        struct.pack_into(">f", e, 40, 50.0)
        e[88:96] = bytes([1, 1, 0, 0, 0, 0, 0, 0])
        events = [(0x03F2, e), (0x03F3, h), (0x045C, bytes(102)), (0x048D, bytes(1614))]
        preview = collect([(o, b[:46]) for o, b in events], aral=True)
        self.assertEqual(collect(events, aral=True), preview)
        self.assertEqual(preview["03F3", "hp", "positive"], 1)
        self.assertEqual(preview["03F2", "max_hp", "positive"], 1)
        self.assertEqual(preview["045C", "reference/gate/flag", "zero/0/0"], 7)
        self.assertEqual(preview["048D", "player", "zero"], 11)
        self.assertNotIn(("03F3", "max_hp", "positive"), preview)
        self.assertFalse(
            any(k[1] in ("padding", "slot", "talent_count") for k in preview)
        )
        full = collect(events)
        self.assertEqual(full["03F3", "talent_count", "3"], 1)
        self.assertEqual(full["03F3", "team/flags16", "2/ffff"], 1)
        self.assertEqual(full["03F2", "visibility_required", "1/1/0/0/0/0/0/0"], 1)
        self.assertEqual(full["048D", "player", "zero"], 16)

    def test_interactions_include_damage_to_camps_and_exclude_untouched_slots(self):
        # Solo c65272bb, 041E #6069, #8414 and #11393. In the report
        # slots 1 and 3 have the same rate. Only 1 dealt hero damage.
        impacts = [
            (0x041E, bytes.fromhex("000005ec 000005ec 41400000 00050000")),
            (0x041E, bytes.fromhex("000005f2 000005eb c0e66667 004a0000")),
            (0x041E, bytes.fromhex("000023f3 000005ed c24a999a 00050000")),
        ]
        report = bytearray(1614)
        report[:64] = b"\xff" * 64
        report[4:16] = bytes.fromhex("000005eb 000005ec 000005ed")
        report[0x64:0x68] = bytes.fromhex("44d304de")
        report[0x2C4:0x2D0] = bytes.fromhex("419ea500 00000000 419ea500")
        events = [*impacts, (0x048D, report)]
        label = "outgoing_impact/hero_damage/interactions"
        fields = collect(events)
        self.assertEqual(fields["048D", label, "seen/positive/positive"], 1)
        self.assertEqual(fields["048D", label, "seen/zero/positive"], 1)
        self.assertEqual(fields["048D", label, "not-seen/zero/zero"], 1)
        self.assertEqual(fields["048D", "counter_jungle/smurf", "zero/zero"], 3)
        # Receiving damage or healing someone else does not supply an
        # outgoing negative impact. Raw actor IDs stay out of the keys.
        received = (0x041E, bytes.fromhex("000005ec 000005eb bf800000 00050000"))
        healed = (0x041E, bytes.fromhex("000005eb 000005ec 3f800000 00050000"))
        extra = collect([received, healed, *events])
        self.assertEqual(extra["048D", label, "not-seen/zero/zero"], 1)
        absent = collect([*impacts[:-1], events[-1]])
        self.assertEqual(absent["048D", label, "not-seen/zero/positive"], 1)
        # The current host leaves interaction rates zero. A short ARAL
        # preview does not expose this field in either stream.
        report[0x2CC:0x2D0] = bytes(4)
        struct.pack_into(">H", report, 0x246, 3)
        struct.pack_into(">f", report, 0x28C, 1.25)
        changed = collect(events)
        self.assertEqual(changed["048D", label, "seen/zero/zero"], 1)
        self.assertEqual(changed["048D", "counter_jungle/smurf", "many/positive"], 1)
        self.assertFalse(any(k[1] == label for k in collect(events, aral=True)))

    def test_shots_are_normalized_and_linked_by_projectile(self):
        def shots(projectile, source, target, pos):
            return [
                (
                    0x040D,
                    struct.pack(
                        ">IIfHBBB5x",
                        projectile,
                        0x3E3270A0,
                        0.0,
                        89,
                        source,
                        source,
                        target,
                    ),
                ),
                (
                    0x040F,
                    struct.pack(
                        ">II8fHBB2x",
                        projectile + 1,
                        1,
                        pos,
                        0,
                        0,
                        1,
                        0,
                        0,
                        0,
                        0,
                        201,
                        source,
                        source,
                    ),
                ),
                (0x0410, struct.pack(">IfffB", projectile, pos, 0, 0, 1)),
                (0x0410, struct.pack(">IfffB", projectile, pos, 0, 0, 1)),
            ]

        seen = collect(shots(48291, 21, 18, -982.6))
        self.assertEqual(seen, collect(shots(21399, 8, 41, 71.4)))
        self.assertEqual(seen["040D", "definition/profile", "89/3E3270A0"], 1)
        self.assertEqual(seen["040F", "definition/profile", "201/00000001"], 1)
        self.assertEqual(seen["0410", "prior_fire", "040D"], 1)
        self.assertEqual(seen["0410", "prior_fire", "not-seen"], 1)

    def test_buff_half_sentinel_and_target_scoped_mutations(self):
        buff = struct.pack(">IIHIH", 1502, 1502, 0xBC00, 8140, 383)
        cancel = struct.pack(">II", 1502, 8140)
        fields = collect(
            [
                (0x043E, buff),
                (0x043F, buff + struct.pack(">H4I", 10, 0, 0, 1541, 0xFFFFFFFF)),
                (0x0445, struct.pack(">II", 1504, 8140)),
                (0x0445, cancel),
                (0x0446, cancel),
            ]
        )
        self.assertEqual(fields["043E", "definition/duration", "383/infinite"], 1)
        self.assertEqual(
            fields[
                "043F", "definition/stacks/extras", "383/many/zero/zero/present/none"
            ],
            1,
        )
        self.assertEqual(fields["043F", "instance", "repeat"], 1)
        self.assertEqual(fields["0445", "prior_definition", "383"], 1)
        self.assertEqual(fields["0445", "prior_definition", "not-seen"], 1)
        self.assertEqual(fields["0446", "prior_definition", "not-seen"], 1)

    def test_movement_tower_visibility_and_cooldown_reserved_bits(self):
        fields = collect(
            [
                (0x0403, struct.pack(">IffffB", 1541, -20, 1, 0, 2, 1)),
                (0x048C, bytes.fromhex("23 ff 41100000 00 00")),
                (0x048C, bytes.fromhex("23 ff 41100001 01 07")),
                (0x042B, bytes.fromhex("000005dc 03 01 0f 80")),
                (
                    0x048A,
                    bytes.fromhex(
                        "000005dc 022982b5 00000000 3f800000 01 02 82 01 00 00"
                    ),
                ),
            ]
        )
        self.assertEqual(fields["0403", "speed/mode", "negative/1"], 1)
        self.assertEqual(fields["0403", "destination", "flat"], 1)
        self.assertEqual(fields["048C", "range", "standard"], 1)
        self.assertEqual(fields["048C", "range", "other"], 1)
        self.assertEqual(fields["048C", "target/has_target", "none/1"], 1)
        self.assertEqual(fields["048C", "reserved", "7"], 1)
        self.assertEqual(fields["042B", "reserved_bits", "0/0/0/128"], 1)
        self.assertEqual(fields["048A", "charges/max/type/a/b/c", "1/2/130/1/0/0"], 1)
        self.assertEqual(fields["048A", "reserved_type_bits", "128"], 1)

    def test_padding_versus_flags_and_malformed_prefixes(self):
        play = bytes.fromhex("000005dc 000005dc 09")
        fields = collect(
            [
                (0x0415, play),
                (0x0415, play + bytes(5)),
                (0x0415, play + b"\0\0\x01\0\0"),
            ]
        )
        self.assertEqual(fields["0415", "padding", "clear"], 2)
        self.assertEqual(fields["0415", "padding", "set@2"], 1)
        self.assertEqual(fields["0415", "target", "self"], 3)
        self.assertEqual(collect([(0xFFFF, b"unknown"), (0x0415, play[:-1])]), {})
        self.assertEqual(
            collect([(0x03F1, bytes.fromhex("00000002 03 00"))])["03F1", "reason", "3"],
            1,
        )

    def test_lobby_identity_fields_do_not_affect_results(self):
        def sample(fill):
            slot = bytearray(2584)
            slot[25:141] = fill * 116
            return [
                (0x03E8, fill * 64),
                (0x03ED, fill * 64 + bytes(8)),
                (0x03EE, fill * 160 + bytes(56)),
                (0x045A, slot),
                (0x0479, fill * 64 + bytes(2)),
            ]

        self.assertEqual(collect(sample(b"A")), collect(sample(b"B")))
        self.assertEqual(collect(sample(b"A")[:3], aral=True), {})
        self.assertNotIn(0x03E8, COVERED)

    def test_preview_coverage_describes_only_visible_fields(self):
        self.assertEqual(COVERED.keys(), PREVIEW_COVERED.keys())
        self.assertNotIn("inventory", PREVIEW_COVERED[0x03F3])
        self.assertIn("inventory", COVERED[0x03F3])
        self.assertNotIn("team", PREVIEW_COVERED[0x048D])
        for op, description in PREVIEW_COVERED.items():
            with self.subTest(op=hex(op)):
                visible = collect([(op, bytes(46))], aral=True)
                self.assertEqual(not visible, description.startswith("shape only"))
                self.assertEqual(visible, collect([(op, bytes(2600))], aral=True))

    def test_coverage_contract_and_all_preview_boundaries(self):
        for op, description in COVERED.items():
            with self.subTest(op=hex(op)):
                self.assertTrue(description.strip())
                shapes = collect([(op, bytes(2600))])
                self.assertTrue(shapes)
                self.assertTrue(
                    any(k[1] != "padding" for k in shapes)
                    or op in (0x03EF, 0x03F0, 0x0452, 0x048F)
                )
                for key in shapes:
                    self.assertEqual(len(key), 3)
                    self.assertEqual(key[0], f"{op:04X}")
                    self.assertTrue(all(isinstance(part, str) for part in key))
                for width in (0, 1, 45, 46, 47):
                    collect([(op, bytes(width))], aral=True)


if __name__ == "__main__":
    unittest.main()
