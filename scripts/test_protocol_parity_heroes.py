import struct
import unittest

from protocol_parity_heroes import collect


def hero(template, actor, team, slot=None):
    # The mobile preview retains 48 bytes including two bytes of opcode.
    b = bytearray(46 if slot is None else 746)
    struct.pack_into(">IIII", b, 0, template, 0x21212121, actor, team)
    if slot is not None:
        b[745] = slot
    return 0x03F3, bytes(b)


def actor_packet(op, *words):
    return op, struct.pack(f">{len(words)}I", *words)


def tracked(projectile, source, other, target):
    return 0x040D, struct.pack(
        ">IIfHBBB", projectile, 0x4A1DB8D6, 0.0, 64, source, other, target
    )


class HeroParity(unittest.TestCase):
    def test_original_idris_dash_is_per_actor_even_for_a_mirror_match(self):
        # ff8a37e1, records 9264..9273. Add an unrelated cast by a second
        # Idris to ensure that selector adjacency follows the actor, not template.
        point = "000005dcc1b710f53cac83c9bea6be1c"
        events = iter(
            [
                hero(273, 1500, 1),
                hero(273, 1501, 2),
                (0x0416, bytes.fromhex(point + "000000000000")),
                (0x042E, bytes.fromhex("000005dcc1933e4bbf1087ee0000")),
                (0x043E, bytes.fromhex("000005dc000005dc4066000013cc003d000000000000")),
                (0x043E, bytes.fromhex("000005dc000005dc4400000013cd033c000000000000")),
                (0x0415, struct.pack(">IIB", 1501, 1500, 8)),
                (0x043E, bytes.fromhex("000005dc000005dc38cc000013ce0332000000000000")),
                (0x043E, bytes.fromhex("000005dc000005dc4066000013cf0334000000000000")),
                (0x0416, bytes.fromhex(point + "010000000000")),
                (0x0403, bytes.fromhex("000005dc41100145c1b731343d192e1fbea650000000")),
            ]
        )
        rows = collect(events, aral=True)
        self.assertEqual(rows["273", "roster", "declared"], 2)
        self.assertEqual(rows["273", "play", "point", "selector=1"], 1)
        self.assertEqual(rows["273", "play", "target", "selector=8", "target=enemy"], 1)
        self.assertEqual(rows["273", "sequence", "point/0", "buff/820"], 1)
        self.assertEqual(rows["273", "sequence", "point/0", "point/1/same"], 1)
        self.assertEqual(rows["273", "sequence", "point/1", "auto"], 1)
        self.assertFalse(any(key[1:3] == ("sequence", "target/8") for key in rows))
        self.assertTrue(all(isinstance(field, str) for key in rows for field in key))

    def test_aral_hero_slots_and_vgr_handles_normalize_to_identical_features(self):
        # ff8a37e1 7924..7926, 8009 and 8011 with real spawn prefixes.
        preview = collect(
            [
                hero(269, 1502, 2),
                hero(273, 1500, 1),
                (0x041D, bytes.fromhex("000005dec182cccd020001000000")),
                (0x040D, bytes.fromhex("000013754a1db8d60000000000401212100000000000")),
                (0x0428, bytes.fromhex("000005ded60c580b3f8bc3700100")),
                (0x041E, bytes.fromhex("000005dc000005dec2e2a33d00050100000000000000")),
                (0x043E, bytes.fromhex("000005dc000005de3c000000137802bd000000000000")),
                actor_packet(0x0445, 1500, 0x1378),
            ],
            aral=True,
        )
        full = collect(
            [
                hero(269, 99, 1, 40),
                hero(273, 33000, 2, 31),
                (0x041D, struct.pack(">IfBBBB", 99, -87.0, 2, 0, 1, 0)),
                tracked(43213, 40, 40, 31),
                (0x0428, struct.pack(">IIfB", 99, 0xD60C580B, 4.0, 1)),
                (0x041E, struct.pack(">IIfHBB", 33000, 99, -10.0, 5, 1, 0)),
                (0x043E, struct.pack(">IIHIH", 33000, 99, 0x4000, 100, 701)),
                actor_packet(0x0445, 33000, 100),
            ]
        )
        self.assertEqual(preview, full)
        self.assertIn(
            ("269", "resource", "index=2", "mode=0", "flags=0100", "negative"), full
        )
        self.assertIn(
            ("269", "cooldown", "modify", "key=d60c580b", "mode=1", "positive"), full
        )
        self.assertIn(
            (
                "269",
                "projectile",
                "tracked",
                "operand=64",
                "profile=4a1db8d6",
                "target=enemy",
            ),
            full,
        )
        self.assertIn(
            (
                "269",
                "impact_out",
                "damage",
                "word=5",
                "type=1",
                "flag=0",
                "target=enemy",
            ),
            full,
        )
        self.assertIn(
            ("273", "buff_in", "def=701", "compact", "positive", "source=enemy"), full
        )
        self.assertIn(
            ("269", "buff_change_out", "cancel", "def=701", "target=enemy"), full
        )

    def test_npc_declarations_slot_reuse_and_untrusted_fire_do_not_claim_hero_actions(
        self,
    ):
        npc = bytearray(122)
        struct.pack_into(">III", npc, 0, 269, 0, 1999)
        struct.pack_into(">IB", npc, 112, 1500, 19)
        events = [
            hero(269, 1500, 1, 19),
            hero(273, 1501, 1, 21),
            tracked(9, 19, 21, 21),  # disagreeing slots
            tracked(10, 19, 19, 21),
            (0x03F2, npc),  # entity template alone cannot make an actor a hero
            tracked(10, 19, 19, 21),  # replaces an earlier projectile handle
            (0x0410, bytes(3) + b"\x0a" + bytes(13)),
            actor_packet(0x040B, 1999),
            tracked(11, 19, 19, 21),
            hero(269, 1500, 1, 23),
            tracked(12, 19, 19, 21),
            (0x040E, struct.pack(">II16xHBB", 15, 90, 67, 23, 23)),
            (0x040F, struct.pack(">II32xHBB", 16, 50, 99, 23, 23)),
            (0x0410, struct.pack(">I12xB", 16, 1)),
            (0x0410, struct.pack(">I12xB", 16, 1)),
        ]
        rows = collect(events)
        self.assertEqual(rows["269", "roster", "declared"], 1)
        self.assertEqual(rows["269", "child", "template=269"], 1)
        self.assertEqual(sum(n for k, n in rows.items() if k[1] == "projectile"), 3)
        self.assertEqual(sum(n for k, n in rows.items() if k[1] == "detonate"), 1)
        self.assertEqual(rows["269", "detonate", "directed", "operand=99", "flag=1"], 1)
        self.assertEqual(
            rows["269", "projectile", "point", "operand=67", "profile=0000005a"], 1
        )
        for aral, actor in [(False, 1500), (True, 1506)]:
            rows = collect([hero(269, actor, 2), tracked(1, 16, 16, 16)], aral=aral)
            self.assertFalse(any(k[1].startswith("projectile") for k in rows))

    def test_mutations_are_scoped_by_target_and_lifetime(self):
        rows = collect(
            [
                hero(243, 100, 1, 20),
                hero(244, 200, 1, 21),
                (
                    0x043F,
                    struct.pack(">IIHIHH4I", 100, 200, 0xBC00, 60, 748, 2, 5, 0, 6, 0),
                ),
                (0x043E, struct.pack(">IIHIH", 200, 200, 0x3C00, 60, 11)),
                actor_packet(0x0443, 100, 60, 3),
                actor_packet(0x0447, 200, 60, 1),
                actor_packet(0x0446, 100, 60),
                actor_packet(0x0441, 100, 60, 0),
                actor_packet(0x0445, 200, 60),
            ]
        )
        self.assertIn(
            (
                "244",
                "buff_out",
                "def=748",
                "extended",
                "indefinite",
                "stacks=2",
                "args=1010",
                "target=ally",
            ),
            rows,
        )
        self.assertIn(
            ("243", "buff_change_in", "stack", "def=748", "count=3", "source=ally"),
            rows,
        )
        self.assertIn(
            ("244", "buff_change_in", "decrement", "def=11", "count=1", "source=self"),
            rows,
        )
        self.assertIn(
            (
                "243",
                "buff_change_in",
                "duration",
                "def=unknown",
                "zero",
                "source=unknown",
            ),
            rows,
        )
        self.assertIn(
            ("244", "buff_change_out", "cancel", "def=11", "target=self"), rows
        )

    def test_shield_purchase_and_infusion_have_distinct_attribute_sources(self):
        # ARAL 01 #2198, #36535, #36538 and 02 #25781, #25786.
        purchase = collect(
            [
                hero(925, 1504, 1),
                (0x041C, bytes.fromhex("000005e0ffffffff425c000008010000000000000000")),
                (0x041C, bytes.fromhex("000005e0ffffffffc25c000008010000000000000000")),
                (0x041C, bytes.fromhex("000005e0ffffffff42be000008010000000000000000")),
            ],
            aral=True,
        )
        infusion = collect(
            [
                hero(275, 1501, 2),
                (0x043E, bytes.fromhex("000005dd000005dd58b000002182011b000000000000")),
                (0x041C, bytes.fromhex("000005dd0000218240ae8ba308010000000000000000")),
            ],
            aral=True,
        )
        shield = ("attribute", "index=8", "layer=1", "mode=0")
        self.assertEqual(purchase[("925", *shield, "positive", "source=none")], 2)
        self.assertEqual(purchase[("925", *shield, "negative", "source=none")], 1)
        self.assertEqual(infusion[("275", *shield, "positive", "source=buff:283")], 1)

    def test_attribute_source_requires_an_unambiguous_live_instance_on_the_target(self):
        owner = hero(925, 100, 1)
        ally = hero(275, 200, 1)

        def apply(target, instance, definition=283):
            return 0x043E, struct.pack(
                ">IIHIH", target, 200, 0x3C00, instance, definition
            )

        active = apply(100, 60)
        replacement = (
            0x043F,
            struct.pack(">IIHIHH4I", 100, 200, 0xBC00, 60, 284, 1, 0, 0, 0, 0),
        )
        for source, prior, expected in [
            (60, [], "unknown"),
            (60, [apply(200, 60)], "unknown"),
            (60, [active, apply(200, 60, 284)], "buff:283"),
            (60, [active, replacement], "buff:284"),
            (60, [active, actor_packet(0x0445, 100, 60)], "unknown"),
            (60, [active, actor_packet(0x0446, 100, 60)], "unknown"),
            (60, [active, owner], "unknown"),
            (200, [active], "ally"),
            (200, [apply(100, 200)], "ambiguous:ally:buff:283"),
            (100, [apply(100, 100)], "ambiguous:self:buff:283"),
            (0xFFFFFFFF, [apply(100, 0xFFFFFFFF)], "none"),
            (0, [apply(100, 0)], "unknown"),
        ]:
            with self.subTest(source=source, prior=prior):
                attribute = 0x041C, struct.pack(">IIfBBB", 100, source, 5.0, 8, 1, 0)
                rows = collect([owner, ally, *prior, attribute])
                self.assertEqual(
                    [k[-1] for k in rows if k[1] == "attribute"], ["source=" + expected]
                )

    def test_cancellation_scene_and_distance_bound_sequences(self):
        start = hero(915, 1501, 2, 19)
        cast = 0x0415, struct.pack(">IIB", 1501, 0xFFFFFFFF, 2)
        swap = 0x041A, struct.pack(">IIIB", 1501, 2, 7, 1)
        clear = actor_packet(0x041B, 1501, 2)
        rows = collect(
            [
                start,
                cast,
                swap,
                (0x043C, struct.pack(">IIBB", 1501, 2, 1, 0)),
                clear,
                cast,
                *[(0xFFFF, b"")] * 20,
                clear,
                cast,
                (0x046F, b""),
                start,
                clear,
                (0x0429, struct.pack(">IIIB", 1501, 2, 3, 1)),
                (
                    0x048A,
                    struct.pack(">IIff6s", 1501, 100, 0.0, 0.7, b"\x01\x01\0\0\0\x01"),
                ),
            ]
        )
        self.assertIn(
            ("915", "override", "set", "key=2", "replacement=7", "flag=1"), rows
        )
        self.assertEqual(rows["915", "override", "clear", "key=2"], 3)
        self.assertIn(("915", "sequence", "target/2", "override/2/7"), rows)
        self.assertNotIn(("915", "sequence", "target/2", "clear/2"), rows)
        self.assertIn(("915", "cancel", "selector=2", "item_flag=0", "shared=1"), rows)
        self.assertIn(("915", "charge", "slot=2", "mode=1", "operand=3"), rows)
        self.assertIn(
            (
                "915",
                "cooldown",
                "init",
                "key=00000064",
                "zero",
                "config=positive",
                "flags=010100000001",
            ),
            rows,
        )

    def test_secondary_actor_links_items_and_unattributable_requests(self):
        rows = collect(
            [
                hero(273, 1500, 1, 16),
                (0x0419, struct.pack(">II16x", 0xE91E17D5, 1500)),
                (0x041C, struct.pack(">IIfBBB", 1500, 0xFFFFFFFF, 120.0, 4, 1, 0)),
                (0x03F9, struct.pack(">B12xB", 16, 1)),
                actor_packet(0x043D, 1500, 457, 39000),
                (0x044C, struct.pack(">III8xB", 1500, 39000, 1500, 0)),
                (0x043C, struct.pack(">IIBB", 1500, 39000, 0, 1)),
                (0x0421, struct.pack(">III12xB", 123, 1500, 1500, 1)),
                actor_packet(0x0423, 123),
                (0x0406, struct.pack(">I8xII12x", 600, 1500, 0x3E3270A0)),
                (0x0407, struct.pack(">I12x", 600)),
                actor_packet(0x0424, 1500),  # local target request, not the caster
                actor_packet(0x0416, 1500),  # short
                actor_packet(0xFFFF, 1500),
            ]
        )
        self.assertIn(("273", "pfx", "key=e91e17d5"), rows)
        self.assertIn(
            (
                "273",
                "attribute",
                "index=4",
                "layer=1",
                "mode=0",
                "positive",
                "source=none",
            ),
            rows,
        )
        self.assertIn(("273", "motion", "server_move", "flag=1"), rows)
        self.assertIn(
            ("273", "item", "use", "template=457", "mode=0", "target=self"), rows
        )
        self.assertIn(("273", "cancel", "item=457", "item_flag=1", "shared=0"), rows)
        self.assertIn(("273", "zone", "end", "circle"), rows)
        self.assertIn(("273", "orbit", "center_end"), rows)
        self.assertEqual(sum(rows.values()), 12)  # includes roster and skin

    def test_aral_item_cancels_resolve_by_owner_with_item_flag(self):
        rows = collect(
            [
                hero(273, 1500, 1, 16),
                hero(269, 1502, 1, 18),
                # ff8a37e1, original grant and later cancellation of item 457 (byte 8=0, byte 9=1).
                (0x043D, bytes.fromhex("000005dc000001c9000007d00000")),
                (0x043C, bytes.fromhex("000005dc000007d0000100000000")),
                (0x043C, struct.pack(">IIBB", 1502, 2000, 0, 1)),
                (0x043C, struct.pack(">IIBB", 1500, 0xFFFFFFFF, 0, 1)),
                (0x043C, struct.pack(">IIBB", 1500, 3, 1, 0)),
            ],
            aral=True,
        )
        self.assertEqual(
            {
                (k[0], k[2], k[3], k[4])
                for k in rows
                if k[1] == "cancel"
            },
            {
                ("273", "item=457", "item_flag=1", "shared=0"),
                ("269", "item=unknown", "item_flag=1", "shared=0"),
                ("273", "reference=none", "item_flag=1", "shared=0"),
                ("273", "selector=3", "item_flag=0", "shared=1"),
            },
        )
